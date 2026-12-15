"""building/1 (rectangular rooms) -> a Sculta-Pipe script of the exploded storey stack, for the report's figure.

    python gen_stack.py PLAN.building.json BRIEF.json > stack.sculta

Each room is a 0.12 m slab inset 40 mm from its rectangle (the seams are the zero-thickness graph), coloured by egress
role; doors are dark bars on their edges; exits to the street are green; stacked exit enclosures are joined by
translucent stair shafts through the explosion gap.
"""
import json
import math
import sys

plan = json.load(open(sys.argv[1], encoding="utf-8"))
brief = json.load(open(sys.argv[2], encoding="utf-8"))
spec = {r["id"]: r for r in brief["rooms"]}
V = plan["vertices"]
GAP = 4.2  # metres between exploded storeys
T = 0.12
INSET = 0.04

PALETTE = {
    "exit_enclosure": (0.93, 0.47, 0.20),
    "exit_passageway": (0.96, 0.66, 0.25),
    "corridor": (0.98, 0.86, 0.52),
    "filler": (0.80, 0.80, 0.78),
    "retail": (0.74, 0.42, 0.34),
    "A": (0.42, 0.62, 0.80),
    "B": (0.47, 0.71, 0.58),
    "other": (0.92, 0.91, 0.88),
}


def role(rid):
    r = spec.get(rid, {})
    for k in ("exit_enclosure", "exit_passageway", "corridor", "filler"):
        if r.get(k):
            return k
    if r.get("occupancy") == "M" or "RET" in rid:
        return "retail"
    t = r.get("tenancy") or ""
    if t.endswith("A"):
        return "A"
    if t.endswith("B"):
        return "B"
    return "other"


out = ['units("m")']
for k, c in PALETTE.items():
    out.append(f'def m_{k}(x) = x | mat("{k}", color={c}, roughness=0.75)')
out.append('def m_door(x) = x | mat("door", color=(0.12, 0.12, 0.14), roughness=0.6)')
out.append('def m_exit(x) = x | mat("exit", color=(0.16, 0.62, 0.32), roughness=0.5)')
out.append('def m_stair(x) = x | mat("stair", color=(0.93, 0.47, 0.20), roughness=0.4, alpha=0.28)')
rect_of = {}
for k, st in enumerate(plan["storeys"]):
    z = k * GAP
    groups = {}
    for r in st["rooms"]:
        xs = [V[v][0] / 1000 for v in r["loop"]]
        ys = [V[v][1] / 1000 for v in r["loop"]]
        x0, y0, x1, y1 = min(xs), min(ys), max(xs), max(ys)
        if x1 - x0 < 0.1 or y1 - y0 < 0.1:
            continue
        rect_of[r["id"]] = (x0, y0, x1, y1, z)
        g = role(r["id"])
        pts = [(x0 + INSET, y0 + INSET), (x1 - INSET, y0 + INSET), (x1 - INSET, y1 - INSET), (x0 + INSET, y1 - INSET)]
        groups.setdefault(g, []).append(f"extrude2d({[(round(a, 3), round(b, 3)) for a, b in pts]}, {z}, {z + T})")
    for g, parts in groups.items():
        out.append(f"s{k}_{g} = m_{g}(union([{', '.join(parts)}]))")
    doors, exits = [], []
    for d in st["doors"]:
        a, b = V[d["a"]], V[d["b"]]
        x0, y0, x1, y1 = min(a[0], b[0]) / 1000, min(a[1], b[1]) / 1000, max(a[0], b[0]) / 1000, max(a[1], b[1]) / 1000
        w = 0.09
        if y0 == y1:
            box = f"box({round(x1 - x0, 3)}, {w}, 0.06, at=({round((x0 + x1) / 2, 3)}, {y0}, {z + T + 0.03}))"
        else:
            box = f"box({w}, {round(y1 - y0, 3)}, 0.06, at=({x0}, {round((y0 + y1) / 2, 3)}, {z + T + 0.03}))"
        (exits if "OUT" in d["rooms"] else doors).append(box)
    if doors:
        out.append(f"s{k}_doors = m_door(union([{', '.join(doors)}]))")
    if exits:
        out.append(f"s{k}_exits = m_exit(union([{', '.join(exits)}]))")
# each stair (building/1 `stairs`) as a flight rising through the explosion gap inside its enclosure
flights = []
for s in plan.get("stairs", []):
    a, b = s["rooms"]
    if a in rect_of and b in rect_of:
        x0, y0, x1, y1, za = rect_of[a]
        zb = rect_of[b][4]
        rise = zb - za - T
        run = (y1 - y0) - 0.6
        ang = math.degrees(math.atan2(rise, run))
        length = math.hypot(rise, run)
        w = min(1.118, (x1 - x0) - 0.4)
        cx, cy, cz = (x0 + x1) / 2, (y0 + y1) / 2, za + T + rise / 2
        flights.append(f"box({round(w, 3)}, {round(length, 3)}, 0.10, at=({round(cx, 3)}, {round(cy, 3)}, {round(cz, 3)}), rot=({round(ang, 2)}, 0, 0))")
if flights:
    out.append('def m_flight(x) = x | mat("flight", color=(0.55, 0.30, 0.16), roughness=0.6)')
    out.append(f"stairs = m_flight(union([{', '.join(flights)}]))")
print("\n".join(out))
