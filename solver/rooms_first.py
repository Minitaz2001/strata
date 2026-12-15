"""Rooms-first solver v0: an intent graph -> a rectilinear plan (OR-Tools CP-SAT) -> building/1 -> the Strata kernel.

    python solver/rooms_first.py brief.json [--out-dir out] [--time 60]

The brief (`strata.intent/1`) says WHAT the floor must hold, not where:
  lot [x0, y0, x1, y1] mm; quantum_mm (coordinate grid; must divide the lot); storey {id, z_mm, height_mm};
  rooms[]: {id, name?, fixed?: [x0,y0,x1,y1], zone?: [x0,y0,x1,y1] (roughly where it goes), area_m2?: [min, max],
            min_side_mm?, light?: [edges], filler?: true,
            + any building/1 room tags (occupancy, tenancy, load_factor_ft2, corridor, exit_enclosure, ...)}
  links[]: {a, b, door_mm?: w | open_mm?: w}  rooms that must share a wall long enough for a door (or an open boundary)
  exits[]: {room, edge: front|rear|west|east, door_mm}  exterior exit doors on the lot boundary
  code: passed through to building/1 (the kernel derives limits from data/ibc2021.json)
Edges: front = y0, rear = y1, west = x0, east = x1. `light` lists the edges a room's daylight may come from.

The solver is not sound and does not need to be: it optimises cheap targets (areas near the middle of their range,
little leftover), and the kernel certifies the result or says why not. Every requirement is a CP-SAT assumption
literal, so an infeasible brief returns a MINIMAL set of requirements that cannot all hold (deletion-based MUS over the
solver's sufficient assumptions, with a time budget: labelled minimal or not-proved-minimal), named in the brief's own words.
"""
from __future__ import annotations

import argparse
import json
import math
import subprocess
import sys
import time
from pathlib import Path

from ortools.sat.python import cp_model

ROOT = Path(__file__).resolve().parents[1]
EXE = ROOT / "target" / "release" / ("strata-l0.exe" if sys.platform == "win32" else "strata-l0")
JAMB_MM = 100
LIGHT_MIN_MM = 1500  # least window wall a lit room needs on its light edge
from walls import WALL_DEFAULTS, walls_of  # noqa: E402,F401  (S9 heuristic wall thickness)

TAGS = ("occupancy", "tenancy", "load_factor", "load_factor_ft2", "corridor", "exit_enclosure", "exit_passageway",
        "exit_discharge_area", "occupiable", "scissor_group")


class Model:
    def __init__(self, brief: dict):
        import copy

        self.b = copy.deepcopy(brief)  # the model never writes into the caller's brief
        self.link_sides: dict = {}
        q = brief.get("quantum_mm", 60)
        x0, y0, x1, y1 = brief["lot"]
        if (x1 - x0) % q or (y1 - y0) % q:
            raise SystemExit(f"quantum_mm {q} must divide the lot {x1 - x0} x {y1 - y0}")
        self.q, self.lot = q, (x0, y0, x1, y1)
        self.W, self.H = (x1 - x0) // q, (y1 - y0) // q
        self.m = cp_model.CpModel()
        self.req: list[tuple[str, object]] = []  # (requirement text, assumption literal)
        self.meta: list[dict] = []  # per requirement: {"kind": pin|zone|area|min_side|light|fill|link|exit|cut, "room"/"link"/"cut"}
        self.R: dict[str, dict] = {}
        self.walls: dict = {}  # (a, b) -> [(side bool, "v"|"h", line, lo, hi)]
        # S8: storeys. A multi-storey brief lists `storeys` [{id, z_mm, height_mm}] and gives each room a `storey` id;
        # rooms, links and exits stay flat (ids are unique across the building), so everything keyed by room id works
        # unchanged. One grid per storey; rooms sharing a `stack` key are held to the same rectangle on every storey.
        w_ = walls_of(self.b)
        # one interior wall's thickness: what a clear dimension or a door's span loses to the walls at its two ends
        self.t_in = max(w_["demising"], w_["partition"]) if w_ else 0
        party = set(self.b.get("party", []))
        self.t_edge = {e: (w_["party"] if e in party else w_["exterior"]) for e in ("west", "east", "front", "rear")} if w_ else None
        self.storeys = self.b.get("storeys") or [self.b.get("storey", {"id": "L1", "z_mm": 0, "height_mm": 3000})]
        sids = [st["id"] for st in self.storeys]
        self.storey_of = {r["id"]: sids.index(r.get("storey", sids[0])) for r in self.b["rooms"]}
        self.build()

    def u(self, mm: float, up=True) -> int:
        return math.ceil(mm / self.q) if up else math.floor(mm / self.q)

    def lit(self, text: str, **meta):
        v = self.m.NewBoolVar(text[:60])
        self.req.append((text, v))
        self.meta.append(meta)
        return v

    def build(self):
        m, W, H = self.m, self.W, self.H
        x0l, y0l = self.lot[0], self.lot[1]
        areas, fill_areas = [], []
        # variable grid (Wu et al. 2018 style): K vertical and M horizontal cut lines, free to move (zero-width columns
        # allowed); each room claims a block of cells, and "the rooms fill the lot" is "every cell has exactly one room"
        g = self.b.get("grid", {})
        K, Mr = g.get("cols", 8), g.get("rows", 16)
        grids = []
        for k in range(len(self.storeys)):
            X = [m.NewIntVar(0, W, f"X{k}_{i}") for i in range(K + 1)]
            Y = [m.NewIntVar(0, H, f"Y{k}_{j}") for j in range(Mr + 1)]
            m.Add(X[0] == 0)
            m.Add(X[K] == W)
            m.Add(Y[0] == 0)
            m.Add(Y[Mr] == H)
            for i in range(K):
                m.Add(X[i] <= X[i + 1])
            for j in range(Mr):
                m.Add(Y[j] <= Y[j + 1])
            grids.append((X, Y, {(i, j): [] for i in range(K) for j in range(Mr)}, []))

        def span(lo, hi, n, tag):
            bs = []
            for i in range(n):
                b1, b2, x = m.NewBoolVar(""), m.NewBoolVar(""), m.NewBoolVar(f"{tag}{i}")
                m.Add(lo <= i).OnlyEnforceIf(b1)
                m.Add(lo > i).OnlyEnforceIf(b1.Not())
                m.Add(hi >= i + 1).OnlyEnforceIf(b2)
                m.Add(hi < i + 1).OnlyEnforceIf(b2.Not())
                m.AddBoolAnd([b1, b2]).OnlyEnforceIf(x)
                m.AddBoolOr([b1.Not(), b2.Not()]).OnlyEnforceIf(x.Not())
                bs.append(x)
            return bs

        for r in self.b["rooms"]:
            rid = r["id"]
            pres = None
            X, Y, cover, areas = grids[self.storey_of[rid]]
            v = {k: m.NewIntVar(0, W if k[0] == "x" else H, f"{k}_{rid}") for k in ("x0", "x1", "y0", "y1")}
            cl, cr = m.NewIntVar(0, K, f"cl_{rid}"), m.NewIntVar(0, K, f"cr_{rid}")
            rl, rr = m.NewIntVar(0, Mr, f"rl_{rid}"), m.NewIntVar(0, Mr, f"rr_{rid}")
            m.AddElement(cl, X, v["x0"])
            m.AddElement(cr, X, v["x1"])
            m.AddElement(rl, Y, v["y0"])
            m.AddElement(rr, Y, v["y1"])
            if r.get("filler"):
                m.Add(cl <= cr)
                m.Add(rl <= rr)
            else:
                m.Add(cl < cr)
                m.Add(rl < rr)
            inx, iny = span(cl, cr, K, f"inx_{rid}_"), span(rl, rr, Mr, f"iny_{rid}_")
            for i in range(K):
                for j in range(Mr):
                    c = m.NewBoolVar("")
                    m.AddBoolAnd([inx[i], iny[j]]).OnlyEnforceIf(c)
                    m.AddBoolOr([inx[i].Not(), iny[j].Not()]).OnlyEnforceIf(c.Not())
                    cover[(i, j)].append(c)
            w = m.NewIntVar(0, W, f"w_{rid}")
            h = m.NewIntVar(0, H, f"h_{rid}")
            m.Add(w == v["x1"] - v["x0"])
            m.Add(h == v["y1"] - v["y0"])
            a = m.NewIntVar(0, W * H, f"a_{rid}")
            m.AddMultiplicationEquality(a, [w, h])
            if r.get("filler"):
                fill_areas.append(a)
            areas.append(a)
            if "fixed" in r:
                fx0, fy0, fx1, fy1 = r["fixed"]
                L = self.lit(f"{rid} is pinned at {r['fixed']}", kind="pin", room=rid)
                for key, val in (("x0", fx0 - x0l), ("x1", fx1 - x0l), ("y0", fy0 - y0l), ("y1", fy1 - y0l)):
                    if val % self.q:
                        raise SystemExit(f"{rid} fixed coordinate {val} not on the {self.q} mm quantum")
                    m.Add(v[key] == val // self.q).OnlyEnforceIf(L)
            if "zone" in r:
                zx0, zy0, zx1, zy1 = r["zone"]
                L = self.lit(f"{rid} inside its zone {r['zone']}", kind="zone", room=rid)
                m.Add(v["x0"] >= self.u(zx0 - x0l)).OnlyEnforceIf(L)
                m.Add(v["y0"] >= self.u(zy0 - y0l)).OnlyEnforceIf(L)
                m.Add(v["x1"] <= self.u(zx1 - x0l, up=False)).OnlyEnforceIf(L)
                m.Add(v["y1"] <= self.u(zy1 - y0l, up=False)).OnlyEnforceIf(L)
            if "area_m2" in r:
                lo, hi = r["area_m2"]
                L = self.lit(f"{rid} area {lo}-{hi} m2", kind="area", room=rid)
                qq = self.q * self.q
                m.Add(a >= math.ceil(lo * 1e6 / qq)).OnlyEnforceIf(L)
                m.Add(a <= math.floor(hi * 1e6 / qq)).OnlyEnforceIf(L)
            if "min_side_mm" in r:
                clear = " clear" if self.t_in else ""
                L = self.lit(f"{rid} at least {r['min_side_mm']} mm{clear} wide", kind="min_side", room=rid)
                s_ = self.u(r["min_side_mm"] + self.t_in)
                if self.t_edge:
                    # edge-aware: a side on the lot boundary loses half the exterior / party wall there, not half an
                    # interior one (S9: a passageway against the party wall came out 1045 mm clear for 1118 asked)
                    extra = {}
                    for side, var, val in (("west", "x0", 0), ("east", "x1", W), ("front", "y0", 0), ("rear", "y1", H)):
                        b_ = m.NewBoolVar(f"on_{side}_{rid}")
                        m.Add(v[var] == val).OnlyEnforceIf(b_)
                        m.Add(v[var] != val).OnlyEnforceIf(b_.Not())
                        extra[side] = (b_, self.u(max(0, self.t_edge[side] - self.t_in) / 2))
                    m.Add(w >= s_ + extra["west"][1] * extra["west"][0] + extra["east"][1] * extra["east"][0]).OnlyEnforceIf(L)
                    m.Add(h >= s_ + extra["front"][1] * extra["front"][0] + extra["rear"][1] * extra["rear"][0]).OnlyEnforceIf(L)
                else:
                    m.Add(w >= s_).OnlyEnforceIf(L)
                    m.Add(h >= s_).OnlyEnforceIf(L)
            if not r.get("filler") and "fixed" not in r:
                m.Add(w >= 1)
                m.Add(h >= 1)
            self.R[rid] = {"v": v, "w": w, "h": h, "a": a, "pres": pres, "spec": r}
            if r.get("light"):
                L = self.lit(f"{rid} daylight from {'/'.join(r['light'])}", kind="light", room=rid)
                self.edge_contact(rid, r["light"], self.u(LIGHT_MIN_MM), L)
        for k, (X, Y, cover, areas) in enumerate(grids):
            on = f" on {self.storeys[k]['id']}" if len(grids) > 1 else ""
            Lt = self.lit(f"the rooms fill the lot{on}", kind="fill")
            for cell in cover.values():
                m.Add(sum(cell) == 1).OnlyEnforceIf(Lt)
            m.Add(sum(areas) == W * H).OnlyEnforceIf(Lt)  # implied; helps propagation
        # stacks: the same rectangle on every storey (stairs, shafts); locked by default
        stacks: dict = {}
        for r in self.b["rooms"]:
            if r.get("stack"):
                stacks.setdefault(r["stack"], []).append(r["id"])
        for key, ids in stacks.items():
            for a_, b_ in zip(ids, ids[1:]):
                L = self.lit(f"{a_} stacked over {b_} ({key})", kind="stack", room=b_)
                for kk in ("x0", "x1", "y0", "y1"):
                    m.Add(self.R[a_]["v"][kk] == self.R[b_]["v"][kk]).OnlyEnforceIf(L)
        for lk in self.b.get("links", []):
            need = (lk.get("door_mm") or lk.get("open_mm") or 900) + (2 * JAMB_MM + self.t_in if lk.get("door_mm") else 0)
            kind = f"a {lk['door_mm']} mm door" if lk.get("door_mm") else f"a {lk.get('open_mm', 900)} mm opening"
            L = self.lit(f"{lk['a']} next to {lk['b']} with {kind}", kind="link", link=[lk["a"], lk["b"]])
            self.link_sides[(lk["a"], lk["b"])] = self.adjacent(lk["a"], lk["b"], self.u(need), L)
        for ex in self.b.get("exits", []):
            L = self.lit(f"{ex['room']} has a {ex['door_mm']} mm exit door on the {ex['edge']}", kind="exit", room=ex["room"])
            self.edge_contact(ex["room"], [ex["edge"]], self.u(ex["door_mm"] + 2 * JAMB_MM + self.t_in), L)
        # kernel-derived cuts: every corner of the room within max_mm of SOME exit, twice: straight line to the exit
        # room's rectangle (distance_cut) and along the link graph through the real shared walls (route_cut; off with
        # "route": false). Both lengths never exceed travel, so with the limit the kernel must meet each is a
        # necessary condition: it never removes a plan the kernel would pass ("basis": "necessary"); a tightened cut
        # ("basis": "heuristic") may.
        for k, c in enumerate(self.b.get("cuts", [])):
            L = self.lit(f"cut {k}: {c['room']} within {c['max_mm']:.0f} mm of {'/'.join(c['exits'])} ({c['basis']})", kind="cut", cut=k, room=c["room"])
            self.distance_cut(c["room"], c["exits"], c["max_mm"], L)
            if c.get("basis") == "model" and self.route_exact(c["room"], c["exits"], c["max_mm"], L):
                pass
            elif c.get("route", True):
                self.route_cut(c["room"], c["exits"], c["max_mm"], L)
        # objective: areas near the middle of their ranges, little leftover
        dev = []
        for rid, R in self.R.items():
            r = R["spec"]
            if "area_m2" in r:
                t = round(sum(r["area_m2"]) / 2 * 1e6 / self.q ** 2)
                d = m.NewIntVar(0, W * H, f"d_{rid}")
                m.AddAbsEquality(d, R["a"] - t)
                dev.append(d)
        m.Minimize(sum(dev) + 4 * sum(fill_areas))

    def distance_cut(self, rid, exits, max_mm, L):
        m, R = self.m, self.R[rid]["v"]
        lim = int(max_mm // self.q)
        # largest integer s with s <= sqrt(2) * max_mm / q, exactly (a truncated sqrt(2) could cut a passing plan)
        lim1 = math.isqrt(int(2 * max_mm * max_mm // (self.q * self.q)))
        big = max(self.W, self.H)
        for cx, cy in ((R["x0"], R["y0"]), (R["x1"], R["y0"]), (R["x0"], R["y1"]), (R["x1"], R["y1"])):
            ors = []
            for e in exits:
                E = self.R[e]["v"]
                b = m.NewBoolVar("")
                dx, dy = m.NewIntVar(0, big, ""), m.NewIntVar(0, big, "")
                m.Add(dx >= E["x0"] - cx)
                m.Add(dx >= cx - E["x1"])
                m.Add(dy >= E["y0"] - cy)
                m.Add(dy >= cy - E["y1"])
                m.Add(dx <= lim).OnlyEnforceIf(b)
                m.Add(dy <= lim).OnlyEnforceIf(b)
                m.Add(dx + dy <= lim1).OnlyEnforceIf(b)
                ors.append(b)
            m.AddBoolOr(ors).OnlyEnforceIf(L)

    def routes(self, rid, exits, cap=12):
        """Simple paths in the link graph from rid to an exit room (not through another exit room)."""
        adj: dict = {}
        for lk in self.b.get("links", []):
            adj.setdefault(lk["a"], []).append((lk["b"], lk))
            adj.setdefault(lk["b"], []).append((lk["a"], lk))
        out, ex = [], set(exits)

        def dfs(node, path, lks):
            if len(out) >= cap:
                return
            for nb, lk in adj.get(node, []):
                if nb in path:
                    continue
                if nb in ex:
                    out.append(lks + [(node, nb, lk)])
                elif nb in self.R:
                    dfs(nb, path + [nb], lks + [(node, nb, lk)])
        if rid not in ex:
            dfs(rid, [rid], [])
        return out

    def route_cut(self, rid, exits, max_mm, L):
        """Necessary travel bound along the link graph: from every corner of rid, SOME route to an exit room has
        crossing points on the real shared walls (inside the door opening for a door, anywhere on the shared
        segment for an open link) whose polyline is within max_mm. Rooms are rectangles (convex), so the true walk
        is such a polyline and its length is the true travel the kernel's sound lower bound measures; each leg here
        is bounded below by max(|dx|, |dy|) and (|dx| + |dy|) / sqrt 2 (both <= Euclid), in 1/8-quantum units
        rounded up, and the limit carries the snap slack (a real crossing point moves < 1/2 quantum to the grid,
        so each leg changes < 1 quantum) - so the cut never removes a plan the kernel would pass."""
        m, R = self.m, self.R[rid]["v"]
        paths = self.routes(rid, exits)
        if not paths:
            return
        S = 8
        big = max(self.W, self.H)
        for corner in ((R["x0"], R["y0"]), (R["x1"], R["y0"]), (R["x0"], R["y1"]), (R["x1"], R["y1"])):
            ors = []
            for path in paths:
                b = m.NewBoolVar("")
                pts = [corner]
                for (u, w, lk) in path:
                    key = (lk["a"], lk["b"])
                    px, py = m.NewIntVar(0, self.W, ""), m.NewIntVar(0, self.H, "")
                    for (s, o, line, lo, hi) in self.walls.get(key, []):
                        along, across = (py, px) if o == "v" else (px, py)
                        m.Add(across == line).OnlyEnforceIf([s, b])
                        if lk.get("door_mm"):
                            # the door is centred on the shared wall: |2 * along - (lo + hi)| <= w / q (+ rounding)
                            wq = math.ceil(lk["door_mm"] / self.q) + 1
                            m.Add(2 * along >= lo + hi - wq).OnlyEnforceIf([s, b])
                            m.Add(2 * along <= lo + hi + wq).OnlyEnforceIf([s, b])
                        else:
                            m.Add(along >= lo).OnlyEnforceIf([s, b])
                            m.Add(along <= hi).OnlyEnforceIf([s, b])
                    pts.append((px, py))
                legs = []
                for (ax, ay), (bx, by) in zip(pts, pts[1:]):
                    dx, dy = m.NewIntVar(0, big, ""), m.NewIntVar(0, big, "")
                    m.AddAbsEquality(dx, ax - bx)
                    m.AddAbsEquality(dy, ay - by)
                    ln = m.NewIntVar(0, 4 * S * big, "")
                    m.Add(ln >= S * dx)
                    m.Add(ln >= S * dy)
                    m.Add(10000 * ln >= 7071 * S * (dx + dy))  # 0.7071 < 1/sqrt 2: still a lower bound
                    legs.append(ln)
                slack = len(legs) * (S + 1)  # snap (< 1 quantum per leg) + rounding up (< 1/S per leg)
                m.Add(sum(legs) <= int(max_mm * S // self.q) + slack).OnlyEnforceIf(b)
                ors.append(b)
            m.AddBoolOr(ors).OnlyEnforceIf(L)

    def route_exact(self, rid, exits, max_mm, L) -> bool:
        """The kernel's own travel rule, exactly (basis "model"; S7). Rooms are rectangles, so the kernel's anchored
        travel from a point is a polyline through door MIDPOINTS (to_building centres every door on its shared wall;
        open links are crossed at the midpoint here, an upper bound on the kernel's anchor lattice) ending at the
        crossing into an exit enclosure, never through another tenancy. Legs are exact: an integer d with
        d * d >= dx * dx + dy * dy in doubled quanta, i.e. the distance rounded up. On every edge of the room both
        endpoints must make the limit by ONE common route; travel along one route is convex along the edge, so every
        boundary point the kernel samples (corners and wall junctions) makes it too. Sufficient for the kernel's
        travel predicate (with 20 mm slack for door rounding); returns False when no enclosure route exists."""
        m, R = self.m, self.R[rid]["v"]
        spec = {r["id"]: r for r in self.b["rooms"]}
        ten = spec[rid].get("tenancy")
        enc = {e for e in exits if spec.get(e, {}).get("exit_enclosure")}
        from routes import simple_paths

        adj: dict = {}
        by_pair: dict = {}
        for lk in self.b.get("links", []):
            adj.setdefault(lk["a"], []).append(lk["b"])
            adj.setdefault(lk["b"], []).append(lk["a"])
            by_pair.setdefault(frozenset((lk["a"], lk["b"])), lk)
        ok = lambda v: v in self.R and not spec[v].get("exit_enclosure") and spec[v].get("tenancy") in (None, ten)
        room_paths = simple_paths(adj, rid, enc, 8, ok)[:16]
        paths = [[(u, w, by_pair[frozenset((u, w))]) for u, w in zip(rp, rp[1:])] for rp in room_paths]
        if not paths:
            return False
        big2 = 2 * max(self.W, self.H)
        lim = int((max_mm - 20) * 2 // self.q)
        mids: dict = {}

        def mid(lk):
            key = (lk["a"], lk["b"])
            if key not in mids:
                px, py = m.NewIntVar(0, 2 * self.W, ""), m.NewIntVar(0, 2 * self.H, "")
                for (sd, o, line, lo, hi) in self.walls.get(key, []):
                    if o == "v":
                        m.Add(px == 2 * line).OnlyEnforceIf(sd)
                        m.Add(py == lo + hi).OnlyEnforceIf(sd)
                    else:
                        m.Add(py == 2 * line).OnlyEnforceIf(sd)
                        m.Add(px == lo + hi).OnlyEnforceIf(sd)
                mids[key] = (px, py)
            return mids[key]

        def leg(a, b):
            dx, dy = m.NewIntVar(0, big2, ""), m.NewIntVar(0, big2, "")
            m.AddAbsEquality(dx, a[0] - b[0])
            m.AddAbsEquality(dy, a[1] - b[1])
            sx, sy = m.NewIntVar(0, big2 * big2, ""), m.NewIntVar(0, big2 * big2, "")
            m.AddMultiplicationEquality(sx, [dx, dx])
            m.AddMultiplicationEquality(sy, [dy, dy])
            d = m.NewIntVar(0, 2 * big2, "")
            dd = m.NewIntVar(0, 4 * big2 * big2, "")
            m.AddMultiplicationEquality(dd, [d, d])
            m.Add(dd >= sx + sy)
            return d

        corners = {"sw": (2 * R["x0"], 2 * R["y0"]), "se": (2 * R["x1"], 2 * R["y0"]),
                   "nw": (2 * R["x0"], 2 * R["y1"]), "ne": (2 * R["x1"], 2 * R["y1"])}
        tails = []
        for pth in paths:
            pts = [mid(lk) for (_, _, lk) in pth]
            tail = sum(leg(a, b) for a, b in zip(pts, pts[1:])) if len(pts) > 1 else 0
            tails.append((pts[0], tail))
        tot = {(c, i): leg(pt, first) + tail for c, pt in corners.items() for i, (first, tail) in enumerate(tails)}
        for e1, e2 in (("sw", "se"), ("se", "ne"), ("ne", "nw"), ("nw", "sw")):
            ors = []
            for i in range(len(tails)):
                b = m.NewBoolVar("")
                m.Add(tot[(e1, i)] <= lim).OnlyEnforceIf(b)
                m.Add(tot[(e2, i)] <= lim).OnlyEnforceIf(b)
                ors.append(b)
            m.AddBoolOr(ors).OnlyEnforceIf(L)
        return True

    def hint(self, rect: dict):
        lx, ly = self.lot[0], self.lot[1]
        for rid, r in rect.items():
            if rid in self.R:
                v = self.R[rid]["v"]
                for key, val in zip(("x0", "y0", "x1", "y1"), ((r[0] - lx) // self.q, (r[1] - ly) // self.q, (r[2] - lx) // self.q, (r[3] - ly) // self.q)):
                    self.m.AddHint(v[key], int(val))

    def edge_contact(self, rid, edges, need, L):
        m, R = self.m, self.R[rid]["v"]
        bs = []
        for e in edges:
            b = m.NewBoolVar(f"{rid}_{e}")
            if e == "front":
                m.Add(R["y0"] == 0).OnlyEnforceIf(b)
                m.Add(R["x1"] - R["x0"] >= need).OnlyEnforceIf(b)
            elif e == "rear":
                m.Add(R["y1"] == self.H).OnlyEnforceIf(b)
                m.Add(R["x1"] - R["x0"] >= need).OnlyEnforceIf(b)
            elif e == "west":
                m.Add(R["x0"] == 0).OnlyEnforceIf(b)
                m.Add(R["y1"] - R["y0"] >= need).OnlyEnforceIf(b)
            elif e == "east":
                m.Add(R["x1"] == self.W).OnlyEnforceIf(b)
                m.Add(R["y1"] - R["y0"] >= need).OnlyEnforceIf(b)
            else:
                raise SystemExit(f"unknown edge {e}")
            bs.append(b)
        m.AddBoolOr(bs).OnlyEnforceIf(L)
        self.R[rid].setdefault("edge_bools", {}).update(dict(zip(edges, bs)))

    def adjacent(self, a, b, need, L):
        m = self.m
        A, B = self.R[a]["v"], self.R[b]["v"]
        sides = {}
        for name, (eq_l, eq_r, lo_a, hi_a, lo_b, hi_b) in {
            "a_west_of_b": (A["x1"], B["x0"], A["y0"], A["y1"], B["y0"], B["y1"]),
            "b_west_of_a": (B["x1"], A["x0"], A["y0"], A["y1"], B["y0"], B["y1"]),
            "a_south_of_b": (A["y1"], B["y0"], A["x0"], A["x1"], B["x0"], B["x1"]),
            "b_south_of_a": (B["y1"], A["y0"], A["x0"], A["x1"], B["x0"], B["x1"]),
        }.items():
            s = m.NewBoolVar(f"{a}_{b}_{name}")
            m.Add(eq_l == eq_r).OnlyEnforceIf(s)
            top = m.NewIntVar(0, max(self.W, self.H), "")
            bot = m.NewIntVar(0, max(self.W, self.H), "")
            m.AddMinEquality(top, [hi_a, hi_b])
            m.AddMaxEquality(bot, [lo_a, lo_b])
            m.Add(top - bot >= need).OnlyEnforceIf(s)
            sides[name] = s
            # the shared wall when this side holds: vertical (x = line, y in [bot, top]) or horizontal
            self.walls.setdefault((a, b), []).append((s, "v" if "west" in name else "h", eq_l, bot, top))
        m.AddBoolOr(list(sides.values())).OnlyEnforceIf(L)
        return sides

    def solve(self, seconds: float):
        lits = [v for _, v in self.req]
        self.m.AddAssumptions(lits)
        s = solver(seconds)
        st = s.Solve(self.m)
        return s, st


def solver(seconds: float) -> cp_model.CpSolver:
    s = cp_model.CpSolver()
    s.parameters.max_time_in_seconds = seconds
    s.parameters.num_workers = 8
    s.parameters.use_energetic_reasoning_in_no_overlap_2d = True
    s.parameters.use_timetabling_in_no_overlap_2d = True
    return s


def minimal_conflict(brief: dict, seconds: float, trial_seconds: float | None = None, with_meta: bool = False,
                     budget_s: float = 30.0, info: dict | None = None, rank=None):
    """Deletion-based MUS with core refinement, on ONE model whose assumptions are swapped per trial.

    Start from CP-SAT's sufficient assumptions; for each requirement, re-solve with it left out (its literal unassumed,
    so the solver is free to drop it). A trial proved INFEASIBLE drops the requirement AND shrinks the set to that
    trial's own sufficient assumptions (clause-set refinement), so usually far fewer trials than requirements run.
    A trial not decided within `trial_seconds` (default: 5x the first proof, clamped to [1, 5] s) keeps its
    requirement; once `budget_s` is spent the remaining requirements are kept untested. Either way the set returned is
    a real conflict; `info["minimal"]` says whether every requirement was proved necessary, and `info["unproved"]`
    names the ones that were not. `rank(meta)` orders the tests (lowest first): pass the reviser's priority so the
    requirements it may relax are proved necessary before the budget runs out on the locked ones.
    """
    M = Model(brief)
    t0 = time.time()
    s, st = M.solve(seconds)
    first = time.time() - t0
    info = info if info is not None else {}
    info.update(minimal=False, trials=0, undecided=0)
    if st != cp_model.INFEASIBLE:
        return []
    by_var = {v.Index(): k for k, (_, v) in enumerate(M.req)}
    core = [by_var[i] for i in s.SufficientAssumptionsForInfeasibility() if i in by_var]
    ts = trial_seconds if trial_seconds is not None else min(5.0, max(1.0, 5 * first))
    names = [t for t, _ in M.req]
    proved: set[int] = set()  # requirements whose removal made the rest feasible (necessary)
    t_start = time.time()
    exhausted = False
    chunk = 1
    undecided: set[int] = set()

    def trial_without(drop: set[int]):
        M.m.ClearAssumptions()
        M.m.AddAssumptions([M.req[k][1] for k in core if k not in drop])
        s2 = solver(ts)
        s2.parameters.stop_after_first_solution = True  # a trial asks "feasible?", not "how good?"
        st2 = s2.Solve(M.m)
        info["trials"] += 1
        return s2, st2

    # adaptive chunked deletion (QuickXplain-flavoured): try to drop a whole chunk of untested requirements; on
    # INFEASIBLE drop them all (and refine to the trial's sufficient assumptions) and grow the chunk, otherwise halve
    # it; a chunk of one that is feasible proves that requirement necessary
    key = (lambda k: rank(M.meta[k])) if rank else (lambda k: 0)
    while True:
        untested = sorted((k for k in core if k not in proved), key=key)
        if not untested:
            break
        if time.time() - t_start > budget_s:
            exhausted = True
            break
        drop = set(untested[:chunk])
        s2, st2 = trial_without(drop)
        if st2 == cp_model.INFEASIBLE:
            rest = [k for k in core if k not in drop]
            sub = {by_var[x] for x in s2.SufficientAssumptionsForInfeasibility() if x in by_var}
            core = [k for k in rest if k in sub] if sub else rest
            chunk = min(chunk * 2, 16)
        elif chunk > 1:
            chunk = max(1, chunk // 2)
        else:
            if st2 in (cp_model.OPTIMAL, cp_model.FEASIBLE):
                proved.add(untested[0])
            else:  # undecided in time: kept, the set stays a conflict but minimality is not proved
                info["undecided"] += 1
                proved.add(untested[0])
                undecided.add(untested[0])
    info["minimal"] = not exhausted and not info["undecided"]
    info["unproved"] = [names[k] for k in core if k not in proved or k in undecided]
    info["trial_s"] = ts
    if with_meta:
        return [(names[j], M.meta[j]) for j in core]
    return [names[j] for j in core]


def to_building(brief: dict, M: Model, s: cp_model.CpSolver, absorb: bool = False) -> tuple[dict, dict]:
    q, (lx, ly, _, _) = M.q, M.lot
    rect = {}
    for rid, R in M.R.items():
        if R["pres"] is not None and not s.Value(R["pres"]):
            continue
        v = R["v"]
        r = [lx + s.Value(v["x0"]) * q, ly + s.Value(v["y0"]) * q, lx + s.Value(v["x1"]) * q, ly + s.Value(v["y1"]) * q]
        if r[2] > r[0] and r[3] > r[1]:
            rect[rid] = r
    M.absorbed = []
    if absorb:
        # S7: fold leftover filler rectangles into a neighbour when the union is a rectangle within the neighbour's
        # area cap (area_ceiling_m2, else the top of area_m2); enclosures never grow. The kernel judges the result.
        from absorb import absorb_fillers

        spec = {r["id"]: r for r in brief["rooms"]}
        fill = {k for k in rect if spec[k].get("filler")}
        caps = {}
        for k in rect:
            sp = spec[k]
            if sp.get("exit_enclosure") or sp.get("fixed"):
                caps[k] = 0
            elif sp.get("area_ceiling_m2") or sp.get("area_m2"):
                caps[k] = (sp.get("area_ceiling_m2") or sp["area_m2"][1]) * 1e6
        rect, M.absorbed = absorb_fillers(rect, fill, caps)
    spec = {r["id"]: r for r in brief["rooms"]}
    storey_of = M.storey_of
    verts: dict = {}
    vid = lambda p: f"v{p[0]}_{p[1]}".replace("-", "m")

    def shared(a, b):
        A, B = rect[a], rect[b]
        for (x, lo, hi) in ((A[2], max(A[1], B[1]), min(A[3], B[3])) if A[2] == B[0] else (None, 0, 0),
                            (A[0], max(A[1], B[1]), min(A[3], B[3])) if A[0] == B[2] else (None, 0, 0)):
            if x is not None and hi > lo:
                return ("v", x, lo, hi)
        for (y, lo, hi) in ((A[3], max(A[0], B[0]), min(A[2], B[2])) if A[3] == B[1] else (None, 0, 0),
                            (A[1], max(A[0], B[0]), min(A[2], B[2])) if A[1] == B[3] else (None, 0, 0)):
            if y is not None and hi > lo:
                return ("h", y, lo, hi)
        return None

    storeys_out = []
    for k, stmeta in enumerate(M.storeys):
        mine = {rid: r for rid, r in rect.items() if storey_of[rid] == k}
        pts: set[tuple[int, int]] = set()
        for r in mine.values():
            pts |= {(r[0], r[1]), (r[2], r[1]), (r[2], r[3]), (r[0], r[3])}
        doors, virtual = [], []
        for lk in brief.get("links", []):
            if lk["a"] not in mine or lk["b"] not in mine:
                continue
            sh = shared(lk["a"], lk["b"])
            if sh is None:
                continue
            if lk.get("door_mm"):
                o, c, lo, hi = sh
                mid = (lo + hi) // 2
                w = lk["door_mm"]
                p_, r_ = (mid - w // 2, mid - w // 2 + w)
                a, b = ((c, p_), (c, r_)) if o == "v" else ((p_, c), (r_, c))
                pts |= {a, b}
                doors.append({"id": lk.get("id", f"D_{lk['a']}_{lk['b']}"), "a": a, "b": b, "height": 2100,
                              "rooms": [lk["a"], lk["b"]], "clear_width_mm": w - 50})
            else:
                virtual.append([lk["a"], lk["b"]])
        # exterior exits: several on one room's edge are spread at (i + 1) / (n + 1) along it; ids stay unique
        mine_exits = [ex for ex in brief.get("exits", []) if ex["room"] in mine]
        on_edge: dict = {}
        for ex in mine_exits:
            on_edge.setdefault((ex["room"], ex["edge"]), []).append(ex)
        per_room: dict = {}
        for ex in mine_exits:
            r = mine[ex["room"]]
            w = ex["door_mm"]
            grp = on_edge[(ex["room"], ex["edge"])]
            i, n = grp.index(ex), len(grp)
            if ex["edge"] in ("front", "rear"):
                y = r[1] if ex["edge"] == "front" else r[3]
                mid = r[0] + (r[2] - r[0]) * (i + 1) // (n + 1)
                a, b = (mid - w // 2, y), (mid - w // 2 + w, y)
            else:
                x = r[0] if ex["edge"] == "west" else r[2]
                mid = r[1] + (r[3] - r[1]) * (i + 1) // (n + 1)
                a, b = (x, mid - w // 2), (x, mid - w // 2 + w)
            pts |= {a, b}
            k = per_room[ex["room"]] = per_room.get(ex["room"], 0) + 1
            did = f"X_{ex['room']}" if k == 1 else f"X_{ex['room']}_{k}"
            doors.append({"id": did, "a": a, "b": b, "height": 2100, "rooms": [ex["room"], "OUT"],
                          "exit": {"kind": "public_way"}, "clear_width_mm": w - 50})
        for p_ in pts:
            verts[vid(p_)] = list(p_)
        for d in doors:
            d["a"], d["b"] = vid(tuple(d["a"])), vid(tuple(d["b"]))
        rooms = []
        for rid, r in mine.items():
            x0, y0, x1, y1 = r
            bound = [p_ for p_ in pts if (x0 <= p_[0] <= x1 and y0 <= p_[1] <= y1) and (p_[0] in (x0, x1) or p_[1] in (y0, y1))]

            def key(pt, x0=x0, y0=y0, x1=x1, y1=y1):
                x, y = pt
                if y == y0 and x < x1:
                    return (0, x)
                if x == x1 and y < y1:
                    return (1, y)
                if y == y1 and x > x0:
                    return (2, -x)
                return (3, -y)
            room = {"id": rid, "loop": [vid(p_) for p_ in sorted(bound, key=key)]}
            sp = spec[rid]
            if sp.get("name"):
                room["name"] = sp["name"]
            for t in TAGS:
                if t in sp:
                    room[t] = sp[t]
            if sp.get("filler"):
                room.setdefault("occupiable", False)
            rooms.append(room)
        st = {kk: stmeta[kk] for kk in ("id", "z_mm", "height_mm") if kk in stmeta}
        st.update(rooms=rooms, doors=doors)
        if virtual:
            st["virtual"] = virtual
        storeys_out.append(st)
    # stairs: stacked exit enclosures on consecutive storeys (entries at the rectangle centres; the kernel's default
    # flight length applies)
    stairs = []
    by_stack: dict = {}
    byid = {r["id"]: r for r in brief["rooms"]}
    for r in brief["rooms"]:
        if r.get("stack") and r.get("exit_enclosure") and r["id"] in rect:
            by_stack.setdefault(r["stack"], []).append(r["id"])
    for key, ids in by_stack.items():
        ids = sorted(ids, key=lambda x: M.storeys[storey_of[x]]["z_mm"])
        for a, b in zip(ids, ids[1:]):
            if storey_of[b] == storey_of[a] + 1:
                ra, rb = rect[a], rect[b]
                stair = {"id": f"ST_{a}_{b}", "rooms": [a, b],
                         "entries": [[(ra[0] + ra[2]) // 2, (ra[1] + ra[3]) // 2], [(rb[0] + rb[2]) // 2, (rb[1] + rb[3]) // 2]]}
                # the flight's clear width is the brief's (1005.3.1 capacity); without it the kernel leaves capacity
                # undecided above the first storey, which is right: the plan cannot know it
                ws = [byid[x]["stair_clear_width_mm"] for x in (a, b) if byid[x].get("stair_clear_width_mm")]
                if len(ws) == 2:
                    stair["clear_width_mm"] = min(ws)
                stairs.append(stair)
    doc = {"schema": "building/1", "vertices": verts, "storeys": storeys_out, "certificates": True}
    if stairs:
        doc["stairs"] = stairs
    if brief.get("code"):
        doc["code"] = brief["code"]
    return doc, rect


def svg(rect: dict, doc: dict, lot, path: Path, title: str):
    """Plans of every storey side by side (front at the bottom)."""
    x0, y0, x1, y1 = lot
    sc = 0.025
    W, H = (x1 - x0) * sc, (y1 - y0) * sc
    sts = doc["storeys"]
    gap = 30
    out = [f'<svg xmlns="http://www.w3.org/2000/svg" width="{len(sts) * (W + gap) + 20:.0f}" height="{H + 70:.0f}" font-family="sans-serif" font-size="9">',
           f'<text x="20" y="16" font-size="11">{title}</text>']
    V = doc["vertices"]
    for k, st in enumerate(sts):
        ox = 20 + k * (W + gap)
        out.append(f'<text x="{ox:.1f}" y="{H + 62:.1f}" font-size="10">{st["id"]}</text>')
        out.append(f'<g transform="translate({ox:.1f},{H + 40:.1f}) scale(1,-1)">')
        for rm in st["rooms"]:
            r = rect[rm["id"]]
            fill = "#e8e4da" if rm.get("exit_enclosure") or rm.get("exit_passageway") else "#fafaf7"
            out.append(f'<rect x="{(r[0] - x0) * sc:.1f}" y="{(r[1] - y0) * sc:.1f}" width="{(r[2] - r[0]) * sc:.1f}" height="{(r[3] - r[1]) * sc:.1f}" fill="{fill}" stroke="#222" stroke-width="1.2"/>')
        for d in st["doors"]:
            a, b = V[d["a"]], V[d["b"]]
            out.append(f'<line x1="{(a[0] - x0) * sc:.1f}" y1="{(a[1] - y0) * sc:.1f}" x2="{(b[0] - x0) * sc:.1f}" y2="{(b[1] - y0) * sc:.1f}" stroke="{"#c0392b" if "OUT" in d["rooms"] else "#2e86c1"}" stroke-width="3.5"/>')
        out.append("</g>")
        for rm in st["rooms"]:
            r = rect[rm["id"]]
            cx, cy = ((r[0] + r[2]) / 2 - x0) * sc + ox, H + 40 - ((r[1] + r[3]) / 2 - y0) * sc
            area = (r[2] - r[0]) * (r[3] - r[1]) / 1e6
            out.append(f'<text x="{cx:.1f}" y="{cy:.1f}" text-anchor="middle">{rm["id"]}</text><text x="{cx:.1f}" y="{cy + 10:.1f}" text-anchor="middle" fill="#666">{area:.1f} m²</text>')
    out.append("</svg>")
    path.write_text("\n".join(out), encoding="utf-8")


def run_kernel(doc: dict, path: Path) -> dict:
    path.write_text(json.dumps(doc, indent=1), encoding="utf-8")
    r = subprocess.run([str(EXE), str(path)], capture_output=True, text=True)
    return json.loads(r.stdout)


def probe(brief: dict, seconds: float, drop_kinds: frozenset = frozenset()) -> str:
    """Feasible at all? The brief's requirements assumed except those of `drop_kinds`; first solution wins."""
    M = Model(brief)
    M.m.AddAssumptions([v for (_, v), mt in zip(M.req, M.meta) if mt.get("kind") not in drop_kinds])
    s = solver(seconds)
    s.parameters.stop_after_first_solution = True
    return s.StatusName(s.Solve(M.m))


def with_fillers(brief: dict, sid, n: int) -> dict:
    """The brief with `n` more filler rectangles on storey `sid` (None: a single-storey brief without storey keys).

    Fillers are not requirements but CAPACITY: the leftover pieces the plan may cut. Too few makes a storey infeasible
    in a way no conflict can name (round 2, run3: 2 fillers infeasible, 4 feasible), so the loop grows them itself."""
    import copy

    b = copy.deepcopy(brief)
    ids = {r["id"] for r in b["rooms"]}
    k = 0
    for _ in range(n):
        while True:
            k += 1
            rid = f"{sid or 'L'}_XA{k}"
            if rid not in ids:
                break
        ids.add(rid)
        room = {"id": rid, "filler": True}
        if sid is not None:
            room["storey"] = sid
        b["rooms"].append(room)
    return b


def storey_brief(brief: dict, sid: str) -> dict:
    """The part of a multi-storey brief on one storey (stacks dropped: a stack partner is not on this storey)."""
    import copy

    b = copy.deepcopy(brief)
    keep = {r["id"] for r in b["rooms"] if r.get("storey") == sid}
    b["rooms"] = [r for r in b["rooms"] if r["id"] in keep]
    for r in b["rooms"]:
        r.pop("stack", None)
    b["links"] = [lk for lk in b.get("links", []) if lk["a"] in keep and lk["b"] in keep]
    b["exits"] = [e for e in b.get("exits", []) if e["room"] in keep]
    b["cuts"] = [c for c in b.get("cuts", []) if c["room"] in keep]
    b["storeys"] = [st for st in b["storeys"] if st["id"] == sid]
    return b


def step(brief: dict, seconds: float, workdir: Path, hint: dict | None = None, certificates: bool = False, rank=None,
         mus_budget_s: float = 30.0) -> dict:
    """One proposal: solve, and either explain infeasibility or hand the plan to the kernel."""
    workdir.mkdir(parents=True, exist_ok=True)
    t = time.time()
    M = Model(brief)
    if hint:
        M.hint(hint)
    s, st = M.solve(seconds)
    res = {"status": s.StatusName(st), "solve_s": round(time.time() - t, 2), "requirements": len(M.req)}
    if st == cp_model.INFEASIBLE:
        t2 = time.time()
        info: dict = {}
        # S8: decompose before minimising. A storey that is infeasible on its own carries a conflict that lives on that
        # storey; extract it there (a fraction of the model). Only when every storey solves alone is the conflict
        # across storeys (stacks), and the whole building is minimised.
        target = brief
        sid = M.storeys[0]["id"] if brief.get("storeys") else None
        if len(M.storeys) > 1:
            for stm in M.storeys:
                sub = storey_brief(brief, stm["id"])
                Ms = Model(sub)
                ss, sst = Ms.solve(min(seconds, 30))
                if sst == cp_model.INFEASIBLE:
                    target, sid = sub, stm["id"]
                    res["conflict_storey"] = stm["id"]
                    break
        # S9: capacity before requirements. If more leftover pieces make the storey feasible, the conflict was the
        # model's capacity, which no requirement names: say so and let the loop add them.
        have = sum(1 for r in target["rooms"] if r.get("filler") and (sid is None or r.get("storey", sid) == sid))
        if have < 12:
            more = max(2, have)
            if probe(with_fillers(target, sid, more), min(seconds, 30)) in ("FEASIBLE", "OPTIMAL"):
                res["capacity"] = {"storey": sid, "add_fillers": more, "had": have}
                res["conflict_s"] = round(time.time() - t2, 2)
                return res
        res["conflict"] = [{"text": tx, **mt} for tx, mt in minimal_conflict(target, seconds, with_meta=True, info=info,
                                                                                       rank=rank, budget_s=mus_budget_s)]
        res["conflict_minimal"] = info["minimal"]
        res["conflict_trials"] = info["trials"]
        res["conflict_unproved"] = info["unproved"]
        if not info["minimal"]:
            # an unproved conflict on a big storey names everything; ask the cheaper question instead: which ONE
            # category, dropped alone, makes the storey feasible (round 2: the probe the architect wrote by hand)
            kinds = sorted({c.get("kind") for c in res["conflict"]} - {None, "fill", "cut", "pin", "exit", "stack"})
            res["category_probe"] = [k for k in kinds if probe(target, min(seconds, 20), frozenset({k})) in ("FEASIBLE", "OPTIMAL")]
        res["conflict_s"] = round(time.time() - t2, 2)
    elif st in (cp_model.OPTIMAL, cp_model.FEASIBLE):
        doc, rect = to_building(brief, M, s, absorb=True)
        doc["certificates"] = certificates
        out = run_kernel(doc, workdir / "plan.building.json")
        res["absorbed"] = M.absorbed
        if M.absorbed and not (out.get("ibc") or {}).get("pass"):
            # merging leftovers made a room fail (or broke the input): judge the plan as solved instead
            doc2, rect2 = to_building(brief, M, s, absorb=False)
            doc2["certificates"] = certificates
            out2 = run_kernel(doc2, workdir / "plan.building.json")
            if "error" in out or (out2.get("ibc") or {}).get("pass"):
                doc, rect, out = doc2, rect2, out2
                res["absorbed"] = []
                res["absorb_reverted"] = True
        (workdir / "plan.out.json").write_text(json.dumps(out), encoding="utf-8")
        res.update(rect=rect, doc=doc, out=out)
        svg(rect, doc, M.lot, workdir / "plan.svg", f"{res['status']}, kernel {'PASS' if (out.get('ibc') or {}).get('pass') else 'not passing'}")
    return res


def main(argv):
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("brief")
    ap.add_argument("--out-dir", default=None)
    ap.add_argument("--time", type=float, default=60.0)
    a = ap.parse_args(argv[1:])
    brief = json.loads(Path(a.brief).read_text(encoding="utf-8"))
    od = Path(a.out_dir or Path(a.brief).with_suffix(""))
    od.mkdir(parents=True, exist_ok=True)
    t = time.time()
    M = Model(brief)
    s, st = M.solve(a.time)
    name = s.StatusName(st)
    report = {"brief": a.brief, "status": name, "solve_s": round(time.time() - t, 2), "requirements": len(M.req)}
    if st == cp_model.INFEASIBLE:
        t2 = time.time()
        report["minimal_conflict"] = minimal_conflict(brief, a.time)
        report["conflict_s"] = round(time.time() - t2, 2)
        print(f"INFEASIBLE in {report['solve_s']} s. These requirements cannot all hold (minimal set, {report['conflict_s']} s):")
        for c in report["minimal_conflict"]:
            print("  -", c)
    elif st in (cp_model.OPTIMAL, cp_model.FEASIBLE):
        doc, rect = to_building(brief, M, s)
        (od / "plan.building.json").write_text(json.dumps(doc, indent=1), encoding="utf-8")
        r = subprocess.run([str(EXE), str(od / "plan.building.json")], capture_output=True, text=True)
        out = json.loads(r.stdout)
        (od / "plan.out.json").write_text(json.dumps(out), encoding="utf-8")
        if "error" in out:
            report["kernel_error"] = out["error"]
            print("kernel rejected the plan:", out["error"])
        else:
            ib = out.get("ibc") or {}
            report.update(kernel_pass=ib.get("pass"), failing_codes=ib.get("failing_codes"),
                          predicates={x["storey"]: x["predicates"] for x in ib.get("storeys", [])},
                          rooms={rid: [round(v, 0) for v in r_] for rid, r_ in rect.items()},
                          diagnostics=out.get("diagnostics", []))
            print(f"{name} in {report['solve_s']} s; kernel: {'PASS' if ib.get('pass') else 'NOT PASSING ' + ', '.join(ib.get('failing_codes', []))}")
            for x in ib.get("storeys", []):
                print("  ", x["storey"], x["predicates"])
        svg(rect, doc, M.lot, od / "plan.svg", f"{Path(a.brief).stem}: {name}, kernel {'PASS' if report.get('kernel_pass') else 'not passing'}")
    else:
        print("no answer within the time limit:", name)
    (od / "report.json").write_text(json.dumps(report, indent=1), encoding="utf-8")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv))
