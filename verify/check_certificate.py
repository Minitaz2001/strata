"""Zero-dependency verifier for Strata `strata.travel_certificate/1` proofs.

Checks a compiled Strata output (with `"certificates": true`) or a standalone
`strata.travel_certificate/1` JSON object without trusting the Rust kernel:
  1. Strict integer type and range guards (rejects bools, floats, strings, negative/OOB IDs).
  2. Exact geometric bracket verification of every edge weight [wl, wh] from raw 2x-mm
     coordinates, throat/exit anchors, or stair lengths at integer scale K = 2_000_000.
  3. Dual potential feasibility: p[x] == 0 for every exit x, and |p[u] - p[v]| <= wl on
     every edge, proving p[v] / K is a lower bound on the exact shortest path.
  4. Primal witness verification: every claimed room's witness path walks valid graph edges
     from its claimed node to an exit with sum(wh) <= hi, proving hi / K is an upper bound;
     plus whole-graph `node_hi`/`node_next` upper-bound DAG verification.
  5. Whole-room continuous travel verification (`continuous_claims[]` for `clearance_mm == 0`):
     exact integer area conservation (`sum(area2(leaf)) == room_area2_sub`), every leaf CCW and
     inside the room free space F_0, every vertex witness edge geometrically valid in F_0 with
     `hi_v >= node_hi[wn] + witness_wh` and `lo_v <= min_{visible u}(pot[u] + seg_lo)`, and
     every leaf upper bound `U(T) <= hi`.

Usage:
    python verify/check_certificate.py compiled_output.json
"""

from __future__ import annotations

import json
import math
import sys
from fractions import Fraction
from typing import Any


def _is_int(v: Any) -> bool:
    return isinstance(v, int) and not isinstance(v, bool)


def _is_pt2(v: Any) -> bool:
    return isinstance(v, list) and len(v) == 2 and _is_int(v[0]) and _is_int(v[1])


def _cross(a: tuple[int, int], b: tuple[int, int], c: tuple[int, int]) -> int:
    return (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])


def _on_seg(a: tuple[int, int], b: tuple[int, int], p: tuple[int, int]) -> bool:
    return (
        _cross(a, b, p) == 0
        and min(a[0], b[0]) <= p[0] <= max(a[0], b[0])
        and min(a[1], b[1]) <= p[1] <= max(a[1], b[1])
    )


def _proper_cross(
    a: tuple[int, int], b: tuple[int, int], c: tuple[int, int], d: tuple[int, int]
) -> bool:
    c1 = _cross(a, b, c)
    c2 = _cross(a, b, d)
    c3 = _cross(c, d, a)
    c4 = _cross(c, d, b)
    return ((c1 > 0 and c2 < 0) or (c1 < 0 and c2 > 0)) and (
        (c3 > 0 and c4 < 0) or (c3 < 0 and c4 > 0)
    )


def _area2(ring: list[tuple[int, int]]) -> int:
    n = len(ring)
    return sum(
        ring[i][0] * ring[(i + 1) % n][1] - ring[(i + 1) % n][0] * ring[i][1]
        for i in range(n)
    )


def _pt_status(pt: tuple[int, int], ring: list[tuple[int, int]]) -> int:
    """0 = ON boundary, 1 = strictly IN, -1 = strictly OUT."""
    n = len(ring)
    for i in range(n):
        if _on_seg(ring[i], ring[(i + 1) % n], pt):
            return 0
    odd = False
    x, y = pt
    for i in range(n):
        a = ring[i]
        b = ring[(i + 1) % n]
        if (a[1] > y) != (b[1] > y):
            c = _cross(a, b, pt)
            if (c > 0) == (b[1] > a[1]):
                odd = not odd
    return 1 if odd else -1


def _in_region(
    pt: tuple[int, int], outer: list[tuple[int, int]], holes: list[list[tuple[int, int]]]
) -> bool:
    if _pt_status(pt, outer) == -1:
        return False
    return all(_pt_status(pt, h) != 1 for h in holes)


def _local_status_half(
    m2: tuple[int, int], d: tuple[int, int], ring: list[tuple[int, int]], ccw: bool
) -> int:
    """Exact status of m2/2 + eps*d (eps -> 0+) vs ring: 0=ON, 1=IN, -1=OUT."""
    n = len(ring)
    for i in range(n):
        v = (2 * ring[i][0], 2 * ring[i][1])
        if v == m2:
            nxt = (2 * ring[(i + 1) % n][0] - v[0], 2 * ring[(i + 1) % n][1] - v[1])
            prv = (2 * ring[(i - 1) % n][0] - v[0], 2 * ring[(i - 1) % n][1] - v[1])
            s, e = (nxt, prv) if ccw else (prv, nxt)
            if (s[0] * d[1] - s[1] * d[0] == 0 and s[0] * d[0] + s[1] * d[1] > 0) or (
                e[0] * d[1] - e[1] * d[0] == 0 and e[0] * d[0] + e[1] * d[1] > 0
            ):
                return 0
            se = s[0] * e[1] - s[1] * e[0]
            if se > 0:
                ins = (s[0] * d[1] - s[1] * d[0] > 0) and (d[0] * e[1] - d[1] * e[0] > 0)
            elif se < 0:
                ins = not ((e[0] * d[1] - e[1] * d[0] >= 0) and (d[0] * s[1] - d[1] * s[0] >= 0))
            elif s[0] * e[0] + s[1] * e[1] < 0:
                ins = s[0] * d[1] - s[1] * d[0] > 0
            else:
                ins = False
            return 1 if ins else -1
    for i in range(n):
        a = (2 * ring[i][0], 2 * ring[i][1])
        b = (2 * ring[(i + 1) % n][0], 2 * ring[(i + 1) % n][1])
        if _on_seg(a, b, m2):
            c = (b[0] - a[0]) * d[1] - (b[1] - a[1]) * d[0]
            if c == 0:
                return 0
            return 1 if ((c > 0) == ccw) else -1
    ring2 = [(2 * p[0], 2 * p[1]) for p in ring]
    return _pt_status(m2, ring2)


def _segment_visible(
    outer: list[tuple[int, int]],
    holes: list[list[tuple[int, int]]],
    p: tuple[int, int],
    q: tuple[int, int],
) -> bool:
    if p == q:
        return _in_region(p, outer, holes)
    bx0, bx1 = min(p[0], q[0]), max(p[0], q[0])
    by0, by1 = min(p[1], q[1]), max(p[1], q[1])
    dx, dy = q[0] - p[0], q[1] - p[1]
    dd = dx * dx + dy * dy
    hits: list[tuple[int, tuple[int, int]]] = [(0, p), (dd, q)]
    rings = [outer] + holes
    for ring in rings:
        n = len(ring)
        for i in range(n):
            a, b = ring[i], ring[(i + 1) % n]
            if max(a[0], b[0]) < bx0 or min(a[0], b[0]) > bx1 or max(a[1], b[1]) < by0 or min(a[1], b[1]) > by1:
                continue
            if _proper_cross(p, q, a, b):
                return False
            if bx0 <= a[0] <= bx1 and by0 <= a[1] <= by1 and _cross(p, q, a) == 0:
                hits.append(((a[0] - p[0]) * dx + (a[1] - p[1]) * dy, a))
    # Pinch check at interior vertex hits
    co = _area2(outer) > 0
    hc = [_area2(h) > 0 for h in holes]
    for t, v in hits[2:]:
        if 0 < t < dd:
            rays = []
            for ring in rings:
                rn = len(ring)
                for ri in range(rn):
                    if ring[ri] == v:
                        prv = ring[(ri - 1) % rn]
                        nxt = ring[(ri + 1) % rn]
                        rays.append((prv[0] - v[0], prv[1] - v[1]))
                        rays.append((nxt[0] - v[0], nxt[1] - v[1]))
            if len(rays) > 2:
                # Full pinch sector check
                from functools import cmp_to_key

                def half(d: tuple[int, int]) -> int:
                    return 0 if (d[1] > 0 or (d[1] == 0 and d[0] > 0)) else 1

                def cmp_dir(a: tuple[int, int], b: tuple[int, int]) -> int:
                    ha, hb = half(a), half(b)
                    if ha != hb:
                        return -1 if ha < hb else 1
                    cr = a[0] * b[1] - a[1] * b[0]
                    return -1 if cr > 0 else (1 if cr < 0 else 0)

                rays.sort(key=cmp_to_key(cmp_dir))
                brays = []
                for r in rays:
                    if not brays or cmp_dir(brays[-1], r) != 0:
                        brays.append(r)
                m = len(brays)
                v2 = (2 * v[0], 2 * v[1])
                sfree = [False] * m
                for si in range(m):
                    a, b = brays[si], brays[(si + 1) % m]
                    la, lb = abs(a[0]) + abs(a[1]), abs(b[0]) + abs(b[1])
                    cr = a[0] * b[1] - a[1] * b[0]
                    if cr > 0:
                        bis = (a[0] * lb + b[0] * la, a[1] * lb + b[1] * la)
                    elif cr < 0:
                        bis = (-(a[0] * lb + b[0] * la), -(a[1] * lb + b[1] * la))
                    else:
                        bis = (-a[1], a[0])
                    sfree[si] = _local_status_half(v2, bis, outer, co) == 1 and all(
                        _local_status_half(v2, bis, h, hc[hi]) == -1 for hi, h in enumerate(holes)
                    )

                def dir_secs(d: tuple[int, int]) -> set[int]:
                    for si in range(m):
                        if cmp_dir(brays[si], d) == 0:
                            out = set()
                            if sfree[(si - 1) % m]:
                                out.add((si - 1) % m)
                            if sfree[si]:
                                out.add(si)
                            return out
                    for si in range(m):
                        if cmp_dir(d, brays[si]) < 0:
                            sec = (si - 1) % m
                            return {sec} if sfree[sec] else set()
                    return {m - 1} if sfree[m - 1] else set()

                if not (dir_secs((p[0] - v[0], p[1] - v[1])) & dir_secs((q[0] - v[0], q[1] - v[1]))):
                    return False

    hits.sort(key=lambda h: h[0])
    uniq = [hits[0]]
    for h in hits[1:]:
        if h[0] != uniq[-1][0]:
            uniq.append(h)
    outer2 = [(2 * x, 2 * y) for x, y in outer]
    holes2 = [[(2 * x, 2 * y) for x, y in h] for h in holes]
    for (_, p0), (_, p1) in zip(uniq, uniq[1:]):
        m2 = (p0[0] + p1[0], p0[1] + p1[1])
        so = _pt_status(m2, outer2)
        if so == -1:
            return False
        on_any = so == 0
        for h2 in holes2:
            sh = _pt_status(m2, h2)
            if sh == 1:
                return False
            if sh == 0:
                on_any = True
        if on_any:
            ok_n = False
            for nrm in ((-dy, dx), (dy, -dx)):
                if _local_status_half(m2, nrm, outer, co) == 1 and all(
                    _local_status_half(m2, nrm, h, hc[hi]) == -1 for hi, h in enumerate(holes)
                ):
                    ok_n = True
                    break
            if not ok_n:
                return False
    return True


def _seg_bracket(a: list[int], b: list[int], scale: int) -> tuple[int, int]:
    if scale % 2000 != 0:
        raise ValueError(f"unsupported scale {scale} (must be multiple of 2000)")
    k = scale // 2000
    dx = a[0] - b[0]
    dy = a[1] - b[1]
    m = (dx * dx + dy * dy) * (k * k)
    r = math.isqrt(m)
    return (r, r if r * r == m else r + 1)


def _seg_bracket_sub(a: tuple[int, int], b: tuple[int, int], scale: int, sub_scale: int) -> tuple[int, int]:
    k = scale // 2000
    dx = a[0] - b[0]
    dy = a[1] - b[1]
    m = (dx * dx + dy * dy) * (k * k)
    r = math.isqrt(m)
    q = r // sub_scale
    return (q, q if (q * sub_scale) ** 2 == m else q + 1)


def _verify_continuous_claim(
    cc: Any,
    scale: int,
    nodes: list[dict[str, Any]],
    pts: list[list[int] | None],
    potentials: list[int],
    node_hi: list[int | None],
) -> tuple[bool, str]:
    if not isinstance(cc, dict):
        return False, "continuous claim is not an object"
    room = cc.get("room")
    storey = cc.get("storey")
    c_scale = cc.get("scale")
    sub_scale = cc.get("sub_scale")
    room_area2_sub = cc.get("room_area2_sub")
    lo_c = cc.get("lo")
    hi_c = cc.get("hi")
    outer_2x = cc.get("outer_2x_mm")
    holes_2x = cc.get("holes_2x_mm")
    leaves = cc.get("leaves")
    vertices = cc.get("vertices")
    leaf_count = cc.get("leaf_count")

    if c_scale != scale:
        return False, f"continuous claim {room} scale mismatch"
    if not _is_int(sub_scale) or sub_scale <= 0 or (sub_scale & (sub_scale - 1)) != 0:
        return False, f"continuous claim {room} bad sub_scale {sub_scale!r}"
    if not _is_int(room_area2_sub) or room_area2_sub <= 0:
        return False, f"continuous claim {room} bad room_area2_sub {room_area2_sub!r}"
    if not (_is_int(lo_c) and _is_int(hi_c) and 0 <= lo_c <= hi_c):
        return False, f"continuous claim {room} bad [lo, hi] [{lo_c!r}, {hi_c!r}]"
    if not isinstance(outer_2x, list) or len(outer_2x) < 3 or not all(_is_pt2(p) for p in outer_2x):
        return False, f"continuous claim {room} bad outer_2x_mm"
    if not isinstance(holes_2x, list) or any(
        not isinstance(h, list) or len(h) < 3 or not all(_is_pt2(p) for p in h) for h in holes_2x
    ):
        return False, f"continuous claim {room} bad holes_2x_mm"
    if not isinstance(leaves, list) or not leaves or leaf_count != len(leaves):
        return False, f"continuous claim {room} bad leaves/leaf_count"
    if not isinstance(vertices, list) or not vertices:
        return False, f"continuous claim {room} empty vertices"

    outer_t = [(p[0], p[1]) for p in outer_2x]
    holes_t = [[(p[0], p[1]) for p in h] for h in holes_2x]
    if _area2(outer_t) <= 0 or any(_area2(h) <= 0 for h in holes_t):
        return False, f"continuous claim {room} outer/hole rings must be strictly CCW"
    expected_area2_2x = _area2(outer_t) - sum(_area2(h) for h in holes_t)
    if expected_area2_2x <= 0 or expected_area2_2x * (sub_scale * sub_scale) != room_area2_sub:
        return False, f"continuous claim {room} room_area2_sub does not match polygon area"

    outer_sub = [(p[0] * sub_scale, p[1] * sub_scale) for p in outer_t]
    holes_sub = [[(p[0] * sub_scale, p[1] * sub_scale) for p in h] for h in holes_t]

    room_nodes: list[tuple[int, tuple[int, int]]] = []
    for idx, nd in enumerate(nodes):
        if nd.get("room") == room and nd.get("storey") == storey and node_hi[idx] is not None and pts[idx] is not None:
            room_nodes.append((idx, (pts[idx][0] * sub_scale, pts[idx][1] * sub_scale)))
    if not room_nodes:
        return False, f"continuous claim {room} has no reachable room graph nodes"
    room_node_map = dict(room_nodes)

    v_pts: list[tuple[int, int]] = []
    v_his: list[int] = []
    max_v_lo = -1
    for vi, v in enumerate(vertices):
        if not isinstance(v, dict):
            return False, f"continuous claim {room} vertex {vi} not object"
        pt = v.get("pt_sub")
        vlo = v.get("lo")
        vhi = v.get("hi")
        wn = v.get("witness_node")
        wwh = v.get("witness_wh")
        if not _is_pt2(pt):
            return False, f"continuous claim {room} vertex {vi} bad pt_sub"
        if not (_is_int(vlo) and _is_int(vhi) and 0 <= vlo <= vhi):
            return False, f"continuous claim {room} vertex {vi} bad [lo, hi]"
        if not _is_int(wn) or wn not in room_node_map or not _is_int(wwh) or wwh < 0:
            return False, f"continuous claim {room} vertex {vi} bad witness_node/wh"
        pt_t = (pt[0], pt[1])
        if not _in_region(pt_t, outer_sub, holes_sub):
            return False, f"continuous claim {room} vertex {vi} outside room"
        # Witness visibility & upper bound
        wn_pt = room_node_map[wn]
        if not _segment_visible(outer_sub, holes_sub, pt_t, wn_pt):
            return False, f"continuous claim {room} vertex {vi} witness segment blocked"
        _, sh = _seg_bracket_sub(pt_t, wn_pt, scale, sub_scale)
        if wwh < sh or vhi < node_hi[wn] + wwh:
            return False, f"continuous claim {room} vertex {vi} forged witness upper bound"
        # Lower bound against all visible room nodes
        for uid, u_pt in room_nodes:
            sl, _ = _seg_bracket_sub(pt_t, u_pt, scale, sub_scale)
            if vlo > potentials[uid] + sl:
                if _segment_visible(outer_sub, holes_sub, pt_t, u_pt):
                    return False, f"continuous claim {room} vertex {vi} lo {vlo} exceeds visible node {uid} bound {potentials[uid] + sl}"
        v_pts.append(pt_t)
        v_his.append(vhi)
        if vlo > max_v_lo:
            max_v_lo = vlo

    if lo_c > max_v_lo:
        return False, f"continuous claim {room} lo {lo_c} exceeds max vertex lo {max_v_lo}"

    outer3 = [(p[0] * 3, p[1] * 3) for p in outer_sub]
    holes3 = [[(p[0] * 3, p[1] * 3) for p in h] for h in holes_sub]
    outer2 = [(p[0] * 2, p[1] * 2) for p in outer_sub]
    holes2 = [[(p[0] * 2, p[1] * 2) for p in h] for h in holes_sub]
    all_rings = [outer_sub] + holes_sub

    # Exact 1-chain boundary equality d(sum T_i) - d(R) == 0 on canonical primitive integer lines.
    # Because every leaf T_i is strictly CCW (indicator >= 0), exact boundary cancellation proves
    # by Stokes/Green's theorem that sum 1_{int(T_i)} == 1_{int(R)} a.e.: zero overlap, zero gaps,
    # zero spillover outside R or into holes, even across bisection T-junctions.
    chain_events: dict[tuple[int, int, int, int], int] = {}

    def _add_chain_seg(pa: tuple[int, int], pb: tuple[int, int], weight: int) -> None:
        dx = pb[0] - pa[0]
        dy = pb[1] - pa[1]
        if dx == 0 and dy == 0:
            return
        g = math.gcd(abs(dx), abs(dy))
        tx, ty = dx // g, dy // g
        if tx > 0 or (tx == 0 and ty > 0):
            ux, uy, sgn = tx, ty, 1
        else:
            ux, uy, sgn = -tx, -ty, -1
        c = ux * pa[1] - uy * pa[0]
        ta = ux * pa[0] + uy * pa[1]
        tb = ux * pb[0] + uy * pb[1]
        t0, t1 = (ta, tb) if ta < tb else (tb, ta)
        delta = weight * sgn
        k0 = (ux, uy, c, t0)
        k1 = (ux, uy, c, t1)
        chain_events[k0] = chain_events.get(k0, 0) + delta
        chain_events[k1] = chain_events.get(k1, 0) - delta

    for ri in range(len(outer_sub)):
        _add_chain_seg(outer_sub[ri], outer_sub[(ri + 1) % len(outer_sub)], -1)
    for h in holes_sub:
        for ri in range(len(h)):
            # Hole boundary of room is CW, so subtracting CW is adding CCW (+1)
            _add_chain_seg(h[ri], h[(ri + 1) % len(h)], 1)

    nv = len(v_pts)
    total_area2 = 0
    for li, lf in enumerate(leaves):
        if not isinstance(lf, list) or len(lf) != 3 or not all(_is_int(x) and 0 <= x < nv for x in lf):
            return False, f"continuous claim {room} leaf {li} invalid indices"
        if len(set(lf)) != 3:
            return False, f"continuous claim {room} leaf {li} duplicate vertices"
        p0, p1, p2 = v_pts[lf[0]], v_pts[lf[1]], v_pts[lf[2]]
        a2 = _cross(p0, p1, p2)
        if a2 <= 0:
            return False, f"continuous claim {room} leaf {li} non-CCW (area2={a2})"
        total_area2 += a2
        _add_chain_seg(p0, p1, 1)
        _add_chain_seg(p1, p2, 1)
        _add_chain_seg(p2, p0, 1)

        c3 = (p0[0] + p1[0] + p2[0], p0[1] + p1[1] + p2[1])
        if not _in_region(c3, outer3, holes3):
            return False, f"continuous claim {room} leaf {li} centroid outside room"
        tri_pts = (p0, p1, p2)
        for ei in range(3):
            ea, eb = tri_pts[ei], tri_pts[(ei + 1) % 3]
            if not _in_region((ea[0] + eb[0], ea[1] + eb[1]), outer2, holes2):
                return False, f"continuous claim {room} leaf {li} edge midpoint outside room"
        for ring in all_rings:
            rn = len(ring)
            for ri in range(rn):
                ra, rb = ring[ri], ring[(ri + 1) % rn]
                for ei in range(3):
                    ea, eb = tri_pts[ei], tri_pts[(ei + 1) % 3]
                    if _proper_cross(ea, eb, ra, rb):
                        return False, f"continuous claim {room} leaf {li} edge crosses boundary"
                if _cross(p0, p1, ra) > 0 and _cross(p1, p2, ra) > 0 and _cross(p2, p0, ra) > 0:
                    return False, f"continuous claim {room} leaf {li} contains boundary vertex strictly inside"

        u_tri = min(
            v_his[lf[i]] + max(_seg_bracket_sub(tri_pts[i], tri_pts[j], scale, sub_scale)[1] for j in range(3) if j != i)
            for i in range(3)
        )
        if u_tri > hi_c:
            return False, f"continuous claim {room} leaf {li} U(T)={u_tri} > hi={hi_c}"

    if total_area2 != room_area2_sub:
        return False, f"continuous claim {room} area sum {total_area2} != room_area2_sub {room_area2_sub}"
    for key, val in chain_events.items():
        if val != 0:
            return False, f"continuous claim {room} 1-chain boundary mismatch at {key}: net={val} (overlap or uncovered gap)"

    return True, f"{room} [{lo_c}, {hi_c}] ({len(leaves)} leaves)"


def verify_certificate(cert: Any) -> tuple[bool, str]:
    """Verify a single `strata.travel_certificate/1` object. Returns (ok, message)."""
    if not isinstance(cert, dict):
        return False, "certificate must be a JSON object"
    if cert.get("schema") != "strata.travel_certificate/1":
        return False, f"unexpected schema: {cert.get('schema')!r}"

    scale = cert.get("scale")
    if not _is_int(scale) or scale <= 0 or scale % 2000 != 0:
        return False, f"bad scale: {scale!r}"

    n = cert.get("node_count")
    if not _is_int(n) or n <= 0:
        return False, f"bad node_count: {n!r}"

    nodes = cert.get("nodes")
    potentials = cert.get("potentials")
    exits = cert.get("exits")
    edges = cert.get("edges")
    claims = cert.get("claims")

    if not isinstance(nodes, list) or len(nodes) != n:
        return False, "nodes length != node_count"
    if not isinstance(potentials, list) or len(potentials) != n:
        return False, "potentials length != node_count"
    if not isinstance(exits, list) or not exits:
        return False, "exits must be a non-empty list"
    if not isinstance(edges, list):
        return False, "edges must be a list"
    if not isinstance(claims, list):
        return False, "claims must be a list"

    pts: list[list[int] | None] = [None] * n
    for idx, nd in enumerate(nodes):
        if not isinstance(nd, dict) or nd.get("id") != idx:
            return False, f"bad node entry at index {idx}"
        pt = nd.get("pt_2x_mm")
        if pt is not None:
            if not _is_pt2(pt):
                return False, f"bad pt_2x_mm at node {idx}"
            pts[idx] = pt

    for idx, p in enumerate(potentials):
        if not _is_int(p) or p < 0:
            return False, f"bad potential at node {idx}: {p!r}"

    exit_set: set[int] = set()
    for x in exits:
        if not _is_int(x) or not (0 <= x < n):
            return False, f"bad exit node id: {x!r}"
        if potentials[x] != 0:
            return False, f"exit node {x} has non-zero potential {potentials[x]}"
        exit_set.add(x)

    best_wh: dict[tuple[int, int], int] = {}
    for ei, e in enumerate(edges):
        if not isinstance(e, dict):
            return False, f"edge {ei} is not an object"
        u, v = e.get("u"), e.get("v")
        wl, wh = e.get("wl"), e.get("wh")
        if not (_is_int(u) and _is_int(v) and 0 <= u < n and 0 <= v < n):
            return False, f"edge {ei} invalid endpoints ({u!r}, {v!r})"
        if not (_is_int(wl) and _is_int(wh) and 0 <= wl <= wh):
            return False, f"edge {ei} invalid bracket [{wl!r}, {wh!r}]"

        kind = e.get("kind")
        if kind == "vis":
            if pts[u] is None or pts[v] is None:
                return False, f"edge {ei} vis missing endpoint coordinates"
            r, h = _seg_bracket(pts[u], pts[v], scale)
            if wl > r or wh < h:
                return False, f"edge {ei} vis bracket [{wl}, {wh}] violates exact [{r}, {h}]"
        elif kind == "throat":
            anchor = e.get("anchor_2x_mm")
            if pts[u] is None or pts[v] is None or not _is_pt2(anchor):
                return False, f"edge {ei} throat missing coordinates/anchor"
            r1, h1 = _seg_bracket(pts[u], anchor, scale)
            r2, h2 = _seg_bracket(anchor, pts[v], scale)
            if wl > r1 + r2 or wh < h1 + h2:
                return False, f"edge {ei} throat bracket [{wl}, {wh}] violates exact [{r1 + r2}, {h1 + h2}]"
        elif kind == "exit":
            anchor = e.get("anchor_2x_mm")
            if not _is_pt2(anchor):
                return False, f"edge {ei} exit missing anchor"
            if u in exit_set and v not in exit_set:
                geom = pts[v]
            elif v in exit_set and u not in exit_set:
                geom = pts[u]
            else:
                return False, f"edge {ei} exit must connect one room node and one exit node"
            if geom is None:
                return False, f"edge {ei} exit room node missing coordinates"
            r, h = _seg_bracket(geom, anchor, scale)
            if wl > r or wh < h:
                return False, f"edge {ei} exit bracket [{wl}, {wh}] violates exact [{r}, {h}]"
        elif kind == "stair":
            lm = e.get("length_m")
            if isinstance(lm, bool) or not isinstance(lm, (int, float)) or not math.isfinite(lm) or lm <= 0:
                return False, f"edge {ei} stair invalid length_m: {lm!r}"
            exact = Fraction(lm) * scale
            if wl > math.floor(exact) or wh < math.ceil(exact):
                return False, f"edge {ei} stair bracket [{wl}, {wh}] violates exact length {lm}"
        else:
            return False, f"edge {ei} unknown kind {kind!r}"

        if potentials[v] > potentials[u] + wl or potentials[u] > potentials[v] + wl:
            return False, f"dual violation on edge {ei} ({u}, {v}): p[{u}]={potentials[u]}, p[{v}]={potentials[v]}, wl={wl}"

        for key in ((u, v), (v, u)):
            if key not in best_wh or wh < best_wh[key]:
                best_wh[key] = wh

    for ci, c in enumerate(claims):
        if not isinstance(c, dict):
            return False, f"claim {ci} is not an object"
        node = c.get("node")
        lo = c.get("lo")
        hi = c.get("hi")
        witness = c.get("witness")
        if not _is_int(node) or not (0 <= node < n):
            return False, f"claim {ci} invalid node id {node!r}"
        if not (_is_int(lo) and _is_int(hi) and 0 <= lo <= hi):
            return False, f"claim {ci} invalid interval [{lo!r}, {hi!r}]"
        if lo > potentials[node]:
            return False, f"claim {ci} lower bound {lo} exceeds feasible potential {potentials[node]}"
        if not isinstance(witness, list) or len(witness) == 0:
            return False, f"claim {ci} empty witness"
        for w in witness:
            if not _is_int(w) or not (0 <= w < n):
                return False, f"claim {ci} invalid witness node {w!r}"
        if witness[0] != node or witness[-1] not in exit_set:
            return False, f"claim {ci} witness endpoints mismatch (start={witness[0]}, end={witness[-1]})"
        tot = 0
        for a, b in zip(witness, witness[1:]):
            if (a, b) not in best_wh:
                return False, f"claim {ci} witness edge ({a}, {b}) not in graph"
            tot += best_wh[(a, b)]
        if tot > hi:
            return False, f"claim {ci} witness upper sum {tot} exceeds claimed hi {hi}"

    # Verify whole-graph node_hi / node_next + L0.7 continuous_claims
    cclaims = cert.get("continuous_claims")
    cscope = cert.get("continuous_scope")
    clearance_mm = cert.get("clearance_mm")
    if cclaims is not None or cscope is not None:
        node_hi = cert.get("node_hi")
        node_next = cert.get("node_next")
        if not isinstance(node_hi, list) or len(node_hi) != n or not isinstance(node_next, list) or len(node_next) != n:
            return False, "missing or malformed node_hi / node_next"
        for x in exit_set:
            if node_hi[x] != 0 or node_next[x] is not None:
                return False, f"exit {x} bad node_hi/node_next"
        state = [0] * n  # 0=unvisited, 1=visiting, 2=done
        for u in range(n):
            if node_hi[u] is None:
                if node_next[u] is not None:
                    return False, f"unreachable node {u} has node_next"
                continue
            if not _is_int(node_hi[u]) or node_hi[u] < 0:
                return False, f"bad node_hi[{u}]"
            cur = u
            path = []
            while state[cur] == 0:
                state[cur] = 1
                path.append(cur)
                if cur in exit_set:
                    break
                nxt = node_next[cur]
                if not _is_int(nxt) or not (0 <= nxt < n) or node_hi[nxt] is None:
                    return False, f"node {cur} invalid node_next {nxt!r}"
                if (cur, nxt) not in best_wh:
                    return False, f"node {cur}->{nxt} edge missing in graph"
                if node_hi[cur] < best_wh[(cur, nxt)] + node_hi[nxt]:
                    return False, f"node_hi[{cur}]={node_hi[cur]} < wh + node_hi[{nxt}]"
                cur = nxt
            if state[cur] == 1 and cur not in exit_set:
                return False, f"cycle in node_next at {cur}"
            for p_u in path:
                state[p_u] = 2

        if clearance_mm == 0:
            if cscope != "whole_room_exact_dyadic" or not isinstance(cclaims, list):
                return False, f"clearance_mm==0 requires continuous_scope=='whole_room_exact_dyadic' and continuous_claims list"
            if len(cclaims) != len(claims):
                return False, f"continuous_claims count {len(cclaims)} != claims count {len(claims)}"
            for cc in cclaims:
                ok_c, msg_c = _verify_continuous_claim(cc, scale, nodes, pts, potentials, node_hi)
                if not ok_c:
                    return False, msg_c
        else:
            if cscope != "clearance_0_only" or cclaims != []:
                return False, f"clearance_mm>0 must record continuous_scope=='clearance_0_only' and empty continuous_claims"

    cc_note = f", {len(cclaims)} continuous" if isinstance(cclaims, list) and cclaims else ""
    return True, f"verified {len(claims)} claims{cc_note} across {n} nodes and {len(edges)} edges"


def verify_document(doc: Any) -> tuple[bool, list[str]]:
    """Verify either a compiled `building/1` output with `certificates` or a standalone certificate."""
    if not isinstance(doc, dict):
        return False, ["input must be a JSON object"]
    if doc.get("schema") == "strata.travel_certificate/1":
        ok, msg = verify_certificate(doc)
        return ok, [msg]
    certs = doc.get("certificates")
    if not isinstance(certs, dict) or certs.get("schema") != "strata.certificates/1":
        return False, ["missing or invalid `certificates` bundle (compile with `\"certificates\": true`)"]

    logs: list[str] = []
    ok_be, msg_be = verify_certificate(certs.get("building_egress"))
    logs.append(f"building_egress: {'OK' if ok_be else 'FAIL'} ({msg_be})")
    if not ok_be:
        return False, logs

    for idx, entry in enumerate(certs.get("ibc_exit_access", [])):
        if not isinstance(entry, dict):
            logs.append(f"ibc_exit_access[{idx}]: FAIL (not an object)")
            return False, logs
        label = f"ibc_exit_access[{entry.get('storey')}/{entry.get('tenancy')}]"
        ok_i, msg_i = verify_certificate(entry.get("certificate"))
        logs.append(f"{label}: {'OK' if ok_i else 'FAIL'} ({msg_i})")
        if not ok_i:
            return False, logs
    return True, logs


def main(argv: list[str]) -> int:
    if len(argv) != 2:
        print("usage: python verify/check_certificate.py <compiled_or_cert.json>", file=sys.stderr)
        return 2
    with open(argv[1], "r", encoding="utf-8") as f:
        data = json.load(f)
    ok, logs = verify_document(data)
    for line in logs:
        print(line)
    return 0 if ok else 1


if __name__ == "__main__":
    raise SystemExit(main(sys.argv))
