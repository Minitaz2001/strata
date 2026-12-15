"""Egress checks that a rooms-first brief fails before any geometry exists (the bubble diagram alone decides them).

    from graph_precheck import precheck; problems = precheck(brief)

On the brief's link graph (doors and openings), with exits = exterior exit doors and exit-enclosure rooms that have one:
  - every occupiable room reaches an exit (IBC 1006 / 1028),
  - through its own tenancy and untagged common rooms only (1016.2: never through another dwelling unit),
  - and, when the storey needs two exits, has two vertex-disjoint routes to two different exits unless it is the only
    exit route by design (reported as a common-path warning, not a failure: geometry decides 1006.2.1).
Each problem names the rooms involved so an agent can fix the topology before asking the solver for a plan.
"""
from __future__ import annotations

from collections import deque


def precheck(brief: dict, required_exits: int = 2) -> list[dict]:
    rooms = {r["id"]: r for r in brief["rooms"]}
    adj: dict[str, set[str]] = {k: set() for k in rooms}
    for lk in brief.get("links", []):
        if lk["a"] in rooms and lk["b"] in rooms:
            adj[lk["a"]].add(lk["b"])
            adj[lk["b"]].add(lk["a"])
    enc = {k for k, r in rooms.items() if r.get("exit_enclosure") or r.get("exit_passageway")}
    # exit access ends at an exit enclosure's door (S8: upper storeys leave by the stairs)
    exit_rooms = {ex["room"] for ex in brief.get("exits", [])} | enc
    exits = sorted(exit_rooms)
    problems: list[dict] = []
    # the program against the lot: if every room at its largest still leaves space, that space must end up as leftover
    # (filler) however the plan is drawn; say so before solving instead of drawing junk rooms (S7)
    lot = None
    if brief.get("lot"):
        x0, y0, x1, y1 = brief["lot"]
        lot = (x1 - x0) * (y1 - y0) / 1e6
    for sid in sorted({r.get("storey") for r in brief["rooms"]}, key=str) if lot else []:
        top = 0.0
        for r in brief["rooms"]:
            if r.get("filler") or r.get("storey") != sid:
                continue
            if r.get("fixed"):
                fx0, fy0, fx1, fy1 = r["fixed"]
                top += (fx1 - fx0) * (fy1 - fy0) / 1e6
            elif r.get("area_ceiling_m2") or r.get("area_m2"):
                top += r.get("area_ceiling_m2") or r["area_m2"][1]
            else:
                top = float("inf")
        if top < lot - 0.5:
            on = f"on {sid}: " if sid else ""
            problems.append({"code": "PROGRAM_UNDER_LOT", "severity": "warning", "rooms": [],
                             "message": f"{on}the rooms at their largest cover {top:.1f} of {lot:.1f} m2: at least {lot - top:.1f} m2 will be leftover (raise some area_m2 maxima or add rooms)"})
    by_storey: dict = {}
    for e in exits:
        by_storey.setdefault(rooms[e].get("storey"), []).append(e)
    for sid, ex in (by_storey.items() if by_storey else [(None, [])]):
        if len(ex) < required_exits:
            problems.append({"code": "TOO_FEW_EXITS", "severity": "warning", "rooms": ex,
                             "message": f"storey {sid or ''} has {len(ex)} exit(s) and needs {required_exits} (1006.3.3) unless it qualifies as a single-exit story (1006.3.4)"})

    def reach(src: str, allowed) -> set[str]:
        seen, q = {src}, deque([src])
        while q:
            u = q.popleft()
            for v in adj[u]:
                if v not in seen and allowed(v):
                    seen.add(v)
                    q.append(v)
        return seen

    for rid, r in rooms.items():
        if r.get("filler") or rid in enc or r.get("occupiable") is False:
            continue
        ten = r.get("tenancy")
        ok = lambda v: rooms[v].get("tenancy") in (None, ten) or v in enc
        free = reach(rid, lambda v: True)
        own = reach(rid, ok)
        if not (free & exit_rooms):
            problems.append({"code": "NO_ROUTE_OUT", "rooms": [rid], "message": f"{rid} has no route to any exit in the link graph"})
        elif not (own & exit_rooms):
            others = sorted({rooms[v].get("tenancy") for v in free if rooms[v].get("tenancy") not in (None, ten)})
            problems.append({"code": "THROUGH_TENANCY", "rooms": [rid], "message": f"{rid} ({ten}) reaches an exit only through another tenancy {others} (1016.2)"})
        else:
            # two different exits through vertex-disjoint routes: remove each single intermediate room and see if an exit survives
            hit = own & exit_rooms
            if required_exits >= 2 and len(hit) >= 2:
                cut = [v for v in own - {rid} - exit_rooms if not (reach(rid, lambda x, v=v: ok(x) and x != v) & exit_rooms) or len(reach(rid, lambda x, v=v: ok(x) and x != v) & exit_rooms) < 2]
                if cut:
                    problems.append({"code": "COMMON_PATH", "rooms": [rid] + sorted(cut)[:3], "severity": "warning",
                                     "message": f"every route from {rid} to two exits passes {sorted(cut)[:3]}: a common path whose length geometry must keep within 1006.2.1"})
    return problems


if __name__ == "__main__":
    import json
    import sys

    for p in precheck(json.loads(open(sys.argv[1], encoding="utf-8").read())):
        print(p["code"], p.get("severity", "error"), "-", p["message"])
