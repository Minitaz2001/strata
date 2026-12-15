"""IFC4 -> Strata `building/1`: check a model authored in Revit, ArchiCAD, BIMCraft or Bonsai with the Strata kernel.

    python tools/ifc2strata.py model.ifc -o model.building.json [--code ibc2021] [--sprinklered]
                               [--exits fireexit|exterior] [--clearance 0] [--certificates]

Strata reasons on a zero-thickness plan graph: rooms tile each storey and meet on shared edges, doors are segments of
those edges. Authoring tools give thick walls and spaces bounded by wall faces, so the converter rebuilds the graph the
way Revit and ArchiCAD bound rooms, from the walls:

1. every wall's CENTRELINE comes from its body footprint (whatever location line the author drew it on), extended by
   half the thickest wall so corners close; overshoots become dangles that polygonize drops;
2. door openings split their host centreline at the opening's extent along it, so a door is an exact edge of both
   rooms it joins;
3. the noded centrelines are polygonized per storey; each face takes the IfcSpace that overlaps it most (its name,
   occupancy, AreaPerOccupant as the IBC load factor), unnamed faces become non-occupiable rooms;
4. coordinates are rounded to whole mm once, on shared vertices, so neighbouring rooms share vertex ids.

A sidecar `<out>.map.json` maps every Strata id back to its IFC GlobalId (for `strata2bcf.py`) and lists every
assumption the conversion made. Nothing here is a code value: limits come from the command line.
"""
from __future__ import annotations

import argparse
import json
import math
import re
import sys
from pathlib import Path

import ifcopenshell
import ifcopenshell.geom
import ifcopenshell.util.element as ue
import ifcopenshell.util.placement as up
import ifcopenshell.util.unit as uu
import numpy as np
from shapely.geometry import LineString, MultiLineString, Point, Polygon
from shapely.ops import polygonize, unary_union

GEOM = ifcopenshell.geom.settings()
GEOM.set(GEOM.USE_WORLD_COORDS, True)

ROLE_KEYS = {"strata_role", "stratarole", "strataegressrole", "egressrole", "egress_role", "strata_egress_role"}
OCCUPIABLE_KEYS = {"occupiable", "strataoccupiable", "strata_occupiable"}
TENANCY_KEYS = {"tenancy", "tenant", "unit", "dwellingunit", "dwelling_unit"}


def gid(g: str) -> str:
    """IFC GlobalId -> Strata id (charset [0-9A-Za-z_$] -> [0-9A-Za-z_-], injective). Identity, never a name."""
    return g.replace("$", "-")


def prop(psets: dict, keys: set[str]):
    for pset in psets.values():
        for k, v in pset.items():
            if k.lower().replace(" ", "") in keys and v not in (None, ""):
                return v
    return None


def role_of(space, psets: dict, notes: list[str], rid: str) -> str | None:
    """Egress role: a property wins; else the name, passageway before stair ("Stair 2 Exit Passageway")."""
    v = prop(psets, ROLE_KEYS)
    if isinstance(v, str) and v.lower() in ("exit_enclosure", "exit_passageway", "exit_discharge_area", "corridor"):
        return v.lower()
    lname = " ".join(x for x in [space.Name, space.LongName, space.ObjectType] if x).lower()
    for pat, role in ((r"passage", "exit_passageway"), (r"stair", "exit_enclosure"), (r"corr|hall", "corridor")):
        if re.search(pat, lname):
            notes.append(f"ROLE_FROM_NAME {rid} {role} (name {lname!r}); set an EgressRole property to assert it")
            return role
    return None


def slug(s: str, used: set[str]) -> str:
    base = re.sub(r"[^A-Za-z0-9_.-]+", "_", s).strip("_")[:56] or "room"
    out, k = base, 2
    while out in used or out == "OUT":
        out, k = f"{base}_{k}", k + 1
    used.add(out)
    return out


def footprint(el) -> Polygon | None:
    """Plan projection (mm) of an element's body: union of its mesh triangles."""
    try:
        sh = ifcopenshell.geom.create_shape(GEOM, el)
    except Exception:
        return None
    v = np.array(sh.geometry.verts, dtype=float).reshape(-1, 3) * 1000.0
    fcs = np.array(sh.geometry.faces, dtype=int).reshape(-1, 3)
    tris = []
    for a, b, c in fcs:
        p = Polygon([v[a][:2], v[b][:2], v[c][:2]])
        if p.area > 1.0:
            tris.append(p)
    if not tris:
        return None
    u = unary_union(tris).buffer(0)
    return u if not u.is_empty else None


def mesh_points(el) -> np.ndarray | None:
    try:
        sh = ifcopenshell.geom.create_shape(GEOM, el)
    except Exception:
        return None
    return np.array(sh.geometry.verts, dtype=float).reshape(-1, 3) * 1000.0


def axis_points(wall, mm: float) -> list[tuple[float, float]] | None:
    """The wall's Axis representation in world plan coordinates (mm), straight polylines only."""
    if not wall.Representation:
        return None
    for rep in wall.Representation.Representations:
        if rep.RepresentationIdentifier != "Axis":
            continue
        m = up.get_local_placement(wall.ObjectPlacement)
        for it in rep.Items:
            pts = None
            if it.is_a("IfcPolyline"):
                pts = [p.Coordinates for p in it.Points]
            elif it.is_a("IfcIndexedPolyCurve"):
                pts = list(it.Points.CoordList)
            elif it.is_a("IfcTrimmedCurve") and it.BasisCurve.is_a("IfcLine"):
                t1, t2 = it.Trim1, it.Trim2
                if t1 and t2 and t1[0].is_a("IfcCartesianPoint") and t2[0].is_a("IfcCartesianPoint"):
                    pts = [t1[0].Coordinates, t2[0].Coordinates]
            if pts and len(pts) >= 2:
                out = []
                for p in pts:
                    q = m @ np.array([p[0], p[1], p[2] if len(p) > 2 else 0.0, 1.0])
                    out.append((q[0] * mm, q[1] * mm))
                return out
    return None


def wall_centreline(wall, mm: float):
    """(start, end, thickness) of a straight wall's centreline in mm, from its body footprint and axis direction."""
    fp = footprint(wall)
    ax = axis_points(wall, mm)
    if fp is None:
        return None
    if ax is None or len(ax) != 2:
        # no straight axis: the long centreline of the footprint's minimum rotated rectangle
        r = list(fp.minimum_rotated_rectangle.exterior.coords)[:4]
        e = [(r[i], r[(i + 1) % 4]) for i in range(4)]
        e.sort(key=lambda s: -math.dist(*s))
        (a0, a1), (b0, b1) = e[0], e[1]
        ax = [((a0[0] + b1[0]) / 2, (a0[1] + b1[1]) / 2), ((a1[0] + b0[0]) / 2, (a1[1] + b0[1]) / 2)]
    (x0, y0), (x1, y1) = ax
    L = math.hypot(x1 - x0, y1 - y0)
    if L < 1.0:
        return None
    ux, uy = (x1 - x0) / L, (y1 - y0) / L
    nx, ny = -uy, ux
    cs = list(fp.exterior.coords) if fp.geom_type == "Polygon" else [c for g in fp.geoms for c in g.exterior.coords]
    ns = [(px - x0) * nx + (py - y0) * ny for px, py in cs]
    ts = [(px - x0) * ux + (py - y0) * uy for px, py in cs]
    n_mid, thick = (min(ns) + max(ns)) / 2, max(ns) - min(ns)
    t0, t1 = min(0.0, min(ts)), max(L, max(ts))
    t0, t1 = max(t0, -thick), min(t1, L + thick)
    p = lambda t: (x0 + ux * t + nx * n_mid, y0 + uy * t + ny * n_mid)
    return {"p0": p(t0), "p1": p(t1), "u": (ux, uy), "n": (nx, ny), "origin": p(0.0), "thick": thick}


def convert(path: str, args) -> tuple[dict, dict]:
    f = ifcopenshell.open(path)
    mm = uu.calculate_unit_scale(f) * 1000.0  # project length unit -> mm
    notes: list[str] = []
    storeys = sorted(f.by_type("IfcBuildingStorey"), key=lambda s: float(s.Elevation or 0.0))
    if not storeys:
        raise SystemExit("no IfcBuildingStorey")
    # exterior doors are exits only when the model says so (Pset_DoorCommon.FireExit) or the user asserts it;
    # the rest stay untagged and the kernel counts them as POSSIBLE exits (undecided, never pass)
    exit_mode = args.exits or "fireexit"
    if exit_mode == "exterior":
        notes.append("EXITS_ASSERTED every exterior door is asserted to be an exit to a public way (--exits exterior)")

    verts: dict[str, list[int]] = {}

    def vid(x: float, y: float) -> str:
        xi, yi = int(round(x)), int(round(y))
        k = f"v{xi}_{yi}".replace("-", "m")
        verts[k] = [xi, yi]
        return k

    used_ids: set[str] = set()
    out_storeys = []
    idmap = {"rooms": {}, "doors": {}, "storeys": {}, "walls": {}}
    enclosure_faces: list[tuple[int, str, Polygon]] = []
    enc_storey: dict[str, str] = {}
    for si, st in enumerate(storeys):
        elems = ue.get_decomposition(st)
        walls = [e for e in elems if e.is_a("IfcWall") or e.is_a("IfcCurtainWall")]
        spaces = [e for e in elems if e.is_a("IfcSpace")]
        spaces += [e for e in f.by_type("IfcSpace") if ue.get_aggregate(e) == st and e not in spaces]
        cls = {}
        for w in walls:
            c = wall_centreline(w, mm)
            if c is None:
                notes.append(f"WALL_SKIPPED {w.GlobalId} {w.Name} (no straight body/axis)")
                continue
            cls[w.id()] = (w, c)
        if not cls:
            notes.append(f"STOREY_SKIPPED {st.Name} (no walls)")
            continue
        tmax = max(c["thick"] for _, c in cls.values())
        # door openings: the extent of the opening along its host centreline
        door_recs = []
        cuts: dict[int, list[float]] = {k: [] for k in cls}
        for d in [e for e in elems if e.is_a("IfcDoor")]:
            if not d.FillsVoids:
                notes.append(f"DOOR_UNHOSTED {d.GlobalId} {d.Name}")
                continue
            op = d.FillsVoids[0].RelatingOpeningElement
            host = op.VoidsElements[0].RelatingBuildingElement if op.VoidsElements else None
            if host is None or host.id() not in cls:
                notes.append(f"DOOR_HOST_MISSING {d.GlobalId} {d.Name}")
                continue
            c = cls[host.id()][1]
            pts = mesh_points(op)
            if pts is None:
                pts = mesh_points(d)
            if pts is None:
                notes.append(f"DOOR_NO_GEOMETRY {d.GlobalId}")
                continue
            ox, oy = c["origin"]
            ts = (pts[:, 0] - ox) * c["u"][0] + (pts[:, 1] - oy) * c["u"][1]
            t0, t1 = float(ts.min()), float(ts.max())
            cuts[host.id()] += [t0, t1]
            door_recs.append((d, host.id(), t0, t1))
        # centrelines, extended to close corners, split at door jambs
        ext = tmax / 2 + 10.0
        lines = []
        for k, (w, c) in cls.items():
            ox, oy = c["origin"]
            (ux, uy) = c["u"]
            ta = (c["p0"][0] - ox) * ux + (c["p0"][1] - oy) * uy - ext
            tb = (c["p1"][0] - ox) * ux + (c["p1"][1] - oy) * uy + ext
            ts = sorted({ta, tb, *[t for t in cuts[k] if ta < t < tb]})
            pts = [(ox + ux * t, oy + uy * t) for t in ts]
            lines.append(LineString(pts))
        noded = unary_union(lines)
        faces = [p for p in polygonize(noded) if p.area >= args.min_room_m2 * 1e6]
        # spaces
        sfp = [(sp, footprint(sp)) for sp in spaces]
        rooms, face_room = [], []
        for fi, fc in enumerate(faces):
            best, best_a = None, 0.0
            for sp, fp in sfp:
                if fp is None:
                    continue
                a = fc.intersection(fp).area
                if a > best_a:
                    best, best_a = sp, a
            matched = best is not None and best_a >= 0.3 * min(fc.area, footprint_area(sfp, best))
            if matched:
                nm = " ".join(x for x in [best.Name, best.LongName] if x)
                rid = slug(gid(best.GlobalId), used_ids)
            else:
                # no space: identity from the storey and the face's position (stable while the walls stay put)
                cx, cy = fc.representative_point().x, fc.representative_point().y
                nm = None
                rid = slug(f"F_{gid(st.GlobalId)}_{round(cx / 100)}_{round(cy / 100)}", used_ids)
            ext_ring = list(fc.exterior.coords)[:-1]
            if Polygon(ext_ring).exterior.is_ccw is False:
                ext_ring = ext_ring[::-1]
            loop = dedup([vid(x, y) for x, y in ext_ring])
            room = {"id": rid, "loop": loop}
            if nm:
                room["name"] = nm[:120]
            holes = []
            for h in fc.interiors:
                hl = dedup([vid(x, y) for x, y in list(h.coords)[:-1]])
                if len(hl) >= 3:
                    holes.append({"kind": "shaft", "loop": hl})
            if holes:
                room["holes"] = holes
            if matched:
                ps = ue.get_psets(best)
                occ = ps.get("Pset_SpaceOccupancyRequirements", {})
                if occ.get("OccupancyType"):
                    room["occupancy"] = str(occ["OccupancyType"])
                if occ.get("AreaPerOccupant"):
                    room["load_factor"] = float(occ["AreaPerOccupant"])
                elif args.load_factor_ft2:
                    room["load_factor_ft2"] = args.load_factor_ft2
                lname = (best.LongName or best.Name or "").lower()
                role = role_of(best, ps, notes, rid)
                if role == "exit_enclosure":
                    room["exit_enclosure"] = True
                    enclosure_faces.append((si, rid, fc))
                    enc_storey[rid] = st.GlobalId
                elif role == "exit_passageway":
                    room["exit_passageway"] = True
                elif role == "exit_discharge_area":
                    room["exit_discharge_area"] = True
                elif role == "corridor":
                    room["corridor"] = True
                ten = prop(ps, TENANCY_KEYS)
                if ten is not None and role not in ("exit_enclosure", "exit_passageway", "corridor"):
                    room["tenancy"] = str(ten)[:64]
                occ_prop = prop(ps, OCCUPIABLE_KEYS)
                if occ_prop is not None:
                    room["occupiable"] = str(occ_prop).strip().lower() in ("true", "1", "yes", "y")
                elif re.search(r"closet|shaft|mech|elec|riser|storage", lname):
                    room["occupiable"] = False
                    notes.append(f"OCCUPIABLE_FROM_NAME {rid} false (name {lname!r}); set an Occupiable property to assert it")
                idmap["rooms"][rid] = best.GlobalId
            else:
                room["occupiable"] = False
                idmap["rooms"][rid] = None
                notes.append(f"FACE_WITHOUT_SPACE {rid} ({fc.area / 1e6:.2f} m2) on {st.Name}: kept as a non-occupiable room")
            rooms.append(room)
            face_room.append((fc, rid))
        # doors
        doors = []
        for d, hid, t0, t1 in door_recs:
            c = cls[hid][1]
            ox, oy = c["origin"]
            (ux, uy), (nx, ny) = c["u"], c["n"]
            a = (ox + ux * t0, oy + uy * t0)
            b = (ox + ux * t1, oy + uy * t1)
            mx, my = (a[0] + b[0]) / 2, (a[1] + b[1]) / 2
            side = []
            for sgn in (1, -1):
                q = Point(mx + sgn * nx * (c["thick"] / 2 + 5), my + sgn * ny * (c["thick"] / 2 + 5))
                side.append(next((rid for fc, rid in face_room if fc.contains(q)), "OUT"))
            if side[0] == side[1]:
                notes.append(f"DOOR_SAME_ROOM {d.GlobalId} {d.Name} ({side[0]}): skipped")
                continue
            did = slug(gid(d.GlobalId), used_ids)
            rec = {"id": did, "a": vid(*a), "b": vid(*b), "height": int(round((d.OverallHeight or 2100) * mm)), "rooms": side if side[0] != "OUT" else side[::-1]}
            if d.Tag or d.Name:
                rec["name"] = str(d.Tag or d.Name)[:120]
            ps = ue.get_psets(d)
            cw = None
            for pset in ps.values():
                for key, v in pset.items():
                    if re.fullmatch(r"(?i)clear[ _]?width", key) and isinstance(v, (int, float)) and v > 0:
                        cw = int(round(v * mm))
            if cw:
                rec["clear_width_mm"] = cw
            if "OUT" in side:
                fe = ps.get("Pset_DoorCommon", {}).get("FireExit")
                if exit_mode == "exterior" or fe:
                    rec["exit"] = {"kind": "public_way"}
            doors.append(rec)
            idmap["doors"][did] = d.GlobalId
        out_storeys.append({"id": slug(st.Name or f"L{si + 1}", used_ids), "z_mm": int(round(float(st.Elevation or 0.0) * mm)), "rooms": rooms, "doors": doors})
        idmap["storeys"][out_storeys[-1]["id"]] = st.GlobalId
    # contiguous floor-to-floor heights
    for k, s in enumerate(out_storeys):
        nxt = out_storeys[k + 1]["z_mm"] if k + 1 < len(out_storeys) else s["z_mm"] + args.top_height_mm
        s["height_mm"] = max(1, nxt - s["z_mm"])
    # stairs: exit enclosures stacked on consecutive storeys
    stairs = []
    sid_of = {s["id"]: k for k, s in enumerate(out_storeys)}
    for (sa, ra, fa) in enclosure_faces:
        for (sb, rb, fb) in enclosure_faces:
            if sb == sa + 1 and fa.intersection(fb).area > 0.5 * min(fa.area, fb.area):
                pa, pb = fa.representative_point(), fb.representative_point()
                stairs.append({"id": slug(f"ST_{ra}_{rb}", used_ids), "rooms": [ra, rb], "entries": [[int(round(pa.x)), int(round(pa.y))], [int(round(pb.x)), int(round(pb.y))]]})
    # the authored stair width: an IfcStair contained in the lower storey whose footprint centre lies in the enclosure face
    # gives the flight's clear_width_mm (a Width / ClearWidth property, else BIMCraft's BIMCraft_Stair.Definition width);
    # nothing is assumed when no stair is found, and the kernel then leaves upper-storey capacity undecided
    flights = []
    for s_ in f.by_type("IfcStair"):
        cont = ue.get_container(s_)
        pts = mesh_points(s_)
        if pts is None:  # an aggregate (BIMCraft, Revit): its geometry is on its flights and landings
            parts = [mesh_points(x) for r in (s_.IsDecomposedBy or []) for x in r.RelatedObjects]
            parts = [x for x in parts if x is not None]
            pts = np.vstack(parts) if parts else None
        if cont is None or pts is None:
            continue
        ps_ = ue.get_psets(s_)
        w_ = None
        d_ = ps_.get("BIMCraft_Stair", {}).get("Definition")
        if d_:
            try:
                w_ = float(json.loads(d_).get("width"))  # BIMCraft's own definition, in mm
            except (ValueError, TypeError, AttributeError):
                w_ = None
        for pset in ps_.values():
            for key, v in pset.items():
                if re.fullmatch(r"(?i)(clear[ _]?)?width", key) and isinstance(v, (int, float)) and v > 0:
                    w_ = float(v) * mm  # a property, in the project's length unit
        if w_:
            flights.append((cont.GlobalId, Point(float(pts[:, 0].mean()), float(pts[:, 1].mean())), int(round(w_))))
    for stp in stairs:
        ra = stp["rooms"][0]
        fc = next((fc for (_, r_, fc) in enclosure_faces if r_ == ra), None)
        ws = [w for (cg, c, w) in flights if fc is not None and cg == enc_storey.get(ra) and fc.contains(c)]
        if ws:
            stp["clear_width_mm"] = min(ws)
    if any("clear_width_mm" in s_ for s_ in stairs):
        notes.append("STAIR_WIDTH clear_width_mm read from the IfcStair standing in each enclosure (taken as its clear width; handrail projections not deducted)")
    if enclosure_faces:
        notes.append("STAIRS_INFERRED exit enclosures (spaces named *stair*) on consecutive storeys are joined by a stair with a default 7/11 flight length; give nosing_length_m to tighten")
    doc = {"schema": "building/1", "vertices": verts, "storeys": out_storeys}
    if stairs:
        doc["stairs"] = stairs
    if args.code:
        doc["code"] = {"standard": "IBC2021", "limits": {"min_exit_door_clear_width_mm": 813}}
        if args.sprinklered or args.unsprinklered:
            doc["code"]["sprinklered"] = bool(args.sprinklered)
        else:
            notes.append("SPRINKLERS_UNKNOWN pass --sprinklered or --unsprinklered; until then a verdict passes only within the unsprinklered limit and fails only beyond the sprinklered one")
        notes.append("LIMITS per room from data/ibc2021.json by IfcSpace occupancy (Pset_SpaceOccupancyRequirements.OccupancyType); door clear width 813 mm (1010.1.1)")
    if args.clearance:
        doc["egress"] = {"clearance_mm": args.clearance}
    if args.certificates:
        doc["certificates"] = True
    return doc, {"source": str(path), "schema": f.schema, "ids": idmap, "notes": notes}


def footprint_area(sfp, sp) -> float:
    for s, fp in sfp:
        if s == sp:
            return fp.area if fp is not None else 0.0
    return 0.0


def dedup(loop: list[str]) -> list[str]:
    out = []
    for v in loop:
        if not out or out[-1] != v:
            out.append(v)
    if len(out) > 1 and out[0] == out[-1]:
        out.pop()
    return out


def main(argv: list[str]) -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("ifc")
    ap.add_argument("-o", "--out", help="building/1 JSON to write (default: <ifc>.building.json)")
    ap.add_argument("--code", choices=["ibc2021"], help="activate the IBC 2021 analysis with its default limits")
    ap.add_argument("--sprinklered", action="store_true", help="the building is sprinklered throughout (903.3.1.1/2)")
    ap.add_argument("--unsprinklered", action="store_true")
    ap.add_argument("--exits", choices=["fireexit", "exterior"], help="which exterior doors are exits: Pset_DoorCommon.FireExit (default) or every exterior door (asserted)")
    ap.add_argument("--clearance", type=int, default=0, help="walker clearance radius (mm)")
    ap.add_argument("--certificates", action="store_true")
    ap.add_argument("--load-factor-ft2", type=float, help="IBC 1004.5 load factor for spaces without Pset_SpaceOccupancyRequirements.AreaPerOccupant")
    ap.add_argument("--min-room-m2", type=float, default=0.25, help="drop polygonized faces smaller than this (wall-junction slivers)")
    ap.add_argument("--top-height-mm", type=int, default=3000)
    args = ap.parse_args(argv[1:])
    doc, meta = convert(args.ifc, args)
    out = Path(args.out or (Path(args.ifc).with_suffix("").as_posix() + ".building.json"))
    out.write_text(json.dumps(doc, indent=1), encoding="utf-8")
    Path(str(out).replace(".json", "") + ".map.json").write_text(json.dumps(meta, indent=1), encoding="utf-8")
    n_rooms = sum(len(s["rooms"]) for s in doc["storeys"])
    n_doors = sum(len(s["doors"]) for s in doc["storeys"])
    print(f"wrote {out}: {len(doc['storeys'])} storeys, {n_rooms} rooms, {n_doors} doors, {len(meta['notes'])} notes")
    for n in meta["notes"]:
        print("  " + n)
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv))
