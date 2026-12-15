"""Zero-dependency zero-trust verifier for Strata `strata.travel_certificate/1` & `ibc/1` proofs.

Supports two modes:
  1. Standalone mode:
       python verify/check_certificate.py compiled_output.json
     Verifies without trusting the Rust kernel:
       - Strict integer/type/range guards on every field.
       - Exact Euclidean [wl, wh] brackets on every vis, throat, exit, stair edge.
       - Discrete `vis` edge geometric validity inside F_c = R (-) K (inside R and disjoint
         from every open obstacle int(e (+) K)).
       - Dual potential feasibility (p[exit] == 0, |p[u] - p[v]| <= wl) and primal witness
         paths + whole-graph node_hi/node_next DAG.
       - Whole-room continuous cover checks at BOTH c == 0 and c > 0:
         * Every leaf strictly CCW, inside R, disjoint from every open obstacle int(e (+) K).
         * Exact 1-chain boundary equality d(sum T_i) == d(F_c) (zero overlap, zero gaps,
           zero spillover even across T-junctions and rational F_c vertices).
         * For c > 0, verifies d(F_c) edges lie on d(R) U d(O_e) and total F_c area equals
           exact arrangement F_c area (no dropped/shrunken F_c components).
         * Vertex visibility in F_c, witness upper bounds, visible-node lower bounds, U(T) <= hi.

  2. Full zero-trust `--input model.json` mode:
       python verify/check_certificate.py compiled_output.json --input model.json
     Adds full end-to-end checks against the raw `building/1` input:
       - Every room's outer_2x_mm and holes_2x_mm in the certificate match `model.json` exactly.
       - Every throat/exit anchor lies on an input door or virtual boundary of `model.json` with
         width >= 2 * clearance_mm (prevents forged shortcut doors).
       - IBC Chapter 10 verdicts cross-checked directly from `model.json` + certificates:
         exact rational occupant load, exact integer remoteness, exit capacity & 1005.5
         loss-of-one-exit, travel/continuous-bound consistency, and fire-separation verdict.
"""

from __future__ import annotations

import argparse
import json
from pathlib import Path
import math
import sys
from fractions import Fraction
from functools import cmp_to_key
from typing import Any


def _is_int(v: Any) -> bool:
    return isinstance(v, int) and not isinstance(v, bool)


def _is_pt2(v: Any) -> bool:
    return isinstance(v, list) and len(v) == 2 and _is_int(v[0]) and _is_int(v[1])


def _to_frac(v: Any) -> Fraction:
    if isinstance(v, Fraction):
        return v
    if _is_int(v):
        return Fraction(v)
    if isinstance(v, list) and len(v) == 2:
        if isinstance(v[0], str) and isinstance(v[1], str):
            return Fraction(int(v[0]), int(v[1]))
        if _is_int(v[0]) and _is_int(v[1]):
            return Fraction(v[0], v[1])
    raise ValueError(f"bad rational {v!r}")


def _to_rpt(v: Any) -> tuple[Fraction, Fraction]:
    if not isinstance(v, list) or len(v) != 2:
        raise ValueError(f"bad rational point {v!r}")
    return (_to_frac(v[0]), _to_frac(v[1]))


def _cross(a: tuple[int, int], b: tuple[int, int], c: tuple[int, int]) -> int:
    return (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])


def _cross_r(a: tuple[Fraction, Fraction], b: tuple[Fraction, Fraction], c: tuple[Fraction, Fraction]) -> Fraction:
    return (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])


def _on_seg(a: tuple[int, int], b: tuple[int, int], p: tuple[int, int]) -> bool:
    return (
        _cross(a, b, p) == 0
        and min(a[0], b[0]) <= p[0] <= max(a[0], b[0])
        and min(a[1], b[1]) <= p[1] <= max(a[1], b[1])
    )


def _on_seg_r(a: tuple[Fraction, Fraction], b: tuple[Fraction, Fraction], p: tuple[Fraction, Fraction]) -> bool:
    return (
        _cross_r(a, b, p) == 0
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


def _proper_cross_r(
    a: tuple[Fraction, Fraction], b: tuple[Fraction, Fraction], c: tuple[Fraction, Fraction], d: tuple[Fraction, Fraction]
) -> bool:
    c1 = _cross_r(a, b, c)
    c2 = _cross_r(a, b, d)
    c3 = _cross_r(c, d, a)
    c4 = _cross_r(c, d, b)
    return ((c1 > 0 and c2 < 0) or (c1 < 0 and c2 > 0)) and (
        (c3 > 0 and c4 < 0) or (c3 < 0 and c4 > 0)
    )


def _area2(ring: list[tuple[int, int]]) -> int:
    n = len(ring)
    return sum(
        ring[i][0] * ring[(i + 1) % n][1] - ring[(i + 1) % n][0] * ring[i][1]
        for i in range(n)
    )


def _area2_r(ring: list[tuple[Fraction, Fraction]]) -> Fraction:
    n = len(ring)
    return sum(
        (ring[i][0] * ring[(i + 1) % n][1] - ring[(i + 1) % n][0] * ring[i][1] for i in range(n)),
        Fraction(0),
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


def _pt_status_r(pt: tuple[Fraction, Fraction], ring: list[tuple[Fraction, Fraction]]) -> int:
    n = len(ring)
    for i in range(n):
        if _on_seg_r(ring[i], ring[(i + 1) % n], pt):
            return 0
    odd = False
    x, y = pt
    for i in range(n):
        a = ring[i]
        b = ring[(i + 1) % n]
        if (a[1] > y) != (b[1] > y):
            c = _cross_r(a, b, pt)
            if (c > 0) == (b[1] > a[1]):
                odd = not odd
    return 1 if odd else -1


def _in_region(
    pt: tuple[int, int], outer: list[tuple[int, int]], holes: list[list[tuple[int, int]]]
) -> bool:
    if _pt_status(pt, outer) == -1:
        return False
    return all(_pt_status(pt, h) != 1 for h in holes)


def _in_region_r(
    pt: tuple[Fraction, Fraction],
    outer: list[tuple[Fraction, Fraction]],
    holes: list[list[tuple[Fraction, Fraction]]],
) -> bool:
    if _pt_status_r(pt, outer) == -1:
        return False
    return all(_pt_status_r(pt, h) != 1 for h in holes)


def _clearance_octagon(c: int) -> list[tuple[int, int]]:
    """Integer 16-gon circumscribing the disk of radius c (L0.9; mirrors egress::clearance_octagon exactly)."""
    if c <= 0:
        return []
    up = lambda num: (c * num + 999_999_999) // 1_000_000_000
    t, bx, by = up(198_912_368), up(847_759_066), up(566_454_498)
    while True:
        v = [(c, -t), (c, t), (bx, by), (by, bx), (t, c), (-t, c), (-by, bx), (-bx, by),
             (-c, t), (-c, -t), (-bx, -by), (-by, -bx), (-t, -c), (t, -c), (by, -bx), (bx, -by)]
        ok = True
        for i in range(16):
            a, b = v[i], v[(i + 1) % 16]
            cr = a[0] * b[1] - a[1] * b[0]
            dx, dy = b[0] - a[0], b[1] - a[1]
            if cr * cr < c * c * (dx * dx + dy * dy):
                ok = False
                break
        if ok:
            return v
        t, bx, by = t + 1, bx + 1, by + 1


def _convex_hull(pts: list[tuple[int, int]]) -> list[tuple[int, int]]:
    p = sorted(set(pts))
    if len(p) <= 2:
        return p
    lower: list[tuple[int, int]] = []
    for x in p:
        while len(lower) >= 2 and _cross(lower[-2], lower[-1], x) <= 0:
            lower.pop()
        lower.append(x)
    upper: list[tuple[int, int]] = []
    for x in reversed(p):
        while len(upper) >= 2 and _cross(upper[-2], upper[-1], x) <= 0:
            upper.pop()
        upper.append(x)
    hull = lower[:-1] + upper[:-1]
    k = min(range(len(hull)), key=lambda i: (hull[i][1], hull[i][0]))
    return hull[k:] + hull[:k]


def _clearance_obstacles_2x(
    outer_2x: list[tuple[int, int]], holes_2x: list[list[tuple[int, int]]], clearance_mm: int
) -> list[list[tuple[int, int]]]:
    if clearance_mm <= 0:
        return []
    c2 = 2 * clearance_mm
    ker = _clearance_octagon(c2)
    obs: list[list[tuple[int, int]]] = []
    for ring in [outer_2x] + holes_2x:
        n = len(ring)
        for i in range(n):
            a, b = ring[i], ring[(i + 1) % n]
            pts = [(a[0] + o[0], a[1] + o[1]) for o in ker] + [(b[0] + o[0], b[1] + o[1]) for o in ker]
            obs.append(_convex_hull(pts))
    return obs


def _seg_hits_open_convex(p: tuple[int, int], q: tuple[int, int], poly: list[tuple[int, int]]) -> bool:
    dx, dy = q[0] - p[0], q[1] - p[1]
    ln, ld, un, ud = 0, 1, 1, 1
    n = len(poly)
    for i in range(n):
        a, b = poly[i], poly[(i + 1) % n]
        ex, ey = b[0] - a[0], b[1] - a[1]
        c0 = ex * (p[1] - a[1]) - ey * (p[0] - a[0])
        c1 = ex * dy - ey * dx
        if c1 == 0:
            if c0 <= 0:
                return False
        elif c1 > 0:
            if -c0 * ld > ln * c1:
                ln, ld = -c0, c1
        else:
            if c0 * ud < un * (-c1):
                un, ud = c0, -c1
        if ln * ud >= un * ld:
            return False
    return True


def _seg_hits_open_convex_r(
    p: tuple[Fraction, Fraction], q: tuple[Fraction, Fraction], poly: list[tuple[Fraction, Fraction]]
) -> bool:
    dx, dy = q[0] - p[0], q[1] - p[1]
    lo, hi = Fraction(0), Fraction(1)
    n = len(poly)
    for i in range(n):
        a, b = poly[i], poly[(i + 1) % n]
        ex, ey = b[0] - a[0], b[1] - a[1]
        c0 = ex * (p[1] - a[1]) - ey * (p[0] - a[0])
        c1 = ex * dy - ey * dx
        if c1 == 0:
            if c0 <= 0:
                return False
        elif c1 > 0:
            t = -c0 / c1
            if t > lo:
                lo = t
        else:
            t = c0 / (-c1)
            if t < hi:
                hi = t
        if lo >= hi:
            return False
    return True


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


def _fc_visible(
    outer: list[tuple[int, int]],
    holes: list[list[tuple[int, int]]],
    obs: list[list[tuple[int, int]]],
    p: tuple[int, int],
    q: tuple[int, int],
) -> bool:
    for o in obs:
        if _seg_hits_open_convex(p, q, o):
            return False
    if p == q:
        return _in_region(p, outer, holes) and all(not _seg_hits_open_convex(p, p, o) for o in obs)
    bx0, bx1 = min(p[0], q[0]), max(p[0], q[0])
    by0, by1 = min(p[1], q[1]), max(p[1], q[1])
    dx, dy = q[0] - p[0], q[1] - p[1]
    dd = dx * dx + dy * dy
    hits: list[tuple[int, tuple[int, int]]] = [(0, p), (dd, q)]
    rings = [outer] + holes
    all_rings = rings + obs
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
    for o in obs:
        for a in o:
            if bx0 <= a[0] <= bx1 and by0 <= a[1] <= by1 and _cross(p, q, a) == 0:
                hits.append(((a[0] - p[0]) * dx + (a[1] - p[1]) * dy, a))

    co = _area2(outer) > 0
    hc = [_area2(h) > 0 for h in holes]
    for t, v in hits[2:]:
        if 0 < t < dd:
            rays = []
            for ring in all_rings:
                rn = len(ring)
                for ri in range(rn):
                    if ring[ri] == v:
                        prv = ring[(ri - 1) % rn]
                        nxt = ring[(ri + 1) % rn]
                        rays.append((prv[0] - v[0], prv[1] - v[1]))
                        rays.append((nxt[0] - v[0], nxt[1] - v[1]))
            if len(rays) > 2:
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
                    sfree[si] = (
                        _local_status_half(v2, bis, outer, co) == 1
                        and all(_local_status_half(v2, bis, h, hc[hi]) == -1 for hi, h in enumerate(holes))
                        and all(_local_status_half(v2, bis, o, True) == -1 for o in obs)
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
    obs2 = [[(2 * x, 2 * y) for x, y in o] for o in obs]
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
        for o2 in obs2:
            sob = _pt_status(m2, o2)
            if sob == 1:
                return False
            if sob == 0:
                on_any = True
        if on_any:
            ok_n = False
            for nrm in ((-dy, dx), (dy, -dx)):
                if (
                    _local_status_half(m2, nrm, outer, co) == 1
                    and all(_local_status_half(m2, nrm, h, hc[hi]) == -1 for hi, h in enumerate(holes))
                    and all(_local_status_half(m2, nrm, o, True) == -1 for o in obs)
                ):
                    ok_n = True
                    break
            if not ok_n:
                return False
    return True


def _fc_visible_r(
    outer_2x: list[tuple[int, int]],
    holes_2x: list[list[tuple[int, int]]],
    obs_2x: list[list[tuple[int, int]]],
    p: tuple[Fraction, Fraction],
    q: tuple[Fraction, Fraction],
) -> bool:
    outer_r = [(Fraction(x), Fraction(y)) for x, y in outer_2x]
    holes_r = [[(Fraction(x), Fraction(y)) for x, y in h] for h in holes_2x]
    obs_r = [[(Fraction(x), Fraction(y)) for x, y in o] for o in obs_2x]
    for o in obs_r:
        if _seg_hits_open_convex_r(p, q, o):
            return False
    if p == q:
        return _in_region_r(p, outer_r, holes_r) and all(_pt_status_r(p, o) != 1 for o in obs_r)
    dx, dy = q[0] - p[0], q[1] - p[1]
    ts = {Fraction(0), Fraction(1)}
    for ring in [outer_r] + holes_r:
        rn = len(ring)
        for i in range(rn):
            a, b = ring[i], ring[(i + 1) % rn]
            if _proper_cross_r(p, q, a, b):
                return False
            if _cross_r(p, q, a) == 0:
                t = (a[0] - p[0]) / dx if dx != 0 else (a[1] - p[1]) / dy
                if 0 <= t <= 1:
                    ts.add(t)
    tvec = sorted(ts)
    for t0, t1 in zip(tvec, tvec[1:]):
        tm = (t0 + t1) / 2
        mx, my = p[0] + tm * dx, p[1] + tm * dy
        if not _in_region_r((mx, my), outer_r, holes_r):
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


def _seg_bracket_rat(a: tuple[Fraction, Fraction], b: tuple[Fraction, Fraction], scale: int) -> tuple[int, int]:
    k = scale // 2000
    dx = a[0] - b[0]
    dy = a[1] - b[1]
    d2 = (dx * dx + dy * dy) * (k * k)
    num, den = d2.numerator, d2.denominator
    r = math.isqrt(num // den)
    return (r, r if r * r * den == num else r + 1)


def _verify_cover_1chain_r(
    tris: list[tuple[tuple[Fraction, Fraction], tuple[Fraction, Fraction], tuple[Fraction, Fraction]]],
    target_loops: list[list[tuple[Fraction, Fraction]]],
) -> tuple[bool, str]:
    """Audited S5K1 exact 1-chain canonical-line boundary cancellation d(sum T_i) - d(F) == 0."""
    if not target_loops:
        return False, "empty target_loops"
    events: dict[tuple[int, int, Fraction, Fraction], int] = {}

    def add_seg(pa: tuple[Fraction, Fraction], pb: tuple[Fraction, Fraction], weight: int) -> bool:
        dx = pb[0] - pa[0]
        dy = pb[1] - pa[1]
        if dx == 0 and dy == 0:
            return False
        den = math.lcm(dx.denominator, dy.denominator)
        idx = int(dx * den)
        idy = int(dy * den)
        g = math.gcd(abs(idx), abs(idy))
        tx, ty = idx // g, idy // g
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
        events[k0] = events.get(k0, 0) + delta
        events[k1] = events.get(k1, 0) - delta
        return True

    target_area2 = Fraction(0)
    for li, loop in enumerate(target_loops):
        if len(loop) < 3:
            return False, f"target loop {li} len < 3"
        for i in range(len(loop)):
            a, b = loop[i], loop[(i + 1) % len(loop)]
            if not add_seg(a, b, -1):
                return False, f"degenerate edge in target loop {li}"
        target_area2 += _area2_r(loop)
    if target_area2 <= 0:
        return False, f"non-positive target area2 {target_area2}"

    tri_area2 = Fraction(0)
    for ti, (p0, p1, p2) in enumerate(tris):
        a2 = _cross_r(p0, p1, p2)
        if a2 <= 0:
            return False, f"non-CCW leaf {ti}"
        tri_area2 += a2
        add_seg(p0, p1, 1)
        add_seg(p1, p2, 1)
        add_seg(p2, p0, 1)

    if tri_area2 != target_area2:
        return False, f"area mismatch {tri_area2} != {target_area2}"
    for key, val in events.items():
        if val != 0:
            return False, f"1-chain boundary mismatch at {key}: net={val} (overlap or uncovered gap)"
    return True, "ok"


def _exact_fc_area2_rat(
    outer_2x: list[tuple[int, int]],
    holes_2x: list[list[tuple[int, int]]],
    obs_2x: list[list[tuple[int, int]]],
) -> Fraction:
    """Independent exact trapezoidal arrangement sweep for F_c = cl(int(R \\ union(O_e))) area2."""
    outer_r = [(Fraction(x), Fraction(y)) for x, y in outer_2x]
    holes_r = [[(Fraction(x), Fraction(y)) for x, y in h] for h in holes_2x]
    obs_r = [[(Fraction(x), Fraction(y)) for x, y in o] for o in obs_2x]
    segs: list[tuple[tuple[int, int], tuple[int, int]]] = []
    for ring in [outer_2x] + holes_2x + obs_2x:
        n = len(ring)
        for i in range(n):
            a, b = ring[i], ring[(i + 1) % n]
            if a != b:
                segs.append((min(a, b), max(a, b)))
    segs = sorted(set(segs))
    xs_set: set[Fraction] = set()
    for a, b in segs:
        xs_set.add(Fraction(a[0]))
        xs_set.add(Fraction(b[0]))
    for i in range(len(segs)):
        a, b = segs[i]
        for j in range(i + 1, len(segs)):
            c, d = segs[j]
            d1 = _cross(a, b, c)
            d2 = _cross(a, b, d)
            d3 = _cross(c, d, a)
            d4 = _cross(c, d, b)
            if ((d1 > 0 and d2 < 0) or (d1 < 0 and d2 > 0)) and ((d3 > 0 and d4 < 0) or (d3 < 0 and d4 > 0)):
                t = Fraction(d3, d3 - d4)
                xs_set.add(Fraction(a[0]) + t * (b[0] - a[0]))
    xs = sorted(xs_set)

    def y_at(a: tuple[int, int], b: tuple[int, int], x: Fraction) -> Fraction:
        t = (x - a[0]) / (b[0] - a[0])
        return a[1] + t * (b[1] - a[1])

    area2 = Fraction(0)
    for x0, x1 in zip(xs, xs[1:]):
        slab: list[tuple[Fraction, Fraction]] = []
        for a, b in segs:
            if a[0] != b[0] and a[0] <= x0 and x1 <= b[0]:
                slab.append((y_at(a, b, x0), y_at(a, b, x1)))
        slab.sort(key=lambda s: s[0] + s[1])
        dedup: list[tuple[Fraction, Fraction]] = []
        for s in slab:
            if not dedup or dedup[-1] != s:
                dedup.append(s)
        sx = (x0 + x1) / 2
        for (yl0, yr0), (yl1, yr1) in zip(dedup, dedup[1:]):
            sy = (yl0 + yr0 + yl1 + yr1) / 4
            pt = (sx, sy)
            if _pt_status_r(pt, outer_r) == 1 and all(_pt_status_r(pt, h) == -1 for h in holes_r) and all(_pt_status_r(pt, o) == -1 for o in obs_r):
                area2 += (x1 - x0) * ((yl1 - yl0) + (yr1 - yr0))
    return area2


def _verify_continuous_claim(
    cc: Any,
    scale: int,
    clearance_mm: int,
    nodes: list[dict[str, Any]],
    pts: list[list[int] | None],
    potentials: list[int],
    node_hi: list[int | None],
    room_region_map: dict[tuple[str, str], tuple[list[tuple[int, int]], list[list[tuple[int, int]]]]],
) -> tuple[bool, str, Fraction]:
    if not isinstance(cc, dict):
        return False, "continuous claim is not an object", Fraction(0)
    room = cc.get("room")
    storey = cc.get("storey")
    c_scale = cc.get("scale")
    sub_scale = cc.get("sub_scale", 1)
    coord_mode = cc.get("coord_mode", "sub_scale")
    lo_c = cc.get("lo")
    hi_c = cc.get("hi")
    outer_2x = cc.get("outer_2x_mm")
    holes_2x = cc.get("holes_2x_mm")
    leaves = cc.get("leaves")
    vertices = cc.get("vertices")
    leaf_count = cc.get("leaf_count")

    if c_scale != scale:
        return False, f"continuous claim {room} scale mismatch", Fraction(0)
    if not (_is_int(lo_c) and _is_int(hi_c) and 0 <= lo_c <= hi_c):
        return False, f"continuous claim {room} bad [lo, hi] [{lo_c!r}, {hi_c!r}]", Fraction(0)
    if not isinstance(outer_2x, list) or len(outer_2x) < 3 or not all(_is_pt2(p) for p in outer_2x):
        return False, f"continuous claim {room} bad outer_2x_mm", Fraction(0)
    if not isinstance(holes_2x, list) or any(
        not isinstance(h, list) or len(h) < 3 or not all(_is_pt2(p) for p in h) for h in holes_2x
    ):
        return False, f"continuous claim {room} bad holes_2x_mm", Fraction(0)
    if not isinstance(leaves, list) or not leaves or leaf_count != len(leaves):
        return False, f"continuous claim {room} bad leaves/leaf_count", Fraction(0)
    if not isinstance(vertices, list) or not vertices:
        return False, f"continuous claim {room} empty vertices", Fraction(0)

    outer_t = [(p[0], p[1]) for p in outer_2x]
    holes_t = [[(p[0], p[1]) for p in h] for h in holes_2x]
    if _area2(outer_t) <= 0 or any(_area2(h) <= 0 for h in holes_t):
        return False, f"continuous claim {room} outer/hole rings must be strictly CCW", Fraction(0)
    if (room, storey) in room_region_map:
        ro, rh = room_region_map[(room, storey)]
        if ro != outer_t or rh != holes_t:
            return False, f"continuous claim {room} polygon mismatches room_regions", Fraction(0)

    obs_2x = _clearance_obstacles_2x(outer_t, holes_t, clearance_mm)
    obs_r = [[(Fraction(x), Fraction(y)) for x, y in o] for o in obs_2x]

    if coord_mode == "sub_scale":
        if not _is_int(sub_scale) or sub_scale <= 0:
            return False, f"continuous claim {room} bad sub_scale {sub_scale!r}", Fraction(0)
        fc_area2_sub = cc.get("fc_area2", cc.get("room_area2_sub"))
        if not _is_int(fc_area2_sub) or fc_area2_sub <= 0:
            return False, f"continuous claim {room} bad fc_area2 {fc_area2_sub!r}", Fraction(0)
        if clearance_mm == 0 and cc.get("fc_boundary_loops") is None:
            exp_a2 = _area2(outer_t) - sum(_area2(h) for h in holes_t)
            if exp_a2 * (sub_scale * sub_scale) != fc_area2_sub:
                return False, f"continuous claim {room} room_area2_sub does not match polygon area", Fraction(0)
        claim_area2_2x = Fraction(fc_area2_sub, sub_scale * sub_scale)
    elif coord_mode == "rational":
        sub_scale = 1
        try:
            claim_area2_2x = _to_frac(cc.get("fc_area2_2x_rat"))
        except Exception as e:
            return False, f"continuous claim {room} bad fc_area2_2x_rat: {e}", Fraction(0)
        if claim_area2_2x <= 0:
            return False, f"continuous claim {room} non-positive fc_area2_2x_rat", Fraction(0)
    else:
        return False, f"continuous claim {room} unknown coord_mode {coord_mode!r}", Fraction(0)

    # Check fc_boundary_loops consistency with R (-) K when present (or clearance > 0)
    raw_fc_loops = cc.get("fc_boundary_loops")
    if clearance_mm > 0 and raw_fc_loops is None:
        return False, f"continuous claim {room} clearance_mm>0 requires fc_boundary_loops", Fraction(0)
    target_loops_r: list[list[tuple[Fraction, Fraction]]]
    if raw_fc_loops is not None:
        if not isinstance(raw_fc_loops, list) or not raw_fc_loops:
            return False, f"continuous claim {room} bad fc_boundary_loops", Fraction(0)
        target_loops_r = []
        # All boundary segments of d(R) U d(O_e) in 2x-mm Rationals
        allowed_segs: list[tuple[tuple[Fraction, Fraction], tuple[Fraction, Fraction]]] = []
        if clearance_mm > 0:
            for ring in [outer_t] + holes_t + obs_2x:
                for i in range(len(ring)):
                    a, b = ring[i], ring[(i + 1) % len(ring)]
                    allowed_segs.append(((Fraction(a[0]), Fraction(a[1])), (Fraction(b[0]), Fraction(b[1]))))
        outer_r = [(Fraction(x), Fraction(y)) for x, y in outer_t]
        holes_r = [[(Fraction(x), Fraction(y)) for x, y in h] for h in holes_t]
        for lp in raw_fc_loops:
            if not isinstance(lp, list) or len(lp) < 3:
                return False, f"continuous claim {room} bad fc_boundary_loops ring", Fraction(0)
            try:
                if coord_mode == "sub_scale":
                    rpts = [(Fraction(p[0], sub_scale), Fraction(p[1], sub_scale)) for p in lp]
                else:
                    rpts = [_to_rpt(p) for p in lp]
            except Exception as e:
                return False, f"continuous claim {room} bad fc_boundary_loops point: {e}", Fraction(0)
            for i in range(len(rpts)):
                a, b = rpts[i], rpts[(i + 1) % len(rpts)]
                if a == b:
                    return False, f"continuous claim {room} zero-length fc_boundary_loop edge", Fraction(0)
                if clearance_mm > 0:
                    if not _in_region_r(a, outer_r, holes_r) or any(_pt_status_r(a, o) == 1 for o in obs_r):
                        return False, f"continuous claim {room} fc_boundary_loop vertex outside F_c", Fraction(0)
                    mid = ((a[0] + b[0]) / 2, (a[1] + b[1]) / 2)
                    if not _in_region_r(mid, outer_r, holes_r) or any(_pt_status_r(mid, o) == 1 for o in obs_r):
                        return False, f"continuous claim {room} fc_boundary_loop edge outside F_c", Fraction(0)
                    if not any(_on_seg_r(sa, sb, a) and _on_seg_r(sa, sb, b) for sa, sb in allowed_segs):
                        return False, f"continuous claim {room} fc_boundary_loop edge not on d(R) U d(O_e)", Fraction(0)
            target_loops_r.append(rpts)
        if sum((_area2_r(lp) for lp in target_loops_r), Fraction(0)) != claim_area2_2x:
            return False, f"continuous claim {room} fc_boundary_loops area != fc_area2", Fraction(0)
    else:
        target_loops_r = [[(Fraction(x), Fraction(y)) for x, y in outer_t]] + [
            [(Fraction(x), Fraction(y)) for x, y in reversed(h)] for h in holes_t
        ]

    # Collect room graph nodes
    room_nodes_i: list[tuple[int, tuple[int, int]]] = []
    room_nodes_r: list[tuple[int, tuple[Fraction, Fraction]]] = []
    for idx, nd in enumerate(nodes):
        if nd.get("room") == room and nd.get("storey") == storey and node_hi[idx] is not None and pts[idx] is not None:
            if coord_mode == "sub_scale":
                room_nodes_i.append((idx, (pts[idx][0] * sub_scale, pts[idx][1] * sub_scale)))
            room_nodes_r.append((idx, (Fraction(pts[idx][0]), Fraction(pts[idx][1]))))
    if not room_nodes_r:
        return False, f"continuous claim {room} has no reachable room graph nodes", Fraction(0)
    node_map_i = dict(room_nodes_i)
    node_map_r = dict(room_nodes_r)

    if coord_mode == "sub_scale":
        outer_sub = [(p[0] * sub_scale, p[1] * sub_scale) for p in outer_t]
        holes_sub = [[(p[0] * sub_scale, p[1] * sub_scale) for p in h] for h in holes_t]
        obs_sub = [[(p[0] * sub_scale, p[1] * sub_scale) for p in o] for o in obs_2x]
        v_pts_i: list[tuple[int, int]] = []
        v_pts_r: list[tuple[Fraction, Fraction]] = []
        v_his: list[int] = []
        max_v_lo = -1
        for vi, v in enumerate(vertices):
            if not isinstance(v, dict):
                return False, f"continuous claim {room} vertex {vi} not object", Fraction(0)
            pt = v.get("pt_sub")
            vlo, vhi = v.get("lo"), v.get("hi")
            wn, wwh = v.get("witness_node"), v.get("witness_wh")
            if not _is_pt2(pt) or not (_is_int(vlo) and _is_int(vhi) and 0 <= vlo <= vhi):
                return False, f"continuous claim {room} vertex {vi} bad pt/lo/hi", Fraction(0)
            if not _is_int(wn) or wn not in node_map_i or not _is_int(wwh) or wwh < 0:
                return False, f"continuous claim {room} vertex {vi} bad witness_node/wh", Fraction(0)
            pt_t = (pt[0], pt[1])
            if not _in_region(pt_t, outer_sub, holes_sub) or any(_seg_hits_open_convex(pt_t, pt_t, o) for o in obs_sub):
                return False, f"continuous claim {room} vertex {vi} outside F_c", Fraction(0)
            wn_pt = node_map_i[wn]
            if not _fc_visible(outer_sub, holes_sub, obs_sub, pt_t, wn_pt):
                return False, f"continuous claim {room} vertex {vi} witness segment blocked in F_c", Fraction(0)
            _, sh = _seg_bracket_sub(pt_t, wn_pt, scale, sub_scale)
            if wwh < sh or vhi < node_hi[wn] + wwh:
                return False, f"continuous claim {room} vertex {vi} forged witness upper bound", Fraction(0)
            for uid, u_pt in room_nodes_i:
                sl, _ = _seg_bracket_sub(pt_t, u_pt, scale, sub_scale)
                if vlo > potentials[uid] + sl and _fc_visible(outer_sub, holes_sub, obs_sub, pt_t, u_pt):
                    return False, f"continuous claim {room} vertex {vi} lo {vlo} exceeds visible node {uid} bound", Fraction(0)
            v_pts_i.append(pt_t)
            v_pts_r.append((Fraction(pt_t[0], sub_scale), Fraction(pt_t[1], sub_scale)))
            v_his.append(vhi)
            if vlo > max_v_lo:
                max_v_lo = vlo
        if lo_c > max_v_lo:
            return False, f"continuous claim {room} lo {lo_c} exceeds max vertex lo {max_v_lo}", Fraction(0)

        outer3 = [(p[0] * 3, p[1] * 3) for p in outer_sub]
        holes3 = [[(p[0] * 3, p[1] * 3) for p in h] for h in holes_sub]
        obs3 = [[(p[0] * 3, p[1] * 3) for p in o] for o in obs_sub]
        outer2 = [(p[0] * 2, p[1] * 2) for p in outer_sub]
        holes2 = [[(p[0] * 2, p[1] * 2) for p in h] for h in holes_sub]
        obs2 = [[(p[0] * 2, p[1] * 2) for p in o] for o in obs_sub]
        all_rings = [outer_sub] + holes_sub

        nv = len(v_pts_i)
        leaf_cones = cc.get("leaf_cones")
        if leaf_cones is not None and (not isinstance(leaf_cones, list) or len(leaf_cones) != len(leaves)):
            return False, f"continuous claim {room} leaf_cones length mismatch", Fraction(0)
        cone_ring_pts = [p for ring in [outer_sub] + holes_sub + obs_sub for p in ring]
        tris_r: list[tuple[tuple[Fraction, Fraction], tuple[Fraction, Fraction], tuple[Fraction, Fraction]]] = []
        for li, lf in enumerate(leaves):
            if not isinstance(lf, list) or len(lf) != 3 or not all(_is_int(x) and 0 <= x < nv for x in lf):
                return False, f"continuous claim {room} leaf {li} invalid indices", Fraction(0)
            if len(set(lf)) != 3:
                return False, f"continuous claim {room} leaf {li} duplicate vertices", Fraction(0)
            p0, p1, p2 = v_pts_i[lf[0]], v_pts_i[lf[1]], v_pts_i[lf[2]]
            a2 = _cross(p0, p1, p2)
            if a2 <= 0:
                return False, f"continuous claim {room} leaf {li} non-CCW (area2={a2})", Fraction(0)
            c3 = (p0[0] + p1[0] + p2[0], p0[1] + p1[1] + p2[1])
            if not _in_region(c3, outer3, holes3) or any(_pt_status(c3, o3) == 1 for o3 in obs3):
                return False, f"continuous claim {room} leaf {li} centroid outside F_c", Fraction(0)
            tri_pts = (p0, p1, p2)
            for ei in range(3):
                ea, eb = tri_pts[ei], tri_pts[(ei + 1) % 3]
                m2 = (ea[0] + eb[0], ea[1] + eb[1])
                if not _in_region(m2, outer2, holes2) or any(_pt_status(m2, o2) == 1 for o2 in obs2):
                    return False, f"continuous claim {room} leaf {li} edge midpoint outside F_c", Fraction(0)
                for ob in obs_sub:
                    if _seg_hits_open_convex(ea, eb, ob):
                        return False, f"continuous claim {room} leaf {li} edge hits clearance obstacle", Fraction(0)
            for ring in all_rings:
                rn = len(ring)
                for ri in range(rn):
                    ra, rb = ring[ri], ring[(ri + 1) % rn]
                    for ei in range(3):
                        if _proper_cross(tri_pts[ei], tri_pts[(ei + 1) % 3], ra, rb):
                            return False, f"continuous claim {room} leaf {li} edge crosses boundary", Fraction(0)
                    if _cross(p0, p1, ra) > 0 and _cross(p1, p2, ra) > 0 and _cross(p2, p0, ra) > 0:
                        return False, f"continuous claim {room} leaf {li} contains boundary vertex strictly inside", Fraction(0)

            u_tri = min(
                v_his[lf[i]] + max(_seg_bracket_sub(tri_pts[i], tri_pts[j], scale, sub_scale)[1] for j in range(3) if j != i)
                for i in range(3)
            )
            cone = leaf_cones[li] if leaf_cones is not None else None
            if cone is not None:
                # L0.9 cone bound: w sees all of T (conv(w, T) in F_c), so sup_T hi(w) + |x - w| is at a vertex
                if not _is_int(cone) or cone not in node_map_i:
                    return False, f"continuous claim {room} leaf {li} bad cone node", Fraction(0)
                wp = node_map_i[cone]
                if not all(q == wp or _fc_visible(outer_sub, holes_sub, obs_sub, q, wp) for q in tri_pts):
                    return False, f"continuous claim {room} leaf {li} cone node does not see the leaf", Fraction(0)
                xs = [wp[0]] + [q[0] for q in tri_pts]
                ys = [wp[1]] + [q[1] for q in tri_pts]
                x0, x1, y0, y1 = min(xs), max(xs), min(ys), max(ys)
                for v in cone_ring_pts:
                    if not (x0 < v[0] < x1 and y0 < v[1] < y1):
                        continue
                    for ei in range(3):
                        a_, b_ = tri_pts[ei], tri_pts[(ei + 1) % 3]
                        d1, d2, d3 = _cross(wp, a_, v), _cross(a_, b_, v), _cross(b_, wp, v)
                        if (d1 > 0 and d2 > 0 and d3 > 0) or (d1 < 0 and d2 < 0 and d3 < 0):
                            return False, f"continuous claim {room} leaf {li} cone fan contains a boundary vertex", Fraction(0)
                u_cone = node_hi[cone] + max(_seg_bracket_sub(q, wp, scale, sub_scale)[1] for q in tri_pts)
                u_tri = min(u_tri, u_cone)
            if u_tri > hi_c:
                return False, f"continuous claim {room} leaf {li} U(T)={u_tri} > hi={hi_c}", Fraction(0)
            tris_r.append((v_pts_r[lf[0]], v_pts_r[lf[1]], v_pts_r[lf[2]]))
    else:
        # Rational mode
        outer_r = [(Fraction(x), Fraction(y)) for x, y in outer_t]
        holes_r = [[(Fraction(x), Fraction(y)) for x, y in h] for h in holes_t]
        v_pts_r = []
        v_his = []
        max_v_lo = -1
        for vi, v in enumerate(vertices):
            if not isinstance(v, dict):
                return False, f"continuous claim {room} vertex {vi} not object", Fraction(0)
            pt_r = _to_rpt(v.get("pt_rat"))
            vlo, vhi = v.get("lo"), v.get("hi")
            wn, wwh = v.get("witness_node"), v.get("witness_wh")
            if not (_is_int(vlo) and _is_int(vhi) and 0 <= vlo <= vhi):
                return False, f"continuous claim {room} vertex {vi} bad lo/hi", Fraction(0)
            if not _is_int(wn) or wn not in node_map_r or not _is_int(wwh) or wwh < 0:
                return False, f"continuous claim {room} vertex {vi} bad witness_node/wh", Fraction(0)
            if not _in_region_r(pt_r, outer_r, holes_r) or any(_pt_status_r(pt_r, o) == 1 for o in obs_r):
                return False, f"continuous claim {room} vertex {vi} outside F_c", Fraction(0)
            wn_pt = node_map_r[wn]
            if not _fc_visible_r(outer_t, holes_t, obs_2x, pt_r, wn_pt):
                return False, f"continuous claim {room} vertex {vi} witness blocked in F_c", Fraction(0)
            _, sh = _seg_bracket_rat(pt_r, wn_pt, scale)
            if wwh < sh or vhi < node_hi[wn] + wwh:
                return False, f"continuous claim {room} vertex {vi} forged witness upper bound", Fraction(0)
            for uid, u_pt in room_nodes_r:
                sl, _ = _seg_bracket_rat(pt_r, u_pt, scale)
                if vlo > potentials[uid] + sl and _fc_visible_r(outer_t, holes_t, obs_2x, pt_r, u_pt):
                    return False, f"continuous claim {room} vertex {vi} lo {vlo} exceeds visible node {uid} bound", Fraction(0)
            v_pts_r.append(pt_r)
            v_his.append(vhi)
            if vlo > max_v_lo:
                max_v_lo = vlo
        if lo_c > max_v_lo:
            return False, f"continuous claim {room} lo {lo_c} exceeds max vertex lo {max_v_lo}", Fraction(0)
        nv = len(v_pts_r)
        tris_r = []
        for li, lf in enumerate(leaves):
            if not isinstance(lf, list) or len(lf) != 3 or not all(_is_int(x) and 0 <= x < nv for x in lf):
                return False, f"continuous claim {room} leaf {li} invalid indices", Fraction(0)
            p0, p1, p2 = v_pts_r[lf[0]], v_pts_r[lf[1]], v_pts_r[lf[2]]
            if _cross_r(p0, p1, p2) <= 0:
                return False, f"continuous claim {room} leaf {li} non-CCW", Fraction(0)
            c3 = ((p0[0] + p1[0] + p2[0]) / 3, (p0[1] + p1[1] + p2[1]) / 3)
            if not _in_region_r(c3, outer_r, holes_r) or any(_pt_status_r(c3, o) == 1 for o in obs_r):
                return False, f"continuous claim {room} leaf {li} centroid outside F_c", Fraction(0)
            tpts = (p0, p1, p2)
            for ei in range(3):
                ea, eb = tpts[ei], tpts[(ei + 1) % 3]
                if any(_seg_hits_open_convex_r(ea, eb, ob) for ob in obs_r):
                    return False, f"continuous claim {room} leaf {li} edge hits clearance obstacle", Fraction(0)
            u_tri = min(
                v_his[lf[i]] + max(_seg_bracket_rat(tpts[i], tpts[j], scale)[1] for j in range(3) if j != i)
                for i in range(3)
            )
            if u_tri > hi_c:
                return False, f"continuous claim {room} leaf {li} U(T)={u_tri} > hi={hi_c}", Fraction(0)
            tris_r.append((p0, p1, p2))

    ok_chain, msg_chain = _verify_cover_1chain_r(tris_r, target_loops_r)
    if not ok_chain:
        return False, f"continuous claim {room}: {msg_chain}", Fraction(0)

    return True, f"{room} [{lo_c}, {hi_c}] ({len(leaves)} leaves)", claim_area2_2x


def _pt_seg_d2(p: tuple[Fraction, Fraction], a: tuple[Fraction, Fraction], b: tuple[Fraction, Fraction]) -> Fraction:
    dx, dy = b[0] - a[0], b[1] - a[1]
    l2 = dx * dx + dy * dy
    t = Fraction(0) if l2 == 0 else min(Fraction(1), max(Fraction(0), ((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / l2))
    ex, ey = p[0] - a[0] - t * dx, p[1] - a[1] - t * dy
    return ex * ex + ey * ey


def _seg_seg_d2(a: tuple, b: tuple) -> Fraction:
    o = lambda p, q, r: (q[0] - p[0]) * (r[1] - p[1]) - (q[1] - p[1]) * (r[0] - p[0])
    d1, d2 = o(a[0], a[1], b[0]), o(a[0], a[1], b[1])
    d3, d4 = o(b[0], b[1], a[0]), o(b[0], b[1], a[1])
    if d1 * d2 < 0 and d3 * d4 < 0:
        return Fraction(0)
    return min(_pt_seg_d2(a[0], b[0], b[1]), _pt_seg_d2(a[1], b[0], b[1]), _pt_seg_d2(b[0], a[0], a[1]), _pt_seg_d2(b[1], a[0], a[1]))


def _le_plus_dist(x: int, y: int, d2_mm: Fraction, per_mm: int) -> bool:
    """x <= y + sqrt(d2_mm) * per_mm, exactly"""
    diff = x - y
    return diff <= 0 or Fraction(diff * diff) <= d2_mm * per_mm * per_mm


def _verify_sound_lb(cert: dict[str, Any]) -> tuple[bool, str]:
    """L0.9 (audit CE1): re-check the straight-line relaxation that lower-bounds TRUE travel.

    Elements are the k equal pieces of every portal plus stair entries. Potentials must satisfy
    lb(e) <= |e - f| + lb(f) for every pair sharing a room (except pieces whose portals join the same
    room pair), lb(a) <= stair_wl + lb(b) across stairs, lb = 0 on exit pieces, and an element marked
    unreachable (null) may not touch a reachable one. Each claim lo(x) <= min_e |x - e| + lb(e)."""
    sl = cert.get("sound_lb")
    if sl is None:
        return True, "no sound_lb"
    scale = cert["scale"]
    per_mm = scale // 1000
    regions = {r["room"]: r for r in cert.get("room_regions", [])}
    portals = sl.get("portals")
    pieces = sl.get("pieces")
    entries = sl.get("stair_entries", [])
    if not isinstance(portals, list) or not isinstance(pieces, list):
        return False, "sound_lb missing portals/pieces"
    by_portal: dict[int, set[int]] = {}
    ks: dict[int, int] = {}
    elems: list[tuple[tuple, Any, Any, tuple | None]] = []  # (segment mm, lb, rooms, pair)
    for pc in pieces:
        pi, i, k, lb = pc.get("portal"), pc.get("i"), pc.get("k"), pc.get("lb")
        if not (_is_int(pi) and 0 <= pi < len(portals) and _is_int(k) and k >= 1 and _is_int(i) and 0 <= i < k):
            return False, f"sound_lb bad piece {pc!r}"
        if ks.setdefault(pi, k) != k:
            return False, f"sound_lb portal {pi} has mixed k"
        by_portal.setdefault(pi, set()).add(i)
        if lb is not None and (not _is_int(lb) or lb < 0):
            return False, f"sound_lb bad lb {lb!r}"
        po = portals[pi]
        a = (Fraction(po["a_2x_mm"][0], 2), Fraction(po["a_2x_mm"][1], 2))
        b = (Fraction(po["b_2x_mm"][0], 2), Fraction(po["b_2x_mm"][1], 2))
        at = lambda j: (a[0] + (b[0] - a[0]) * j / k, a[1] + (b[1] - a[1]) * j / k)
        rooms = [po["room_a"]] + ([po["room_b"]] if po.get("room_b") is not None else [])
        pair = tuple(sorted(rooms, key=str)) if po.get("room_b") is not None else (po["room_a"], None)
        if po.get("room_b") is None and lb != 0:
            return False, f"sound_lb exit piece of portal {po.get('id')} must have lb 0"
        elems.append(((at(i), at(i + 1)), lb, rooms, pair))
    for pi in range(len(portals)):
        if by_portal.get(pi) != set(range(ks.get(pi, 0))) or pi not in ks:
            return False, f"sound_lb portal {pi} is not fully covered by its pieces"
    stair_ends: dict[str, list[int]] = {}
    for en in entries:
        p = (Fraction(en["pt_mm"][0]), Fraction(en["pt_mm"][1]))
        lb = en.get("lb")
        if lb is not None and (not _is_int(lb) or lb < 0):
            return False, f"sound_lb bad entry lb {lb!r}"
        stair_ends.setdefault(str(en["stair"]), []).append(len(elems))
        elems.append(((p, p), lb, [en["room"]], None))
        L = en.get("length_m")
        if not isinstance(L, (int, float)) or not (L > 0):
            return False, f"sound_lb bad stair length {L!r}"
    room_elems: dict[Any, list[int]] = {}
    for e, (_, _, rooms, _) in enumerate(elems):
        for r in rooms:
            room_elems.setdefault(r, []).append(e)
    INF = None
    for r, es in room_elems.items():
        for x in range(len(es)):
            for y in range(len(es)):
                e, f = es[x], es[y]
                if e == f or (elems[e][3] is not None and elems[e][3] == elems[f][3]):
                    continue
                le, lf = elems[e][1], elems[f][1]
                if le is INF:
                    if lf is not INF:
                        return False, "sound_lb marks an element unreachable next to a reachable one"
                    continue
                if lf is INF:
                    continue
                if not _le_plus_dist(le, lf, _seg_seg_d2(elems[e][0], elems[f][0]), per_mm):
                    return False, f"sound_lb potential infeasible in room {r}: {le} > |e-f| + {lf}"
    for sid, ends in stair_ends.items():
        if len(ends) != 2:
            return False, f"sound_lb stair {sid} needs two entries"
        L = next(en["length_m"] for en in entries if str(en["stair"]) == sid)
        wl = math.floor(Fraction(L) * scale)
        a, b = elems[ends[0]][1], elems[ends[1]][1]
        if (a is INF) != (b is INF):
            return False, f"sound_lb stair {sid} joins reachable and unreachable entries"
        if a is not INF and (a > wl + b or b > wl + a):
            return False, f"sound_lb stair {sid} potential infeasible"
    clearance_mm = cert.get("clearance_mm", 0)
    for c in sl.get("claims", []):
        r, pt, lo = c.get("room"), c.get("pt_2x_mm"), c.get("lo")
        if r not in regions or not _is_pt2(pt) or not _is_int(lo) or lo < 0:
            return False, f"sound_lb bad claim {c!r}"
        reg = regions[r]
        outer = [tuple(p) for p in reg["outer_2x_mm"]]
        holes = [[tuple(p) for p in h] for h in reg["holes_2x_mm"]]
        if not _in_region(tuple(pt), outer, holes):
            return False, f"sound_lb claim point {pt} outside room {r}"
        for ob in _clearance_obstacles_2x(outer, holes, clearance_mm):
            if all(_cross(ob[i], ob[(i + 1) % len(ob)], tuple(pt)) > 0 for i in range(len(ob))):
                return False, f"sound_lb claim point {pt} not in F_c of {r}"
        x = (Fraction(pt[0], 2), Fraction(pt[1], 2))
        terms = [e for e in room_elems.get(r, []) if elems[e][1] is not INF]
        if not terms:
            return False, f"sound_lb claim for {r} has no reachable element"
        if not all(_le_plus_dist(lo, elems[e][1], _pt_seg_d2(x, elems[e][0][0], elems[e][0][1]), per_mm) for e in terms):
            return False, f"sound_lb claim {r} lo={lo} exceeds min_e |x-e| + lb(e)"
    return True, f"sound_lb {len(sl.get('claims', []))} claims over {len(elems)} elements"


def verify_certificate(cert: Any) -> tuple[bool, str]:
    """Verify a single `strata.travel_certificate/1` object without trusting the Rust kernel."""
    if not isinstance(cert, dict):
        return False, "certificate must be a JSON object"
    if cert.get("schema") != "strata.travel_certificate/1":
        return False, f"unexpected schema: {cert.get('schema')!r}"

    scale = cert.get("scale")
    if not _is_int(scale) or scale <= 0 or scale % 2000 != 0:
        return False, f"bad scale: {scale!r}"

    clearance_mm = cert.get("clearance_mm", 0)
    if not _is_int(clearance_mm) or clearance_mm < 0:
        return False, f"bad clearance_mm: {clearance_mm!r}"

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

    # Build room_region_map from room_regions (L0.8) or continuous_claims (L0.7 fallback)
    room_region_map: dict[tuple[str, str], tuple[list[tuple[int, int]], list[list[tuple[int, int]]]]] = {}
    if isinstance(cert.get("room_regions"), list):
        for rr in cert["room_regions"]:
            if not isinstance(rr, dict):
                return False, "bad room_regions entry"
            rn, st = rr.get("room"), rr.get("storey")
            o2, h2 = rr.get("outer_2x_mm"), rr.get("holes_2x_mm")
            if not isinstance(rn, str) or not isinstance(st, str) or not isinstance(o2, list) or not isinstance(h2, list):
                return False, f"malformed room_regions entry {rn!r}"
            if len(o2) < 3 or not all(_is_pt2(p) for p in o2) or any(len(h) < 3 or not all(_is_pt2(p) for p in h) for h in h2):
                return False, f"invalid polygon in room_regions {rn!r}"
            ot = [(p[0], p[1]) for p in o2]
            ht = [[(p[0], p[1]) for p in h] for h in h2]
            if _area2(ot) <= 0 or any(_area2(h) <= 0 for h in ht):
                return False, f"non-CCW ring in room_regions {rn!r}"
            room_region_map[(rn, st)] = (ot, ht)
    elif isinstance(cert.get("continuous_claims"), list):
        for cc in cert["continuous_claims"]:
            if isinstance(cc, dict) and isinstance(cc.get("room"), str) and isinstance(cc.get("storey"), str):
                o2, h2 = cc.get("outer_2x_mm"), cc.get("holes_2x_mm")
                if isinstance(o2, list) and isinstance(h2, list) and all(_is_pt2(p) for p in o2):
                    room_region_map[(cc["room"], cc["storey"])] = (
                        [(p[0], p[1]) for p in o2],
                        [[(p[0], p[1]) for p in h] for h in h2],
                    )
    obs_cache: dict[tuple[str, str], list[list[tuple[int, int]]]] = {}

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
            nu, nv = nodes[u], nodes[v]
            if nu.get("room") != nv.get("room") or nu.get("storey") != nv.get("storey"):
                return False, f"edge {ei} vis connects different rooms ({nu.get('room')}, {nv.get('room')})"
            rkey = (nu.get("room"), nu.get("storey"))
            if rkey in room_region_map:
                outer_2x, holes_2x = room_region_map[rkey]
                if rkey not in obs_cache:
                    obs_cache[rkey] = _clearance_obstacles_2x(outer_2x, holes_2x, clearance_mm)
                if not _fc_visible(outer_2x, holes_2x, obs_cache[rkey], tuple(pts[u]), tuple(pts[v])):
                    return False, f"edge {ei} discrete vis ({pts[u]} -> {pts[v]}) violates F_c in room {rkey[0]}"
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

    # Verify whole-graph node_hi / node_next + continuous_claims
    cclaims = cert.get("continuous_claims")
    cscope = cert.get("continuous_scope")
    if cclaims is not None or cscope is not None:
        node_hi = cert.get("node_hi")
        node_next = cert.get("node_next")
        if not isinstance(node_hi, list) or len(node_hi) != n or not isinstance(node_next, list) or len(node_next) != n:
            return False, "missing or malformed node_hi / node_next"
        for x in exit_set:
            if node_hi[x] != 0 or node_next[x] is not None:
                return False, f"exit {x} bad node_hi/node_next"
        state = [0] * n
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

        if cscope not in ("whole_room_exact_fc", "whole_room_exact_dyadic"):
            return False, f"unexpected continuous_scope: {cscope!r}"
        if cscope == "whole_room_exact_dyadic" and clearance_mm != 0:
            return False, "whole_room_exact_dyadic only valid at clearance_mm == 0"
        if not isinstance(cclaims, list):
            return False, "continuous_claims must be a list"

        area_by_room: dict[tuple[str, str], Fraction] = {}
        claimed_rooms: set[tuple[str, str]] = set()
        for cc in cclaims:
            ok_c, msg_c, a2 = _verify_continuous_claim(cc, scale, clearance_mm, nodes, pts, potentials, node_hi, room_region_map)
            if not ok_c:
                return False, msg_c
            rkey = (cc["room"], cc["storey"])
            claimed_rooms.add(rkey)
            area_by_room[rkey] = area_by_room.get(rkey, Fraction(0)) + a2

        # Add pinched unreachable components if present, validating their exact geometry & unreachability
        pinched = cert.get("pinched_unreachable_components", [])
        if not isinstance(pinched, list):
            return False, "pinched_unreachable_components must be a list"
        if pinched and clearance_mm == 0:
            return False, "pinched_unreachable_components cannot be non-empty at clearance_mm == 0"
        for pi_idx, pc in enumerate(pinched):
            if not isinstance(pc, dict):
                return False, f"pinched_unreachable_components[{pi_idx}] is not an object"
            rkey = (pc.get("room"), pc.get("storey"))
            if rkey not in room_region_map:
                return False, f"pinched_unreachable_components[{pi_idx}] unknown room {rkey}"
            try:
                pa2 = _to_frac(pc.get("fc_area2_2x_rat"))
            except Exception as e:
                return False, f"pinched_unreachable_components[{pi_idx}] bad fc_area2_2x_rat: {e}"
            if pa2 <= 0:
                return False, f"pinched_unreachable_components[{pi_idx}] non-positive area"
            raw_ploops = pc.get("fc_boundary_loops_2x_rat")
            if not isinstance(raw_ploops, list) or not raw_ploops:
                return False, f"pinched_unreachable_components[{pi_idx}] missing fc_boundary_loops_2x_rat"
            outer_2x, holes_2x = room_region_map[rkey]
            if rkey not in obs_cache:
                obs_cache[rkey] = _clearance_obstacles_2x(outer_2x, holes_2x, clearance_mm)
            obs_2x = obs_cache[rkey]
            outer_r = [(Fraction(x), Fraction(y)) for x, y in outer_2x]
            holes_r = [[(Fraction(x), Fraction(y)) for x, y in h] for h in holes_2x]
            obs_r = [[(Fraction(x), Fraction(y)) for x, y in o] for o in obs_2x]
            allowed_segs: list[tuple[tuple[Fraction, Fraction], tuple[Fraction, Fraction]]] = []
            for ring in [outer_2x] + holes_2x + obs_2x:
                for i in range(len(ring)):
                    a, b = ring[i], ring[(i + 1) % len(ring)]
                    allowed_segs.append(((Fraction(a[0]), Fraction(a[1])), (Fraction(b[0]), Fraction(b[1]))))
            ploops_r: list[list[tuple[Fraction, Fraction]]] = []
            for lp in raw_ploops:
                if not isinstance(lp, list) or len(lp) < 3:
                    return False, f"pinched_unreachable_components[{pi_idx}] bad loop"
                try:
                    rpts = [_to_rpt(p) for p in lp]
                except Exception as e:
                    return False, f"pinched_unreachable_components[{pi_idx}] bad point: {e}"
                for i in range(len(rpts)):
                    a, b = rpts[i], rpts[(i + 1) % len(rpts)]
                    if a == b:
                        return False, f"pinched_unreachable_components[{pi_idx}] zero-length edge"
                    mid = ((a[0] + b[0]) / 2, (a[1] + b[1]) / 2)
                    if not _in_region_r(mid, outer_r, holes_r) or any(_pt_status_r(mid, o) == 1 for o in obs_r):
                        return False, f"pinched_unreachable_components[{pi_idx}] edge outside F_c"
                    if not any(_on_seg_r(sa, sb, a) and _on_seg_r(sa, sb, b) for sa, sb in allowed_segs):
                        return False, f"pinched_unreachable_components[{pi_idx}] edge not on d(R) U d(O_e)"
                ploops_r.append(rpts)
            if sum((_area2_r(lp) for lp in ploops_r), Fraction(0)) != pa2:
                return False, f"pinched_unreachable_components[{pi_idx}] loop area != fc_area2_2x_rat"
            # Verify no reachable graph node of this room lies inside the claimed unreachable component
            p_outers = [lp for lp in ploops_r if _area2_r(lp) > 0]
            p_holes = [list(reversed(lp)) for lp in ploops_r if _area2_r(lp) < 0]
            for uid, nd in enumerate(nodes):
                if nd.get("room") == rkey[0] and nd.get("storey") == rkey[1] and node_hi[uid] is not None and pts[uid] is not None:
                    npt = (Fraction(pts[uid][0]), Fraction(pts[uid][1]))
                    if any(_pt_status_r(npt, po) >= 0 for po in p_outers) and all(_pt_status_r(npt, ph) != 1 for ph in p_holes):
                        return False, f"pinched_unreachable_components[{pi_idx}] contains reachable node {uid}"
            area_by_room[rkey] = area_by_room.get(rkey, Fraction(0)) + pa2

        raw_empty = cert.get("empty_fc_rooms", [])
        if not isinstance(raw_empty, list) or not all(isinstance(x, str) for x in raw_empty):
            return False, "empty_fc_rooms must be a list of room names"
        if raw_empty and clearance_mm == 0:
            return False, "empty_fc_rooms cannot be non-empty at clearance_mm == 0"
        empty_rooms = set(raw_empty)
        for er in empty_rooms:
            matched = [rk for rk in room_region_map if rk[0] == er]
            if not matched:
                return False, f"empty_fc_rooms entry {er!r} missing from room_regions"
            for rkey in matched:
                outer_2x, holes_2x = room_region_map[rkey]
                if rkey not in obs_cache:
                    obs_cache[rkey] = _clearance_obstacles_2x(outer_2x, holes_2x, clearance_mm)
                if _exact_fc_area2_rat(outer_2x, holes_2x, obs_cache[rkey]) != 0:
                    return False, f"empty_fc_rooms entry {er!r} actually has positive F_c area"

        for cl in claims:
            rkey = (cl.get("room"), cl.get("storey"))
            if cl.get("room") not in empty_rooms and rkey not in claimed_rooms:
                return False, f"reachable claimed room {rkey[0]} missing from continuous_claims"

        # When c > 0, check exact F_c area conservation against independent arrangement sweep
        if clearance_mm > 0:
            for rkey, got_a2 in area_by_room.items():
                if rkey not in room_region_map:
                    return False, f"missing room_region for {rkey}"
                outer_2x, holes_2x = room_region_map[rkey]
                if rkey not in obs_cache:
                    obs_cache[rkey] = _clearance_obstacles_2x(outer_2x, holes_2x, clearance_mm)
                exp_fc_a2 = _exact_fc_area2_rat(outer_2x, holes_2x, obs_cache[rkey])
                if got_a2 != exp_fc_a2:
                    return False, f"F_c area mismatch in {rkey[0]}: covered={got_a2} != exact_F_c={exp_fc_a2}"

    ok_lb, msg_lb = _verify_sound_lb(cert)
    if not ok_lb:
        return False, msg_lb
    cc_note = f", {len(cclaims)} continuous" if isinstance(cclaims, list) and cclaims else ""
    return True, f"verified {len(claims)} claims{cc_note} across {n} nodes and {len(edges)} edges; {msg_lb}"


# ---------------------------------------------------------------------------
# Full zero-trust --input model.json cross-checks
# ---------------------------------------------------------------------------
def _norm_ccw_ring_2x(verts_map: dict[str, list[int]], loop_ids: list[str]) -> list[tuple[int, int]]:
    pts = [(2 * int(verts_map[k][0]), 2 * int(verts_map[k][1])) for k in loop_ids]
    if _area2(pts) < 0:
        pts.reverse()
    k = min(range(len(pts)), key=lambda i: (pts[i][0], pts[i][1]))
    return pts[k:] + pts[:k]


def _canonical_ring_set(pts: list[tuple[int, int]]) -> list[tuple[int, int]]:
    r = list(pts)
    if _area2(r) < 0:
        r.reverse()
    k = min(range(len(r)), key=lambda i: (r[i][0], r[i][1]))
    return r[k:] + r[:k]


def _decimal_rational(x: float) -> Fraction:
    s = f"{x}"
    return Fraction(s)


def _extract_input_portals_2x(raw: dict[str, Any]) -> tuple[dict[str, list[dict[str, Any]]], list[dict[str, Any]]]:
    """Extract all door and virtual-boundary segments (in 2x-mm) per storey directly from building/1."""
    verts = raw["vertices"]
    by_storey: dict[str, list[dict[str, Any]]] = {}
    all_portals: list[dict[str, Any]] = []
    for st in raw["storeys"]:
        sid = st["id"]
        plist: list[dict[str, Any]] = []
        for d in st.get("doors", []):
            pa = (2 * int(verts[d["a"]][0]), 2 * int(verts[d["a"]][1]))
            pb = (2 * int(verts[d["b"]][0]), 2 * int(verts[d["b"]][1]))
            rec = {"id": d["id"], "a_2x": pa, "b_2x": pb, "rooms": tuple(d["rooms"]), "virtual": False, "exit": d.get("exit"), "clear_width_mm": d.get("clear_width_mm")}
            plist.append(rec)
            all_portals.append(rec)

        # Virtual boundaries: maximal collinear runs of shared edges between room pairs in st["virtual"]
        rooms_by_id = {r["id"]: _norm_ccw_ring_2x(verts, r["loop"]) for r in st["rooms"]}
        for va, vb in st.get("virtual", []):
            ra, rb = rooms_by_id[va], rooms_by_id[vb]
            edges_a = [(ra[i], ra[(i + 1) % len(ra)]) for i in range(len(ra))]
            edges_b = [(rb[i], rb[(i + 1) % len(rb)]) for i in range(len(rb))]
            for ea0, ea1 in edges_a:
                for eb0, eb1 in edges_b:
                    if _cross(ea0, ea1, eb0) == 0 and _cross(ea0, ea1, eb1) == 0:
                        dx, dy = ea1[0] - ea0[0], ea1[1] - ea0[1]
                        dd = dx * dx + dy * dy
                        t0 = (eb0[0] - ea0[0]) * dx + (eb0[1] - ea0[1]) * dy
                        t1 = (eb1[0] - ea0[0]) * dx + (eb1[1] - ea0[1]) * dy
                        lo, hi = max(0, min(t0, t1)), min(dd, max(t0, t1))
                        if lo < hi:
                            # Overlap sub-segment endpoints are exact vertices from {ea0, ea1, eb0, eb1}
                            cands = sorted({p for p in (ea0, ea1, eb0, eb1) if _on_seg(ea0, ea1, p) and _on_seg(eb0, eb1, p)})
                            if len(cands) >= 2:
                                rec = {"id": f"V:{va}|{vb}", "a_2x": cands[0], "b_2x": cands[-1], "rooms": (va, vb), "virtual": True, "exit": None, "clear_width_mm": None}
                                plist.append(rec)
                                all_portals.append(rec)
        by_storey[sid] = plist
    return by_storey, all_portals


def _cross_check_certificate_against_input(
    cert: dict[str, Any],
    raw: dict[str, Any],
    storey_filter: str | None = None,
) -> tuple[bool, str]:
    verts = raw["vertices"]
    clearance_mm = cert.get("clearance_mm", 0)
    expected_rooms: dict[tuple[str, str], tuple[list[tuple[int, int]], list[list[tuple[int, int]]]]] = {}
    for st in raw["storeys"]:
        sid = st["id"]
        for r in st["rooms"]:
            outer = _norm_ccw_ring_2x(verts, r["loop"])
            holes = [_norm_ccw_ring_2x(verts, h["loop"] if isinstance(h, dict) else h) for h in r.get("holes", [])]
            expected_rooms[(r["id"], sid)] = (outer, holes)

    # 1. Room polygon match (prevents forged shrunken polygons)
    rr_list = cert.get("room_regions")
    if not isinstance(rr_list, list):
        return False, "certificate missing room_regions required for --input audit"
    for rr in rr_list:
        rkey = (rr["room"], rr["storey"])
        if rkey not in expected_rooms:
            return False, f"certificate room {rkey} does not exist in model.json"
        exp_o, exp_h = expected_rooms[rkey]
        got_o = _canonical_ring_set([(p[0], p[1]) for p in rr["outer_2x_mm"]])
        got_h = sorted([_canonical_ring_set([(p[0], p[1]) for p in h]) for h in rr["holes_2x_mm"]])
        if got_o != exp_o or got_h != sorted(exp_h):
            return False, f"certificate polygon for {rkey[0]} mismatches model.json"

    for cc in cert.get("continuous_claims", []):
        rkey = (cc["room"], cc["storey"])
        if rkey not in expected_rooms:
            return False, f"continuous_claim room {rkey} absent in model.json"
        exp_o, exp_h = expected_rooms[rkey]
        got_o = _canonical_ring_set([(p[0], p[1]) for p in cc["outer_2x_mm"]])
        got_h = sorted([_canonical_ring_set([(p[0], p[1]) for p in h]) for h in cc["holes_2x_mm"]])
        if got_o != exp_o or got_h != sorted(exp_h):
            return False, f"continuous_claim polygon for {rkey[0]} mismatches model.json"

    # 2. Throat and exit anchor match against input portals with width >= 2 * clearance_mm
    by_storey, all_portals = _extract_input_portals_2x(raw)
    nodes = cert["nodes"]
    min_w2 = 4 * (2 * clearance_mm) ** 2
    for ei, e in enumerate(cert["edges"]):
        kind = e["kind"]
        if kind in ("throat", "exit"):
            anchor = tuple(e["anchor_2x_mm"])
            u, v = e["u"], e["v"]
            st_u = nodes[u].get("storey")
            st_v = nodes[v].get("storey")
            cand_portals = by_storey.get(st_u or st_v, all_portals) if (st_u or st_v) else all_portals
            if kind == "throat":
                ru, rv = nodes[u].get("room"), nodes[v].get("room")
                matched = any(
                    not (set(p["rooms"]) - {ru, rv})
                    and (p["b_2x"][0] - p["a_2x"][0]) ** 2 + (p["b_2x"][1] - p["a_2x"][1]) ** 2 >= min_w2
                    and _on_seg(p["a_2x"], p["b_2x"], anchor)
                    for p in cand_portals
                    if "OUT" not in p["rooms"]
                )
                if not matched:
                    return False, f"throat edge {ei} anchor {anchor} ({ru}<->{rv}) not on any wide-enough input portal"
            else:
                r_node = nodes[v] if nodes[u].get("room") is None else nodes[u]
                rn = r_node.get("room")
                if storey_filter is None:
                    matched = any(
                        "OUT" in p["rooms"]
                        and rn in p["rooms"]
                        and (p["b_2x"][0] - p["a_2x"][0]) ** 2 + (p["b_2x"][1] - p["a_2x"][1]) ** 2 >= min_w2
                        and _on_seg(p["a_2x"], p["b_2x"], anchor)
                        for p in cand_portals
                    )
                else:
                    # In ibc_exit_access, exits can be exterior discharging doors OR doors into exit_enclosure
                    enclosures = {r["id"] for st in raw["storeys"] for r in st["rooms"] if r.get("exit_enclosure") or r.get("exit_passageway")}
                    matched = any(
                        rn in p["rooms"]
                        and ("OUT" in p["rooms"] or any(rm in enclosures for rm in p["rooms"]))
                        and (p["b_2x"][0] - p["a_2x"][0]) ** 2 + (p["b_2x"][1] - p["a_2x"][1]) ** 2 >= min_w2
                        and _on_seg(p["a_2x"], p["b_2x"], anchor)
                        for p in cand_portals
                    )
                if not matched:
                    return False, f"exit edge {ei} anchor {anchor} ({rn}) not on any valid wide-enough input exit door"

    # 3. L0.9: the sound_lb relaxation must contain every input portal its sub-problem may use; omitting
    #    one would inflate the lower bound.
    sl = cert.get("sound_lb")
    if sl is not None:
        cert_rooms = {rr["room"] for rr in rr_list}
        segs = [
            (tuple(q["a_2x_mm"]), tuple(q["b_2x_mm"]), frozenset([q["room_a"]] + ([q["room_b"]] if q.get("room_b") is not None else [])))
            for q in sl.get("portals", [])
        ]

        def covered(a: tuple[int, int], b: tuple[int, int], cands: list) -> bool:
            dx, dy = b[0] - a[0], b[1] - a[1]
            dd = dx * dx + dy * dy
            iv = []
            for s0, s1, _ in cands:
                if _cross(a, b, s0) == 0 and _cross(a, b, s1) == 0:
                    t0 = Fraction((s0[0] - a[0]) * dx + (s0[1] - a[1]) * dy, dd)
                    t1 = Fraction((s1[0] - a[0]) * dx + (s1[1] - a[1]) * dy, dd)
                    iv.append((min(t0, t1), max(t0, t1)))
            reach = Fraction(0)
            for lo, hi in sorted(iv):
                if lo > reach:
                    return False
                reach = max(reach, hi)
            return reach >= 1

        for sid, plist in by_storey.items():
            if storey_filter is not None and sid != storey_filter:
                continue
            for q in plist:
                inside = [r for r in q["rooms"] if r in cert_rooms]
                if not inside:
                    continue
                if len(inside) == 1:
                    other = [r for r in q["rooms"] if r not in cert_rooms]
                    # exterior exit doors are always sinks; which enclosure doors are sinks is the storey's exit
                    # determination (an enclosure on the discharge level is not an exit for it), checked by the ibc audit
                    is_exit = "OUT" in other and q.get("exit") is not None
                    if not is_exit:
                        continue
                need = frozenset(inside)
                if not covered(q["a_2x"], q["b_2x"], [x for x in segs if x[2] == need]):
                    return False, f"sound_lb omits input portal {q['id']} ({'/'.join(q['rooms'])})"
    return True, "ok"


def _verify_ibc_against_input(doc: dict[str, Any], raw: dict[str, Any]) -> tuple[bool, str]:
    ibc = doc.get("ibc")
    if ibc is None:
        return True, "no ibc block"
    verts = raw["vertices"]
    raw_rooms: dict[str, tuple[str, dict[str, Any]]] = {}
    for st in raw["storeys"]:
        for r in st["rooms"]:
            raw_rooms[r["id"]] = (st["id"], r)

    # 1. Exact rational occupant load per room & storey sum
    storey_loads: dict[str, int] = {st["id"]: 0 for st in raw["storeys"]}
    for rj in ibc.get("rooms", []):
        rid = rj["room"]
        sid, rraw = raw_rooms[rid]
        outer = [(int(verts[k][0]), int(verts[k][1])) for k in rraw["loop"]]
        holes = [[(int(verts[k][0]), int(verts[k][1])) for k in (h["loop"] if isinstance(h, dict) else h)] for h in rraw.get("holes", [])]
        area2 = abs(_area2(outer)) - sum(abs(_area2(h)) for h in holes)
        if "load_factor" in rraw:
            lf = _decimal_rational(float(rraw["load_factor"]))
        elif "load_factor_ft2" in rraw:
            lf = _decimal_rational(float(rraw["load_factor_ft2"])) * Fraction(9_290_304, 100_000_000)
        else:
            lf = None
        if lf is not None:
            num = area2 * lf.denominator
            den = 2_000_000 * lf.numerator
            exp_occ = (num + den - 1) // den
            if rj.get("occupant_load") != exp_occ:
                return False, f"ibc occupant_load mismatch for {rid}: {rj.get('occupant_load')} != {exp_occ}"
            storey_loads[sid] += exp_occ

    # 2. Remoteness, occupant load, capacity & 1005.5 loss-of-one-exit, travel predicate consistency
    sprinklered = raw.get("code", {}).get("sprinklered") is True
    k_rem = 3 if sprinklered else 2
    raw_door_by_id = {d["id"]: d for st in raw["storeys"] for d in st.get("doors", [])}
    # IBC 1007.1.1: exit enclosures sharing a scissor_group must form ONE exit stack
    scissor: dict[str, set[str]] = {}
    for st in raw["storeys"]:
        for r in st["rooms"]:
            if r.get("exit_enclosure") and r.get("scissor_group") is not None:
                scissor.setdefault(str(r["scissor_group"]), set()).add(r["id"])
    stack_of = {rm: i for i, stk in enumerate(ibc.get("enclosure_stacks", [])) for rm in stk.get("rooms", [])}
    for g, rooms in scissor.items():
        if len({stack_of.get(rm, ("missing", rm)) for rm in rooms}) > 1:
            return False, f"ibc scissor_group {g} split across exit stacks (IBC 1007.1.1 counts it as one exit)"

    # L0.9 independent re-derivations (verify/ibc_rules.py, written apart from the Rust kernel)
    import ibc_rules

    order = [r["id"] for st in raw["storeys"] for r in st["rooms"]]
    idx = {rid: i for i, rid in enumerate(order)}
    z_of = {st["id"]: st.get("z_mm", 0) for st in raw["storeys"]}
    rooms_l = []
    for st in raw["storeys"]:
        for r in st["rooms"]:
            role = "passageway" if r.get("exit_passageway") else "enclosure" if r.get("exit_enclosure") else "discharge_area" if r.get("exit_discharge_area") else "access"
            rooms_l.append({"storey": z_of[st["id"]], "role": role})
    idoors, exterior = [], []
    for st in raw["storeys"]:
        for d in st.get("doors", []):
            a_, b_ = d["rooms"]
            if "OUT" in (a_, b_):
                rm = a_ if b_ == "OUT" else b_
                ex = d.get("exit")
                if ex is None:
                    exterior.append((idx[rm], "untyped"))
                elif ex.get("kind") == "public_way" or ex.get("discharge_to_public_way") is True:
                    exterior.append((idx[rm], "exit"))
            else:
                idoors.append((idx[a_], idx[b_]))
    for vp in [p for st in raw["storeys"] for p in st.get("virtual", [])]:
        idoors.append((idx[vp[0]], idx[vp[1]]))
    stairs_l = [(idx[s_["rooms"][0]], idx[s_["rooms"][1]]) for s_ in raw.get("stairs", [])]
    stacks_k = ibc.get("enclosure_stacks", [])
    if stacks_k and "discharge" in stacks_k[0]:
        cls = ibc_rules.discharge_class(rooms_l, idoors, stairs_l, exterior, [[idx[rm] for rm in stk["rooms"]] for stk in stacks_k])
        for stk, c in zip(stacks_k, cls):
            if stk["discharge"] != c:
                return False, f"ibc stack {stk['id']} discharge {stk['discharge']!r} != independent {c!r} (IBC 1028.2)"
    code_raw = raw.get("code") or {}
    if code_raw and code_raw.get("tables", True) is not False and isinstance(code_raw.get("sprinklered"), bool):
        data = json.loads((Path(__file__).resolve().parents[1] / "data" / "ibc2021.json").read_text(encoding="utf-8"))
        for rj in ibc.get("rooms", []):
            lim_j = rj.get("limits") or {}
            if rj.get("occupancy_group") is None or lim_j.get("source", "").startswith("code.limits") or rj.get("occupant_load") is None:
                continue
            exp = ibc_rules.room_limits(rj["occupancy_group"], code_raw["sprinklered"], rj["occupant_load"], data)
            for key, kk in (("travel_m", "travel_mm"), ("common_path_m", "common_path_mm")):
                want = -1.0 if exp[kk] is None else exp[kk] / 1000.0
                got = lim_j.get(key)
                if got is not None and any(abs(g - want) > 1e-9 for g in got):
                    return False, f"ibc room {rj['room']} {key} limits {got} != table {want}"
    door_widths: dict[str, int] = {}
    door_pts: dict[str, tuple[tuple[int, int], tuple[int, int]]] = {}
    for st in raw["storeys"]:
        for d in st.get("doors", []):
            pa = (int(verts[d["a"]][0]), int(verts[d["a"]][1]))
            pb = (int(verts[d["b"]][0]), int(verts[d["b"]][1]))
            door_pts[d["id"]] = (pa, pb)
            if "clear_width_mm" in d:
                door_widths[d["id"]] = int(d["clear_width_mm"])
            else:
                dx, dy = pb[0] - pa[0], pb[1] - pa[1]
                door_widths[d["id"]] = math.isqrt(dx * dx + dy * dy)

    # Index ibc_exit_access certificates by storey
    certs_by_storey: dict[str, list[dict[str, Any]]] = {}
    for entry in doc.get("certificates", {}).get("ibc_exit_access", []):
        certs_by_storey.setdefault(entry["storey"], []).append(entry["certificate"])

    limits = raw.get("code", {}).get("limits", {})
    travel_limit = limits.get("travel_m")
    if travel_limit is None and "travel_ft" in limits:
        travel_limit = float(limits["travel_ft"]) * 0.3048

    for sj in ibc.get("storeys", []):
        sid = sj["storey"]
        if sj.get("occupant_load_complete") and sj.get("occupant_load") != storey_loads[sid]:
            return False, f"ibc storey {sid} occupant_load mismatch"
        rem = sj["remoteness"]
        if int(rem["k"]) != k_rem:
            return False, f"ibc storey {sid} remoteness k mismatch"
        s2 = int(rem["separation_sq_mm2"])
        d2 = int(rem["diagonal_sq_mm2"])
        exp_rem_ok = (int(sj["exit_count"]) >= 2) and (k_rem * k_rem * s2 >= d2)
        if bool(rem["ok"]) != exp_rem_ok:
            return False, f"ibc storey {sid} remoteness ok mismatch"
        # Recompute diagonal D^2 directly from input non-enclosure room outer vertices
        st_raw = next(s for s in raw["storeys"] if s["id"] == sid)
        area_pts = [(int(verts[k][0]), int(verts[k][1])) for r in st_raw["rooms"] if not (r.get("exit_enclosure") or r.get("exit_passageway")) for k in r["loop"]]
        exp_d2 = max(((a[0] - b[0]) ** 2 + (a[1] - b[1]) ** 2 for i, a in enumerate(area_pts) for b in area_pts[i + 1 :]), default=0)
        if exp_d2 != d2:
            return False, f"ibc storey {sid} diagonal_sq_mm2 {d2} != {exp_d2}"

        # Capacity check
        cap = sj["capacity"]
        load = int(cap["occupant_load"])
        exit_caps: list[int] = []
        for ex in sj["exits"]:
            wsum = 0
            for dw in ex["doors"]:
                did = dw["door"]
                if dw["clear_width_mm"] != door_widths[did]:
                    return False, f"ibc door {did} width mismatch"
                wsum += door_widths[did]
            c_val = 75 * wsum
            if ex.get("stair_clear_width_mm") is not None:
                c_val = min(c_val, 50 * int(ex["stair_clear_width_mm"]))
            exit_caps.append(c_val)
        tot_cap = sum(exit_caps)
        max_cap = max(exit_caps, default=0)
        # IBC 1010.1.1: a door span is only an upper bound on clear width; capacity may not PASS on spans
        spans_only = [dw["door"] for ex in sj["exits"] for dw in ex["doors"] if "clear_width_mm" not in raw_door_by_id.get(dw["door"], {})]
        if spans_only and sj["predicates"].get("capacity") == "pass":
            return False, f"ibc storey {sid} capacity PASS relies on door spans without clear_width_mm: {spans_only}"
        req = sj.get("required_exits")
        if load > 0:
            if bool(cap["ok_width"]) != (tot_cap >= 381 * load):
                return False, f"ibc storey {sid} capacity ok_width mismatch"
            need_loss = (req is not None and int(req) >= 2) and len(exit_caps) >= 2
            if bool(cap["ok_loss_of_one_exit"]) != (not need_loss or 2 * (tot_cap - max_cap) >= 381 * load):
                return False, f"ibc storey {sid} capacity ok_loss_of_one_exit mismatch"

        # Continuous travel summary consistency
        if travel_limit is not None and sj.get("certified_continuous_travel_m") is not None:
            clo, chi = sj["certified_continuous_travel_m"]
            if chi <= travel_limit and sj["predicates"]["travel"] != "pass":
                return False, f"ibc storey {sid} certified travel hi {chi} <= {travel_limit} but predicate != pass"
            if clo > travel_limit and sj["predicates"]["travel"] != "fail":
                return False, f"ibc storey {sid} certified travel lo {clo} > {travel_limit} but predicate != fail"

    # Fire-separation verdict cross-check against raw model.json
    sep = doc.get("separations")
    if sep is not None:
        rules = raw.get("code", {}).get("separations", [])
        rule_map: dict[tuple[str, str], dict[str, Any]] = {}
        for rl in rules:
            a, b = rl["between"][0], rl["between"][1]
            rule_map[(min(a, b), max(a, b))] = rl
        occ_of = {r["id"]: r.get("occupancy") for st in raw["storeys"] for r in st["rooms"]}
        for v in sep.get("violations", []):
            ra, rb = v["rooms"][0], v["rooms"][1]
            oa, ob = occ_of.get(ra), occ_of.get(rb)
            if not oa or not ob:
                return False, f"separation violation involves untagged rooms {ra}, {rb}"
            key = (min(oa, ob), max(oa, ob))
            if key not in rule_map:
                return False, f"separation violation {key} has no rule in model.json"
        exp_sep_pass = len(sep.get("violations", [])) == 0
        if bool(sep.get("pass")) != exp_sep_pass:
            return False, f"separations.pass={sep.get('pass')} contradicts violations count"
        if not exp_sep_pass and (ibc.get("pass") is not False or "SEPARATION_VIOLATION" not in ibc.get("failing_codes", [])):
            return False, "separation violation not reflected in ibc.pass / failing_codes"

    return True, "ok"


def verify_document(doc: Any, raw_input: Any = None) -> tuple[bool, list[str]]:
    """Verify a compiled `building/1` output (or standalone certificate), optionally against raw `building/1` input."""
    if not isinstance(doc, dict):
        return False, ["input must be a JSON object"]
    if doc.get("schema") == "strata.travel_certificate/1":
        ok, msg = verify_certificate(doc)
        if ok and raw_input is not None:
            ok2, msg2 = _cross_check_certificate_against_input(doc, raw_input)
            if not ok2:
                return False, [msg2]
        return ok, [msg]
    certs = doc.get("certificates")
    if not isinstance(certs, dict) or certs.get("schema") != "strata.certificates/1":
        return False, ["missing or invalid `certificates` bundle (compile with `\"certificates\": true`)"]

    logs: list[str] = []
    be = certs.get("building_egress")
    ok_be, msg_be = verify_certificate(be)
    logs.append(f"building_egress: {'OK' if ok_be else 'FAIL'} ({msg_be})")
    if not ok_be:
        return False, logs
    if raw_input is not None:
        ok_in, msg_in = _cross_check_certificate_against_input(be, raw_input)
        if not ok_in:
            logs.append(f"building_egress --input: FAIL ({msg_in})")
            return False, logs
        logs.append("building_egress --input: OK (polygons & portal anchors match model.json)")

    for idx, entry in enumerate(certs.get("ibc_exit_access", [])):
        if not isinstance(entry, dict):
            logs.append(f"ibc_exit_access[{idx}]: FAIL (not an object)")
            return False, logs
        label = f"ibc_exit_access[{entry.get('storey')}/{entry.get('tenancy')}]"
        c_i = entry.get("certificate")
        ok_i, msg_i = verify_certificate(c_i)
        logs.append(f"{label}: {'OK' if ok_i else 'FAIL'} ({msg_i})")
        if not ok_i:
            return False, logs
        if raw_input is not None:
            ok_ii, msg_ii = _cross_check_certificate_against_input(c_i, raw_input, storey_filter=entry.get("storey"))
            if not ok_ii:
                logs.append(f"{label} --input: FAIL ({msg_ii})")
                return False, logs

    if raw_input is not None and doc.get("ibc") is not None:
        ok_ibc, msg_ibc = _verify_ibc_against_input(doc, raw_input)
        if not ok_ibc:
            logs.append(f"ibc --input: FAIL ({msg_ibc})")
            return False, logs
        logs.append("ibc --input: OK (occupant load, remoteness, capacity, travel verdicts verified)")

    return True, logs


def main(argv: list[str]) -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("compiled", help="Path to compiled JSON output (with certificates: true) or standalone certificate")
    ap.add_argument("--input", dest="raw_input", help="Optional raw building/1 JSON input for full zero-trust audit")
    args = ap.parse_args(argv[1:])

    with open(args.compiled, "r", encoding="utf-8") as f:
        data = json.load(f)
    raw = None
    if args.raw_input:
        with open(args.raw_input, "r", encoding="utf-8") as f:
            raw = json.load(f)
    ok, logs = verify_document(data, raw_input=raw)
    for line in logs:
        print(line)
    return 0 if ok else 1


if __name__ == "__main__":
    raise SystemExit(main(sys.argv))
