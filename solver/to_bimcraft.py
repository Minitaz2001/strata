"""A solved plan (building/1 from the rooms-first solver) -> a BIMCraft script: the handoff from planning to authoring.

    python solver/to_bimcraft.py PLAN.building.json BRIEF.json > plan.bimcraft.txt
    bim/target/release/bimcraft-cli run --script plan.bimcraft.txt --save plan.bimc --save plan.ifc
    bim/target/release/strata-bim plan.bimc --sprinklered

The solver plans on centre lines: the lot is the exterior walls' centre-line box, every room rectangle is bounded by wall
centre lines, and a door is a segment of its edge. Here those become BIMCraft elements, nothing per building hardcoded:

- walls: the plan's wall runs (`handoff.wall_runs`), typed by the rooms on their two sides: exterior or party (on the
  brief's `party` lot edges) toward outside, shaft around exit enclosures and shafts, demising between tenancies or
  occupancies, partition otherwise; thicknesses from the brief's `walls` block (the solver sized clear spans with them).
  Open links (`virtual`) get no wall and their rectangles become ONE room (`handoff.room_groups`).
- rooms: placed at their largest rectangle's centre, with what Strata reads: EgressRole, Occupiable, Tenancy,
  OccupancyType, AreaPerOccupant (m2). Leftover (filler) rectangles are non-occupiable "Leftover" rooms.
- doors: at the solver's door, slid into the span the thick walls leave (`handoff.door_slot`); leaf = the plan's door
  width, ClearWidth = its clear width; FireExit on exits; swung in the direction of egress (out of the building, into
  exit enclosures, into the dwelling from a corridor, into the smaller room otherwise).
- windows on the brief's lit edges (`handoff.window_slot`); a switchback stair in every exit enclosure, its width the
  brief's stair_clear_width_mm; a floor per storey on the lot box and a flat roof.
Doors that cannot fit their span with walls are reported on stderr and left out (never silently moved off their edge).
"""
from __future__ import annotations

import json
import math
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))
from handoff import door_slot, room_groups, wall_runs, window_slot  # noqa: E402
from walls import WALL_DEFAULTS, walls_of  # noqa: E402

JAMB = 25
WINDOW_MM = 1200
STAIR_W = 1118
RISER_MAX = 178
TREAD = 280


def emit(plan: dict, brief: dict) -> tuple[list[str], list[str]]:
    L: list[str] = []
    log: list[str] = []

    def cmd(_cmd, bind=None, **kw):
        s = f"{_cmd} {json.dumps(kw)}"
        L.append(f"@{bind} = {s}" if bind else s)

    spec = {r["id"]: r for r in brief["rooms"]}
    V = plan["vertices"]
    X0, Y0, X1, Y1 = brief["lot"]
    T = walls_of(brief) or dict(WALL_DEFAULTS)
    party = set(brief.get("party", []))
    t_in = max(T["demising"], T["partition"])
    types = {
        "exterior": f"Exterior {T['exterior']}", "party": f"Party {T['party']}", "shaft": f"Shaft {T['shaft']}",
        "demising": f"Demising {T['demising']}", "partition": f"Partition {T['partition']}",
    }
    rating = {"exterior": "2 HR", "party": "2 HR", "shaft": "2 HR", "demising": "1 HR"}

    # ------------------------------------------------------------------ project, levels, types, parameters
    cmd("project_info", name=brief.get("name", "Rooms-first plan"), status="SD", author="strata solver -> BIMCraft")
    cmd("elements", bind="lv", category="level")
    sts = plan["storeys"]
    cmd("modify", id="@lv.elements.0.id", name=sts[0]["id"])
    if len(sts) > 1:
        cmd("modify", id="@lv.elements.1.id", name=sts[1]["id"], elevation=sts[1]["z_mm"])
        for s in sts[2:]:
            cmd("level", name=s["id"], elevation=s["z_mm"])
        roof_z = sts[-1]["z_mm"] + sts[-1]["height_mm"]
        cmd("level", name="Roof", elevation=roof_z)
    else:
        cmd("modify", id="@lv.elements.1.id", name="Roof", elevation=sts[0]["z_mm"] + sts[0]["height_mm"])
    for k, name in types.items():
        cmd("type", category="wall", name=name, layers=[{"function": "structure", "material": "Concrete block" if k in ("exterior", "party", "shaft") else "Metal", "thickness": T[k]}])
    for p, kind, cats, pset in [("OccupancyType", "text", ["room"], "Pset_SpaceOccupancyRequirements"),
                                ("AreaPerOccupant", "area", ["room"], "Pset_SpaceOccupancyRequirements"),
                                ("FireExit", "yesno", ["door"], "Pset_DoorCommon"), ("FireRating", "text", ["door"], "Pset_DoorCommon"),
                                ("ClearWidth", "length", ["door"], "Pset_DoorCommon")]:
        cmd("parameter", name=p, kind=kind, categories=cats, sets={cats[0]: pset})
    for p, kind in [("Tenancy", "text"), ("EgressRole", "text"), ("Occupiable", "yesno")]:
        cmd("parameter", name=p, kind=kind, categories=["room"])
    cmd("parameter", name="WallFireRating", kind="text", categories=["wall"], scope="type", sets={"wall": "Pset_WallCommon"})
    for k, r in rating.items():
        cmd("type_parameter", category="wall", type=types[k], values={"WallFireRating": r})
    cmd("type", category="window", name=f"W{WINDOW_MM}", width=WINDOW_MM, height=1500, sill=760)
    door_types: set[int] = set()

    def is_core(rid):
        r = spec.get(rid, {})
        return bool(r.get("exit_enclosure") or r.get("shaft"))

    def kind_of(lo, hi, orient, line):
        if lo is None or hi is None:
            edge = {("v", X0): "west", ("v", X1): "east", ("h", Y0): "front", ("h", Y1): "rear"}.get((orient, line))
            return "party" if edge in party else "exterior"
        if is_core(lo) or is_core(hi):
            return "shaft"
        a, b = spec.get(lo, {}), spec.get(hi, {})
        if a.get("tenancy") != b.get("tenancy") or a.get("occupancy") != b.get("occupancy"):
            return "demising"
        return "partition"

    for st in sts:
        lvl = st["id"]
        rect = {}
        for r in st["rooms"]:
            xs = [V[v][0] for v in r["loop"]]
            ys = [V[v][1] for v in r["loop"]]
            rect[r["id"]] = (min(xs), min(ys), max(xs), max(ys))
        rect = {k: v for k, v in rect.items() if v[2] > v[0] and v[3] > v[1]}
        virt = {frozenset(p) for p in st.get("virtual", [])}
        runs = wall_runs(rect, virt)
        # merge collinear runs of one wall type (the run's rooms may differ; the wall doesn't care)
        typed = sorted((o, line, a, b, kind_of(lo, hi, o, line)) for o, line, a, b, lo, hi in runs)
        merged: list[list] = []
        for o, line, a, b, k in typed:
            if merged and merged[-1][0] == o and merged[-1][1] == line and merged[-1][4] == k and merged[-1][3] == a:
                merged[-1][3] = b
            else:
                merged.append([o, line, a, b, k])
        for o, line, a, b, k in merged:
            pts = [[a, line], [b, line]] if o == "h" else [[line, a], [line, b]]
            cmd("wall", points=pts, type=types[k], level=lvl)

        # ---------------- rooms
        areas = {k: (v[2] - v[0]) * (v[3] - v[1]) for k, v in rect.items()}
        for grp in room_groups(areas, virt):
            rid = grp[0]
            sp = spec.get(rid, {})
            x0, y0, x1, y1 = rect[rid]
            pt = [(x0 + x1) // 2, (y0 + y1) // 2]
            b = f"rm_{rid}"
            filler = all(spec.get(g, {}).get("filler") for g in grp)
            name = "Leftover" if filler else sp.get("name", rid)
            cmd("room", bind=b, point=pt, name=name, level=lvl)
            p = {}
            if filler or sp.get("occupiable") is False:
                p["Occupiable"] = False
            if sp.get("occupancy"):
                p["OccupancyType"] = sp["occupancy"]
            lf = sp.get("load_factor") or (sp["load_factor_ft2"] * 0.09290304 if sp.get("load_factor_ft2") else None)
            if lf:
                p["AreaPerOccupant"] = round(lf, 4)
            if sp.get("tenancy"):
                p["Tenancy"] = sp["tenancy"]
            for role in ("exit_enclosure", "exit_passageway", "exit_discharge_area", "corridor"):
                if sp.get(role):
                    p["EgressRole"] = role
            if p:
                cmd("modify", id=f"@{b}.id", params=p)

        # ---------------- doors
        busy: dict = {}
        for d in st["doors"]:
            a, b = V[d["a"]], V[d["b"]]
            horiz = a[1] == b[1]
            leaf = int(round(math.dist(a, b)))
            pos = (a[0] + b[0]) / 2 if horiz else (a[1] + b[1]) / 2
            line = a[1] if horiz else a[0]
            ra, rb = d["rooms"]
            out = "OUT" in d["rooms"]
            inside = ra if rb == "OUT" else rb
            if out:
                R = rect[inside]
                lo, hi = (R[0], R[2]) if horiz else (R[1], R[3])
            else:
                A, B = rect[ra], rect[rb]
                lo, hi = (max(A[0], B[0]), min(A[2], B[2])) if horiz else (max(A[1], B[1]), min(A[3], B[3]))
            bounds = (X0, X1) if horiz else (Y0, Y1)

            def cut(end):
                return T["exterior"] / 2 if end in bounds else max(t_in, T["shaft"]) / 2

            at = door_slot(lo, hi, pos, leaf, cut(lo), cut(hi), jamb=JAMB)
            if at is None:
                log.append(f"{lvl} {d['id']}: a {leaf} mm leaf does not fit the {hi - lo} mm edge with walls: NOT PLACED")
                continue
            if abs(at - pos) > 1:
                log.append(f"{lvl} {d['id']}: slid {at - pos:+.0f} mm to clear the walls")
            busy.setdefault(("h" if horiz else "v", line), []).append((at - leaf / 2, at + leaf / 2))
            if leaf not in door_types:
                door_types.add(leaf)
                L.insert(0, f"type {json.dumps({'category': 'door', 'name': f'D{leaf}', 'width': leaf, 'height': 2134})}")
            bnd = f"d_{d['id']}"
            xy = [at, line] if horiz else [line, at]
            cmd("door", bind=bnd, at=xy, type=f"D{leaf}", level=lvl, mark=d["id"][:40])
            # swing: toward the room it opens into; BIMCraft opens a door to the LEFT of its host's start -> end, and walls
            # here run low -> high, so the left of a horizontal wall is +y and of a vertical wall -x
            enc = [r for r in (ra, rb) if r != "OUT" and spec.get(r, {}).get("exit_enclosure")]
            if out:
                R = rect[inside]
                to_plus = (line >= R[3]) if horiz else (line >= R[2])
            else:
                if enc:
                    into = enc[0]
                elif any(spec.get(r, {}).get("corridor") for r in (ra, rb)):
                    into = rb if spec.get(ra, {}).get("corridor") else ra
                else:
                    into = min((ra, rb), key=lambda r: (rect[r][2] - rect[r][0]) * (rect[r][3] - rect[r][1]))
                R = rect[into]
                to_plus = (R[1] >= line) if horiz else (R[0] >= line)
            facing = (not to_plus) if horiz else to_plus
            if facing:
                cmd("flip", ids=[f"@{bnd}.id"], facing=True)
            p = {"ClearWidth": d.get("clear_width_mm", leaf - 50)}
            if out and d.get("exit"):
                p["FireExit"] = True
            if enc or (out and spec.get(inside, {}).get("exit_enclosure")):
                p["FireRating"] = "90 min"
            cmd("modify", id=f"@{bnd}.id", params=p)

        # ---------------- windows on lit edges
        for rid, (x0, y0, x1, y1) in rect.items():
            light = spec.get(rid, {}).get("light") or []
            for edge in light:
                o, line, a, b = {"front": ("h", Y0, x0, x1), "rear": ("h", Y1, x0, x1), "west": ("v", X0, y0, y1), "east": ("v", X1, y0, y1)}[edge]
                if (o == "h" and line not in (y0, y1)) or (o == "v" and line not in (x0, x1)):
                    continue  # the room does not reach that edge in this plan
                a2, b2 = a + t_in, b - t_in
                c = window_slot(a2, b2, WINDOW_MM, busy.get((o, line), []))
                if c is None:
                    continue
                busy.setdefault((o, line), []).append((c - WINDOW_MM / 2, c + WINDOW_MM / 2))
                cmd("window", at=[c, line] if o == "h" else [line, c], type=f"W{WINDOW_MM}", level=lvl)

        # ---------------- stairs in exit enclosures
        for rid, (x0, y0, x1, y1) in rect.items():
            sp = spec.get(rid, {})
            if not sp.get("exit_enclosure") or rid not in {r["id"] for r in st["rooms"]}:
                continue
            w = sp.get("stair_clear_width_mm", STAIR_W)
            c = T["shaft"] / 2
            cx0, cy0, cx1, cy1 = x0 + c, y0 + c, x1 - c, y1 - c
            n = max(2, math.ceil(st["height_mm"] / RISER_MAX))
            riser = round(st["height_mm"] / n, 1)
            along_y = (cy1 - cy0) >= (cx1 - cx0)
            if (cx1 - cx0 if along_y else cy1 - cy0) < 2 * w:
                log.append(f"{lvl} {rid}: enclosure {cx1 - cx0:.0f} x {cy1 - cy0:.0f} mm clear is too narrow for a {w} mm switchback: NO STAIR (capacity stays undecided)")
                continue
            if along_y:
                start, end = [cx0 + w / 2, cy0 + 1300], [cx0 + w / 2, cy1]
            else:
                start, end = [cx0 + 1300, cy0 + w / 2], [cx1, cy0 + w / 2]
            cmd("stair", start=start, end=end, width=w, riser=riser, tread=TREAD, level=lvl, landings=[{"at": n // 2, "turn": -180}])

    # ------------------------------------------------------------------ slabs and roof on the lot box
    box = [[X0, Y0], [X1, Y0], [X1, Y1], [X0, Y1]]
    for s in sts:
        cmd("floor", level=s["id"], boundary=box)
    cmd("roof", level="Roof", slope=0, overhang=0, boundary=box)
    return L, log


def main(argv: list[str]) -> int:
    if len(argv) < 2:
        print(__doc__)
        return 2
    plan = json.loads(Path(argv[0]).read_text(encoding="utf-8"))
    brief = json.loads(Path(argv[1]).read_text(encoding="utf-8"))
    lines, log = emit(plan, brief)
    for x in log:
        print(x, file=sys.stderr)
    print("\n".join(lines))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
