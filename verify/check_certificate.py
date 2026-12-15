"""Zero-dependency verifier for Strata `strata.travel_certificate/1` proofs.

Checks a compiled Strata output (with `"certificates": true`) or a standalone
`strata.travel_certificate/1` JSON object without trusting the Rust kernel:
  1. Strict integer type and range guards (rejects bools, floats, strings, negative/OOB IDs).
  2. Exact geometric bracket verification of every edge weight [wl, wh] from raw 2x-mm
     coordinates, throat/exit anchors, or stair lengths at integer scale K = 2_000_000.
  3. Dual potential feasibility: p[x] == 0 for every exit x, and |p[u] - p[v]| <= wl on
     every edge, proving p[v] / K is a lower bound on the exact shortest path.
  4. Primal witness verification: every claimed room's witness path walks valid graph edges
     from its claimed node to an exit with sum(wh) <= hi, proving hi / K is an upper bound.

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


def _seg_bracket(a: list[int], b: list[int], scale: int) -> tuple[int, int]:
    # Points are in 2x mm (1 unit = 1/2000 m).
    # Scaled distance: scale * sqrt(d2) / 2000 = sqrt(d2 * (scale / 2000)^2).
    if scale % 2000 != 0:
        raise ValueError(f"unsupported scale {scale} (must be multiple of 2000)")
    k = scale // 2000
    dx = a[0] - b[0]
    dy = a[1] - b[1]
    m = (dx * dx + dy * dy) * (k * k)
    r = math.isqrt(m)
    return (r, r if r * r == m else r + 1)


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

    # Validate nodes
    pts: list[list[int] | None] = [None] * n
    for idx, nd in enumerate(nodes):
        if not isinstance(nd, dict) or nd.get("id") != idx:
            return False, f"bad node entry at index {idx}"
        pt = nd.get("pt_2x_mm")
        if pt is not None:
            if not _is_pt2(pt):
                return False, f"bad pt_2x_mm at node {idx}"
            pts[idx] = pt

    # Validate potentials (non-negative ints)
    for idx, p in enumerate(potentials):
        if not _is_int(p) or p < 0:
            return False, f"bad potential at node {idx}: {p!r}"

    # Validate exits
    exit_set: set[int] = set()
    for x in exits:
        if not _is_int(x) or not (0 <= x < n):
            return False, f"bad exit node id: {x!r}"
        if potentials[x] != 0:
            return False, f"exit node {x} has non-zero potential {potentials[x]}"
        exit_set.add(x)

    # Validate edges: exact geometric bracket + dual feasibility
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

        # Dual feasibility: |p[u] - p[v]| <= wl
        if potentials[v] > potentials[u] + wl or potentials[u] > potentials[v] + wl:
            return False, f"dual violation on edge {ei} ({u}, {v}): p[{u}]={potentials[u]}, p[{v}]={potentials[v]}, wl={wl}"

        for key in ((u, v), (v, u)):
            if key not in best_wh or wh < best_wh[key]:
                best_wh[key] = wh

    # Validate claims and primal witnesses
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

    return True, f"verified {len(claims)} claims across {n} nodes and {len(edges)} edges"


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
