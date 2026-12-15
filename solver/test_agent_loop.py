"""Fast tests of the agent loop's decision logic (no solving): reviser policy, patches, kernel feedback -> cuts.

    python solver/test_agent_loop.py
"""
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import agent_loop as al  # noqa: E402

BRIEF = {
    "priorities": {"zone": 1, "area": 3, "min_side": 4, "light": 6},
    "rooms": [
        {"id": "S2", "fixed": [0, 0, 1, 1], "exit_enclosure": True},
        {"id": "LIV", "area_m2": [16, 30], "min_side_mm": 3000, "area_floor_m2": 12, "light": ["rear"], "priority": {"light": 8}},
        {"id": "BED", "area_m2": [9.3, 16], "min_side_mm": 2700, "min_side_floor_mm": 2134, "zone": [0, 0, 5, 5],
         "light": ["rear"], "light_options": ["east"]},
    ],
    "exits": [{"room": "S2", "edge": "rear", "door_mm": 914}],
}
CONFLICT = {"conflict": [
    {"text": "S2 pinned", "kind": "pin", "room": "S2"},
    {"text": "LIV light", "kind": "light", "room": "LIV"},
    {"text": "BED min side", "kind": "min_side", "room": "BED"},
    {"text": "BED zone", "kind": "zone", "room": "BED"},
    {"text": "BED light", "kind": "light", "room": "BED"},
]}


def test_reviser_relaxes_lowest_priority_first_and_never_locked():
    rv = al.DeterministicReviser(mode="single")
    ops = rv.revise(BRIEF, CONFLICT)
    assert ops == [{"op": "remove", "room": "BED", "field": "zone", "why": "zones are rough guidance", "because": "BED zone", "priority": 1}], ops
    b = al.apply(BRIEF, ops)
    ops2 = rv.revise(b, CONFLICT)  # zone gone -> next: min side (4) before light (6); pin (10) and LIV light (8) later
    assert ops2[0]["field"] == "min_side_mm" and ops2[0]["value"] == 2400
    b = al.apply(b, ops2)
    b = al.apply(b, rv.revise(b, CONFLICT))  # 2400 -> 2134 (floor)
    assert next(r for r in b["rooms"] if r["id"] == "BED")["min_side_mm"] == 2134
    ops4 = rv.revise(b, CONFLICT)  # min side at its floor -> light: add the east option
    assert ops4[0]["field"] == "light" and ops4[0]["value"] == ["rear", "east"]
    b = al.apply(b, ops4)
    ops5 = rv.revise(b, CONFLICT)  # BED exhausted -> LIV light has no options -> nothing; the pin is locked
    assert ops5 == [], ops5


BRIEF2 = {**BRIEF, "rooms": BRIEF["rooms"] + [
    {"id": "KIT", "area_m2": [5, 12], "min_side_mm": 1800, "min_side_floor_mm": 1500, "zone": [0, 0, 5, 5]},
    {"id": "BATH", "area_m2": [3.5, 7], "min_side_mm": 1500, "zone": [0, 0, 5, 5]}]}
CONFLICT2 = {"conflict": CONFLICT["conflict"] + [{"text": "KIT min side", "kind": "min_side", "room": "KIT"}]}


def test_category_reviser_relaxes_a_whole_category_per_step():
    rv = al.DeterministicReviser()
    ops = rv.revise(BRIEF2, CONFLICT2)  # S9: zones give only for the conflict's rooms: BED, not KIT or BATH
    assert [(o["op"], o["room"]) for o in ops] == [("remove", "BED")], ops
    assert all(o["priority"] == 1 for o in ops) and ops[0]["because"] == "BED zone"
    wide = rv.revise({**BRIEF2, "relax_scope": {"zone": "brief"}}, CONFLICT2)  # a brief may still ask brief-wide
    assert [(o["op"], o["room"]) for o in wide] == [("remove", "BED"), ("remove", "KIT"), ("remove", "BATH")], wide
    b = al.apply(BRIEF2, wide)
    ops2 = rv.revise(b, CONFLICT2)  # widths give only for the conflict's rooms (BED, KIT), not LIV (not in the conflict)
    assert {(o["room"], o["value"]) for o in ops2} == {("BED", 2400), ("KIT", 1500)}, ops2
    b = al.apply(b, ops2)
    b = al.apply(b, rv.revise(b, CONFLICT2))  # KIT at its floor; BED 2400 -> 2134
    assert {r["id"]: r.get("min_side_mm") for r in b["rooms"]}["BED"] == 2134
    ops4 = rv.revise(b, CONFLICT2)  # widths exhausted -> daylight; LIV light is priority 8 and has no options
    assert [(o["room"], o["value"]) for o in ops4] == [("BED", ["rear", "east"])], ops4
    b = al.apply(b, ops4)
    assert rv.revise(b, CONFLICT2) == []  # the pin (10) stays locked
    assert next(r for r in b["rooms"] if r["id"] == "LIV")["min_side_mm"] == 3000


def test_kernel_travel_failure_becomes_a_necessary_cut_then_a_heuristic_tightening():
    out = {"ibc": {"rooms": [{"room": "BED", "travel": "fail", "exit_access_travel_m": 19.0, "limits": {"travel_m": [16.0, 16.0]}}],
                   "storeys": [{"storey": "L2", "predicates": {"travel": "fail", "exits": "pass"}}]}}
    ops, stops = al.kernel_feedback(BRIEF, out, {})
    assert stops == [] and ops[0]["op"] == "add_cut"
    c = ops[0]["cut"]
    assert c == {"room": "BED", "kind": "travel", "max_mm": 16000.0, "exits": ["S2"], "basis": "model"}, c
    b = al.apply(BRIEF, ops)
    ops2, _ = al.kernel_feedback(b, out, {})
    assert ops2[0]["op"] == "tighten_cut" and ops2[0]["value"] == round(16000 * 16 / 19)
    b = al.apply(b, ops2)
    assert b["cuts"][0]["basis"] == "heuristic"


def test_non_geometric_kernel_failures_stop_the_loop_with_a_reason():
    out = {"ibc": {"rooms": [], "storeys": [{"storey": "L2", "predicates": {"exits": "fail", "capacity": "undecided"}}]}}
    ops, stops = al.kernel_feedback(BRIEF, out, {})
    assert ops == [] and len(stops) == 2 and "exits fail" in stops[0]


def test_capacity_adds_fillers_before_any_requirement_gives():
    rv = al.DeterministicReviser()
    ops = rv.revise(BRIEF, {"capacity": {"storey": "L2", "add_fillers": 2, "had": 2}, "conflict": CONFLICT["conflict"]})
    assert [o["op"] for o in ops] == ["add_fillers"], ops
    b = al.apply({**BRIEF, "rooms": BRIEF["rooms"] + [{"id": "L2_X1", "storey": "L2", "filler": True}]}, ops)
    fill = [r for r in b["rooms"] if r.get("filler")]
    assert len(fill) == 3 and all(r["storey"] == "L2" for r in fill) and len({r["id"] for r in fill}) == 3


def test_relaxing_a_stacked_room_relaxes_its_copies():
    rooms = [{"id": f"L{k}_BED", "storey": f"L{k}", "stack": "BED", "min_side_mm": 3000, "min_side_floor_mm": 2400} for k in (2, 3, 4)]
    b = {"priorities": {"min_side": 4}, "rooms": rooms}
    ops = al.DeterministicReviser().revise(b, {"conflict": [{"text": "L2_BED min side", "kind": "min_side", "room": "L2_BED"}]})
    assert sorted((o["room"], o["value"]) for o in ops) == [("L2_BED", 2700), ("L3_BED", 2700), ("L4_BED", 2700)], ops


def test_relaxing_a_typical_floor_room_relaxes_its_twins():
    rooms = [{"id": f"L{k}_A_KIT", "storey": f"L{k}", "min_side_mm": 1800, "min_side_floor_mm": 1500} for k in (2, 3, 4)]
    rooms.append({"id": "L5_A_KIT", "storey": "L5", "min_side_mm": 2400})  # different value: not a twin of this decision
    ops = al.DeterministicReviser().revise({"rooms": rooms}, {"conflict": [{"text": "L2_A_KIT min side", "kind": "min_side", "room": "L2_A_KIT"}]})
    assert sorted(o["room"] for o in ops) == ["L2_A_KIT", "L3_A_KIT", "L4_A_KIT"], ops


def test_category_probe_narrows_an_unproved_conflict():
    rv = al.DeterministicReviser()
    state = {**CONFLICT2, "category_probe": ["light"]}
    ops = rv.revise(BRIEF2, state)  # zones are cheaper, but only daylight, dropped alone, restores feasibility
    assert ops and all(o["field"] == "light" for o in ops), ops


if __name__ == "__main__":
    for name, fn in list(globals().items()):
        if name.startswith("test_"):
            fn()
            print("ok", name)
