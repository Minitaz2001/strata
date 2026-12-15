"""Independent Python/Shapely/NumPy verification oracle for Strata."""
import json
import math
import subprocess
import sys
import tempfile
from pathlib import Path
import numpy as np
from shapely.geometry import LineString, Point, Polygon
from shapely.ops import unary_union

sys.path.insert(0, str(Path(__file__).resolve().parent))
import check_certificate as cert_checker

ROOT = Path(__file__).resolve().parent.parent
EXE = ROOT / "target" / "release" / "strata-l0.exe"


def run_strata(doc_or_path, full=False):
    if isinstance(doc_or_path, (dict, list)):
        with tempfile.NamedTemporaryFile("w", suffix=".json", delete=False, encoding="utf-8") as tf:
            json.dump(doc_or_path, tf)
            p = Path(tf.name)
        cleanup = True
    else:
        p = Path(doc_or_path)
        cleanup = False
    try:
        cmd = [str(EXE), str(p)] + (["--full"] if full else [])
        proc = subprocess.run(cmd, capture_output=True, text=True, check=True)
        return json.loads(proc.stdout)
    finally:
        if cleanup:
            p.unlink(missing_ok=True)


def check_close(a, b, tol=1e-9, label=""):
    assert abs(a - b) <= tol * max(1.0, abs(b)), f"{label}: {a} vs {b} (diff {abs(a-b)})"


def main():
    if not EXE.is_file():
        print(f"Missing release binary: {EXE}. Run cargo build --release --locked first.", file=sys.stderr)
        sys.exit(2)

    # 1. Duplex box backend: dual-field homology + thermal conservation
    dup = run_strata(ROOT / "fixtures" / "duplex.json")
    assert dup["homology"]["closed_complex"]["torsion_free_f2_eq_fp"] is True
    assert dup["homology"]["closed_complex"]["betti"] == [1, 0, 0, 0]
    assert dup["homology"]["circulation_graph"]["rooms_only"]["beta0"] == 2
    check_close(dup["balance"], 0.0, 1e-10, "duplex.balance")
    print("OK 1: duplex.json dual-field homology + thermal balance")

    # 2. Studio prism/1 + CLI --diff re-fragmentation invariance
    stu = run_strata(ROOT / "fixtures" / "studio.json")
    assert stu["homology"]["closed_complex"]["betti"] == [1, 0, 0, 0]
    stu_raw = json.loads((ROOT / "fixtures" / "studio.json").read_text(encoding="utf-8"))
    stu_raw["rooms"][1]["loop"] = ["C", "F", "E", "B"]
    stu_merged = run_strata(stu_raw)
    with tempfile.NamedTemporaryFile("w", suffix=".json", delete=False, encoding="utf-8") as fa, \
         tempfile.NamedTemporaryFile("w", suffix=".json", delete=False, encoding="utf-8") as fb:
        json.dump(stu, fa)
        json.dump(stu_merged, fb)
        pa, pb = Path(fa.name), Path(fb.name)
    try:
        diff_out = json.loads(subprocess.check_output([str(EXE), "--diff", str(pa), str(pb)], text=True))
    finally:
        pa.unlink(missing_ok=True)
        fb_p = pb
        fb_p.unlink(missing_ok=True)
    assert diff_out["wall_summary"]["empty_diff"] is True
    assert diff_out["issue_gate_blocked"] is False
    print("OK 2: studio.json + CLI --diff re-fragmentation invariance")

    # 3. 3-storey courtyard_tower.json: solid-torus homology + exact 2LSB vs Shapely + thermal balance
    tower_raw = json.loads((ROOT / "fixtures" / "courtyard_tower.json").read_text(encoding="utf-8"))
    tower = run_strata(ROOT / "fixtures" / "courtyard_tower.json")
    assert tower["storeys"][0]["homology"]["closed_complex"]["betti"] == [1, 1, 0, 0]
    assert tower["storeys"][0]["homology"]["closed_complex"]["euler"] == 0
    assert tower["storeys"][0]["homology"]["closed_complex"]["torsion_free_f2_eq_fp"] is True
    for s in tower["slabs_2lsb"]:
        assert s["conserved_exact"] is True

    # Shapely cross-check on L1 -> L2 2LSB
    verts = {k: (v[0] / 1000.0, v[1] / 1000.0) for k, v in tower_raw["vertices"].items()}
    def poly_of(r):
        outer = [verts[k] for k in r["loop"]]
        holes = [[verts[k] for k in h["loop"]] for h in r.get("holes", [])]
        return Polygon(outer, holes)

    l1_polys = {r["id"]: poly_of(r) for r in tower_raw["storeys"][0]["rooms"]}
    l2_polys = {r["id"]: poly_of(r) for r in tower_raw["storeys"][1]["rooms"]}
    got_12 = {(x["lower"], x["upper"]): x["area_m2"] for x in tower["slabs_2lsb"][0]["interfaces"]}
    for lid, lp in l1_polys.items():
        for uid, up in l2_polys.items():
            ov = lp.intersection(up).area
            if ov > 1e-9:
                check_close(got_12[(lid, uid)], ov, 1e-9, f"2LSB {lid}->{uid}")
    check_close(tower["thermal"]["balance"], 0.0, 1e-9, "tower.thermal.balance")
    assert all(v is not None for v in tower["building_hops"].values())
    print("OK 3: courtyard_tower.json 3-storey solid-torus homology + exact 2LSB vs Shapely + thermal")

    # ---------------------------------------------------------------- L0.4
    atrium_raw = json.loads((ROOT / "fixtures" / "atrium_ring.json").read_text(encoding="utf-8"))
    ring_raw = ring_stack_doc()

    # 4. Global glued homology vs an independent voxel cubical-complex oracle
    for label, raw, expect in [("courtyard_tower", tower_raw, [1, 0, 0, 0]),
                               ("atrium_ring", atrium_raw, [1, 0, 1, 0]),
                               ("ring_stack", ring_raw, [1, 1, 0, 0])]:
        out = run_strata(raw)
        gh = out["global_homology"]["closed_complex"]
        vox = voxel_betti(raw, step=250)
        assert gh["torsion_free_f2_eq_fp"] is True, label
        assert gh["betti"] == vox == expect, f"{label}: strata {gh['betti']} voxel {vox} expected {expect}"
        assert out["global_homology"]["overlay_matches_2lsb_exact"] is True, label
    print("OK 4: global glued homology == voxel cubical oracle (tower [1,0,0,0], atrium [1,0,1,0], ring stack [1,1,0,0])")

    # 5./6. Building egress at 0 and 305 mm: path validity, clearance, length, monotonicity
    n_legs = 0
    ring3_raw = json.loads((ROOT / "fixtures" / "three_storey_ring.json").read_text(encoding="utf-8"))
    for label, raw in [("courtyard_tower", tower_raw), ("atrium_ring", atrium_raw), ("three_storey_ring", ring3_raw)]:
        polys = storey_polys(raw)
        vlines = virtual_boundaries(raw)
        res = {}
        for c in (0, 305):
            doc = json.loads(json.dumps(raw))
            doc["egress"] = {"clearance_mm": c}
            eg = run_strata(doc)["building_egress"]
            assert eg["unreachable_rooms"] == [], (label, c, eg["unreachable_rooms"])
            portal_mids = portal_midpoints(raw)
            stairs = {tuple(sorted(s["rooms"])): s["length_m"] for s in eg["stairs"]}
            room_storey = {r["room"]: r["storey"] for r in eg["rooms"]}
            for r in eg["rooms"]:
                path, length = r["path"], 0.0
                for a, b in zip(path, path[1:]):
                    if a[0] != b[0]:
                        cand = [L for rooms, L in stairs.items() if {room_storey[x] for x in rooms} == {a[0], b[0]}]
                        assert cand, (label, a, b)
                        length += cand[0]
                        continue
                    seg = LineString([(a[1], a[2]), (b[1], b[2])])
                    length += seg.length / 1000.0
                    hosts = [p for p in polys[a[0]].values() if p.buffer(1e-6).contains(seg)]
                    assert hosts, f"{label} c={c}: leg {a}->{b} leaves every room"
                    # throat legs end ON the wall by design: door midpoints and (L0.5) any anchor on an
                    # open-plan boundary
                    on_virtual = any(g.distance(Point(q)) < 1e-6 for q in [(a[1], a[2]), (b[1], b[2])] for g in vlines[a[0]])
                    throat = (a[1], a[2]) in portal_mids[a[0]] or (b[1], b[2]) in portal_mids[a[0]] or on_virtual
                    if c > 0 and not throat:
                        clear = max(seg.distance(p.boundary) for p in hosts)
                        assert clear >= c - 1e-6, f"{label}: leg {a}->{b} clearance {clear} < {c}"
                    n_legs += 1
                check_close(length, r["travel_m"], 1e-9, f"{label} c={c} {r['room']} path length")
            res[c] = {r["room"]: r["sources"] for r in eg["rooms"]}
        explicit = {r["id"] for s in raw["storeys"] for r in s["rooms"] if "egress_sources" in r}
        for room in explicit:
            for s0, s1 in zip(res[0][room], res[305][room]):
                assert s0["at"] == s1["at"]
                assert s1["travel_m"] >= s0["travel_m"] - 1e-12, (label, room, s0, s1)
    print(f"OK 5: building egress paths valid in Shapely ({n_legs} legs), 305 mm clearance held off-throat, lengths == travel_m")
    print("OK 6: explicit-source travel monotone: d(305 mm) >= d(0 mm) on every source")

    # ---------------------------------------------------------------- L0.5
    fixtures = [("courtyard_tower", tower_raw), ("atrium_ring", atrium_raw), ("three_storey_ring", ring3_raw)]

    # 7. multi-portal open-plan crossings never lengthen travel vs the L0.4 midpoint-only model
    n_cmp, gains = 0, []
    for label, raw in fixtures:
        for c in (0, 305):
            runs = {}
            for sp in (0, 500):
                doc = json.loads(json.dumps(raw))
                doc["egress"] = {"clearance_mm": c, "portal_spacing_mm": sp}
                runs[sp] = run_strata(doc)["building_egress"]
            eps = max(runs[0]["eps_bound_m"], runs[500]["eps_bound_m"])
            for r0, r1 in zip(runs[0]["rooms"], runs[500]["rooms"]):
                assert r0["room"] == r1["room"]
                if r0["travel_m"] is None:
                    continue
                assert r1["travel_m"] is not None and r1["travel_m"] <= r0["travel_m"] + eps, (label, c, r0["room"])
                gains.append(r0["travel_m"] - r1["travel_m"])
                n_cmp += 1
    print(f"OK 7: multi-portal travel <= midpoint-only on {n_cmp} room/clearance pairs (max gain {max(gains):.3f} m)")

    # 8. dense worst-case sampler vs an independent Shapely visibility-graph brute force + analytic value
    wide = wide_hole_doc()
    out = run_strata(wide)["building_egress"]["rooms"][0]
    analytic = (2 * 4000 * 2 ** 0.5 + 2000) / 1000.0  # around the hole to the far wall midpoint
    assert out["sampler"] == "dense"
    check_close(out["travel_m"], analytic, 1e-9, "dense worst-case on the wide-hole room")
    assert out["worst_source"] == [5000.0, 10000.0], out["worst_source"]
    brute = brute_force_worst(Polygon([(0, 0), (10000, 0), (10000, 10000), (0, 10000)],
                                      [[(1000, 4000), (9000, 4000), (9000, 6000), (1000, 6000)]]), (5000, 0), 125)
    assert analytic - 0.05 <= brute <= analytic + 1e-6, (brute, analytic)
    assert out["listed_travel_m"] < analytic - 1.0, out["listed_travel_m"]  # L0.4 corners: weak bound
    print(f"OK 8: dense sampler {out['travel_m']:.6f} m == analytic {analytic:.6f} (brute force {brute:.6f}; L0.4 corners {out['listed_travel_m']:.6f})")

    # 9. scene buffers: exact floor tilings, 2LSB slab pieces vs Shapely, egress polylines == building_egress
    for label, raw in fixtures:
        doc = json.loads(json.dumps(raw))
        doc["scene"] = True
        out = run_strata(doc)
        sc = out["scene"]
        polys = storey_polys(raw)
        for st in sc["storeys"]:
            for r in st["rooms"]:
                tri = r["floor_tris"]
                tris = [Polygon([(tri[i], tri[i + 1]), (tri[i + 2], tri[i + 3]), (tri[i + 4], tri[i + 5])]) for i in range(0, len(tri), 6)]
                assert all(t.exterior.is_ccw for t in tris), (label, r["id"])
                pol = polys[st["id"]][r["id"]]
                check_close(sum(t.area for t in tris), pol.area, 1e-6, f"{label} {r['id']} floor area")
                assert unary_union(tris).symmetric_difference(pol).area < 1e-3, (label, r["id"])
        for sl in sc["slabs"]:
            lo_id, up_id = sl["between"]
            for pc in sl["pieces"]:
                loops = pc["loops"]
                outer = [l for l in loops if Polygon(l).exterior.is_ccw]
                holes = [l for l in loops if not Polygon(l).exterior.is_ccw]
                shp = unary_union([Polygon(o) for o in outer]).difference(unary_union([Polygon(h) for h in holes]))
                exact = int(pc["area_mm2_rat"][0]) / int(pc["area_mm2_rat"][1])
                check_close(shp.area, exact, 1e-3, f"{label} slab piece {pc['lower']}/{pc['upper']} loops")
                lo = polys[lo_id].get(pc["lower"])
                up = polys[up_id].get(pc["upper"])
                ref = lo.intersection(up) if (lo and up) else (lo.difference(unary_union(list(polys[up_id].values()))) if lo else up.difference(unary_union(list(polys[lo_id].values()))))
                check_close(ref.area, exact, 1e-3, f"{label} slab piece {pc['lower']}/{pc['upper']} vs Shapely")
                assert shp.symmetric_difference(ref).area < 1e-3, (label, pc["lower"], pc["upper"])
        for c in ("0", "305"):
            doc2 = json.loads(json.dumps(raw))
            doc2["egress"] = {"clearance_mm": int(c)}
            eg = run_strata(doc2)["building_egress"]
            z = {s["id"]: s["z_mm"] for s in raw["storeys"]}
            for r, pr in zip(eg["rooms"], sc["egress"][c]["rooms"]):
                assert pr["polyline"] == [[w[1], w[2], z[w[0]]] for w in r["path"]], (label, c, r["room"])
                assert pr["travel_m"] == r["travel_m"]
    print("OK 9: scene buffers: floor tilings == room polygons, 2LSB slab loops == Shapely overlay, 0/305 mm polylines == building_egress")

    # 10. three_storey_ring.json: global loop survives three storeys
    gh = run_strata(ring3_raw)["global_homology"]["closed_complex"]
    vox = voxel_betti(ring3_raw, step=250)
    assert gh["betti"] == vox == [1, 1, 0, 0], (gh["betti"], vox)
    print("OK 10: three_storey_ring.json global beta == voxel oracle == [1, 1, 0, 0]")

    # 11. building-aware strata.diff/1 issue gate via the CLI
    base = run_strata(ring3_raw)
    closed = json.loads(json.dumps(ring3_raw))
    closed["storeys"][0]["doors"] = [d for d in closed["storeys"][0]["doors"] if d["id"] not in ("L1_Entry", "L1_NorthExit")]
    refrag = json.loads(json.dumps(ring3_raw))
    refrag["vertices"]["t0"] = [5000, 6000]
    refrag["storeys"][0]["rooms"][0]["loop"] = ["o0", "o1", "s2", "t0", "s3"]
    moved = json.loads(json.dumps(ring3_raw))
    moved["vertices"]["c0"] = [8000, 6000]
    moved["vertices"]["m0"] = [6000, 6000]
    moved["vertices"]["m1"] = [6000, 12000]
    moved["storeys"][1]["rooms"][3]["loop"] = ["s3", "m0", "m1", "n0"]
    moved["storeys"][1]["rooms"].append({"id": "L2_Gallery", "loop": ["m0", "c0", "c3", "m1"]})
    moved["storeys"][1]["doors"].append({"id": "L2_GW", "a": "gw0", "b": "gw1", "height": 2100, "rooms": ["L2_West", "L2_Gallery"]})
    moved["vertices"]["gw0"] = [6000, 8000]
    moved["vertices"]["gw1"] = [6000, 9000]
    gates = {}
    for name, doc in [("closed", closed), ("refrag", refrag), ("moved", moved)]:
        rev = run_strata(doc)
        assert "error" not in rev, (name, rev)
        gates[name] = cli_diff(base, rev)
    assert gates["refrag"]["issue_gate_blocked"] is False and gates["refrag"]["empty_wall_diff"] is True
    assert gates["closed"]["issue_gate_blocked"] is True and gates["closed"]["blocked_codes"] == ["LOST_EXTERIOR"]
    # L0.6 exit-aware gate: non-enclosure partition re-host is advisory, exit-enclosure re-host blocks
    assert gates["moved"]["issue_gate_blocked"] is False and "HOST_CHANGED" in gates["moved"]["advisory_codes"]
    base_enc_doc = json.loads(json.dumps(ring3_raw))
    base_enc_doc["storeys"][1]["rooms"][3]["exit_enclosure"] = True
    moved_enc_doc = json.loads(json.dumps(moved))
    moved_enc_doc["storeys"][1]["rooms"][3]["exit_enclosure"] = True
    gate_enc = cli_diff(run_strata(base_enc_doc), run_strata(moved_enc_doc))
    assert gate_enc["issue_gate_blocked"] is True and "HOST_CHANGED" in gate_enc["blocked_codes"]
    print("OK 11: building diff gate: re-fragmented wall PASS, exits closed BLOCKED LOST_EXTERIOR, partition advisory, enclosure re-host BLOCKED HOST_CHANGED")

    # 12. L0.8 end-to-end proof-carrying travel certificates (standalone + --input) + 14/14 adversarial tamper tests
    bk_raw_12 = json.loads((ROOT / "fixtures" / "brooklyn_walkup.json").read_text(encoding="utf-8"))
    for label, raw in [("tower", tower_raw), ("three_storey_ring", ring3_raw), ("wide_hole", wide_hole_doc()), ("brooklyn_walkup", bk_raw_12)]:
        for c in (0, 305):
            doc = json.loads(json.dumps(raw))
            doc["egress"] = {"clearance_mm": c}
            doc["certificates"] = True
            out = run_strata(doc)
            ok, logs = cert_checker.verify_document(out)
            assert ok, (label, c, logs)
            ok_in, logs_in = cert_checker.verify_document(out, raw_input=doc)
            assert ok_in, (label, c, logs_in)
            be_cert = out["certificates"]["building_egress"]
            assert be_cert["continuous_scope"] == "whole_room_exact_fc"
            assert len(be_cert["continuous_claims"]) > 0
            eps = out["building_egress"]["eps_bound_m"]
            by_room = {r["room"]: r["travel_m"] for r in out["building_egress"]["rooms"]}
            for cl in be_cert["claims"]:
                t = by_room[cl["room"]]
                assert cl["lo_m"] - eps - 1e-6 <= t <= cl["hi_m"] + eps + 1e-6, (label, c, cl, t)

    # Also verify IBC exit-access certificates on an IBC-tagged version of three_storey_ring
    ibc_ring = json.loads(json.dumps(ring3_raw))
    ibc_ring["code"] = {"standard": "IBC2021", "sprinklered": False, "limits": {"travel_m": 60}}
    ibc_ring["certificates"] = True
    ibc_out = run_strata(ibc_ring)
    ok, logs = cert_checker.verify_document(ibc_out, raw_input=ibc_ring)
    assert ok and len(ibc_out["certificates"]["ibc_exit_access"]) == 3, (ok, logs)

    # 14 adversarial tamper classes must all be rejected by check_certificate.py
    base_cert = run_strata({**json.loads(json.dumps(tower_raw)), "certificates": True})["certificates"]["building_egress"]
    assert cert_checker.verify_certificate(base_cert)[0] is True

    # T1: inflated claim lower bound
    t1 = json.loads(json.dumps(base_cert))
    t1["claims"][0]["lo"] += 1
    assert cert_checker.verify_certificate(t1)[0] is False, "tamper T1 (inflated lo) accepted"

    # T2: shrunk claim upper bound
    t2 = json.loads(json.dumps(base_cert))
    for cl in t2["claims"]:
        if cl["hi"] > 0:
            cl["hi"] -= 1
            cl["lo"] = min(cl["lo"], cl["hi"])
            break
    assert cert_checker.verify_certificate(t2)[0] is False, "tamper T2 (shrunk hi) accepted"

    # T3: forged edge weight (inflated wl beyond exact Euclidean bracket)
    t3 = json.loads(json.dumps(base_cert))
    t3["edges"][0]["wl"] += 2
    t3["edges"][0]["wh"] += 2
    assert cert_checker.verify_certificate(t3)[0] is False, "tamper T3 (forged edge wl) accepted"

    # T4: broken dual potential (inflated potential on a non-exit node)
    t4 = json.loads(json.dumps(base_cert))
    for i, p in enumerate(t4["potentials"]):
        if i not in t4["exits"]:
            t4["potentials"][i] = p + 10_000_000
            break
    assert cert_checker.verify_certificate(t4)[0] is False, "tamper T4 (broken dual potential) accepted"

    # T5: invalid witness step (skip intermediate node to non-adjacent exit)
    t5 = json.loads(json.dumps(base_cert))
    edge_pairs = {(e["u"], e["v"]) for e in t5["edges"]} | {(e["v"], e["u"]) for e in t5["edges"]}
    for cl in t5["claims"]:
        if (cl["node"], t5["exits"][0]) not in edge_pairs:
            cl["witness"] = [cl["node"], t5["exits"][0]]
            break
    assert cert_checker.verify_certificate(t5)[0] is False, "tamper T5 (forged witness hop) accepted"

    # T6: negative / out-of-range node ID
    t6 = json.loads(json.dumps(base_cert))
    t6["exits"] = [-1]
    assert cert_checker.verify_certificate(t6)[0] is False, "tamper T6 (negative exit id) accepted"

    # L0.7/L0.8: whole-room continuous bracket on wide_hole at 0 mm and 305 mm + continuous-cover tampers
    wide_cert = run_strata({**wide_hole_doc(), "certificates": True})["certificates"]["building_egress"]
    assert wide_cert["continuous_scope"] == "whole_room_exact_fc"
    wcc = wide_cert["continuous_claims"][0]
    assert wcc["converged"] is True and 13.3137 <= wcc["lo_m"] <= wcc["hi_m"] <= 13.3147, (wcc["lo_m"], wcc["hi_m"])
    assert cert_checker.verify_certificate(wide_cert)[0] is True

    wide_cert_305 = run_strata({**wide_hole_doc(), "egress": {"clearance_mm": 305}, "certificates": True})["certificates"]["building_egress"]
    assert wide_cert_305["continuous_scope"] == "whole_room_exact_fc"
    wcc305 = wide_cert_305["continuous_claims"][0]
    assert wcc305["converged"] is True and wcc305["hi_m"] >= wcc["lo_m"]
    assert cert_checker.verify_certificate(wide_cert_305)[0] is True

    # T7: drop a leaf triangle -> rejected by exact integer area conservation
    t7 = json.loads(json.dumps(wide_cert))
    t7["continuous_claims"][0]["leaves"].pop()
    t7["continuous_claims"][0]["leaf_count"] = len(t7["continuous_claims"][0]["leaves"])
    assert cert_checker.verify_certificate(t7)[0] is False, "tamper T7 (dropped leaf) accepted"

    # T8: shrink continuous hi below a leaf's U(T) -> rejected
    t8 = json.loads(json.dumps(wide_cert))
    t8["continuous_claims"][0]["hi"] = max(0, t8["continuous_claims"][0]["lo"])
    assert cert_checker.verify_certificate(t8)[0] is False, "tamper T8 (shrunk continuous hi) accepted"

    # T9: forge a vertex witness (shrink witness_wh below seg_hi) -> rejected
    t9 = json.loads(json.dumps(wide_cert))
    for v in t9["continuous_claims"][0]["vertices"]:
        if v["witness_wh"] > 0:
            v["witness_wh"] -= 1
            break
    assert cert_checker.verify_certificate(t9)[0] is False, "tamper T9 (forged vertex witness) accepted"

    # T10: area-preserving overlap/gap forgery (replace one leaf with an equal-area copy of another) -> rejected by 1-chain d(sum T) == d(R)
    t10 = json.loads(json.dumps(wide_cert))
    cc10 = t10["continuous_claims"][0]
    vs10 = cc10["vertices"]
    by_a2 = {}
    swapped = False
    for idx, lf in enumerate(cc10["leaves"]):
        p0, p1, p2 = vs10[lf[0]]["pt_sub"], vs10[lf[1]]["pt_sub"], vs10[lf[2]]["pt_sub"]
        a2 = (p1[0] - p0[0]) * (p2[1] - p0[1]) - (p1[1] - p0[1]) * (p2[0] - p0[0])
        if a2 in by_a2:
            cc10["leaves"][idx] = list(cc10["leaves"][by_a2[a2]])
            swapped = True
            break
        by_a2[a2] = idx
    assert swapped, "could not construct equal-area duplicate leaf tamper T10"
    assert cert_checker.verify_certificate(t10)[0] is False, "tamper T10 (equal-area overlap/gap forgery) accepted"

    # T11: forged discrete `vis` edge cutting straight through wide_hole's courtyard hole (with valid Euclidean [wl, wh] and feasible potentials=0)
    t11 = json.loads(json.dumps(wide_cert))
    top_n = next(nd["id"] for nd in t11["nodes"] if nd["pt_2x_mm"] == [0, 20000])
    bot_n = next(nd["id"] for nd in t11["nodes"] if nd["pt_2x_mm"] == [20000, 0])
    wl11, wh11 = cert_checker._seg_bracket(t11["nodes"][top_n]["pt_2x_mm"], t11["nodes"][bot_n]["pt_2x_mm"], t11["scale"])
    t11["edges"].append({"u": top_n, "v": bot_n, "kind": "vis", "wl": wl11, "wh": wh11})
    assert cert_checker.verify_certificate(t11)[0] is False, "tamper T11 (forged vis edge through hole) accepted"

    # T12: forged 305 mm leaf triangle intruding into a wall clearance obstacle e (+) K
    t12 = json.loads(json.dumps(wide_cert_305))
    cc12 = t12["continuous_claims"][0]
    for v in cc12["vertices"]:
        # Push a vertex on the bottom F_c edge (y = 2*305*sub_scale) down to y = 0 (inside wall obstacle!)
        if v["pt_sub"][1] == 610 * cc12["sub_scale"]:
            v["pt_sub"][1] = 0
            break
    assert cert_checker.verify_certificate(t12)[0] is False, "tamper T12 (305 mm leaf intruding into clearance obstacle) accepted"

    # T13: forged shrunken room polygon inside certificate mismatched against --input model.json
    tiny_doc = wide_hole_doc()
    tiny_doc["vertices"]["c"] = [8000, 10000]
    tiny_doc["vertices"]["d"] = [0, 10000]
    tiny_doc["vertices"]["b"] = [8000, 0]
    tiny_doc["vertices"]["h1"] = [7000, 4000]
    tiny_doc["vertices"]["h2"] = [7000, 6000]
    tiny_out = run_strata({**tiny_doc, "certificates": True})
    assert cert_checker.verify_document(tiny_out)[0] is True
    assert cert_checker.verify_document(tiny_out, raw_input=wide_hole_doc())[0] is False, "tamper T13 (shrunken room polygon vs --input) accepted"

    # T14: forged shortcut exit anchor not on any door in --input model.json (with valid Euclidean bracket)
    t14_doc = run_strata({**wide_hole_doc(), "certificates": True})
    t14_cert = t14_doc["certificates"]["building_egress"]
    for e in t14_cert["edges"]:
        if e["kind"] == "exit":
            e["anchor_2x_mm"] = [2000, 0]  # outside X=[4500..5500]
            g_id = t14_cert["exits"][0]
            r_id = e["v"] if e["u"] == g_id else e["u"]
            e["wl"], e["wh"] = cert_checker._seg_bracket(t14_cert["nodes"][r_id]["pt_2x_mm"], e["anchor_2x_mm"], t14_cert["scale"])
            t14_cert["potentials"][r_id] = min(t14_cert["potentials"][r_id], e["wl"])
            t14_cert["node_hi"][r_id] = e["wh"]
            for cl in t14_cert["claims"]:
                cl["lo"] = min(cl["lo"], t14_cert["potentials"][cl["node"]])
                cl["hi"] = max(cl["hi"], t14_cert["node_hi"][cl["node"]])
            break
    assert cert_checker.verify_document(t14_doc, raw_input=wide_hole_doc())[0] is False, "tamper T14 (forged shortcut exit anchor vs --input) accepted"

    # T15: spoof pinched_unreachable_components to soak up omitted F_c area on a reachable 305mm room -> rejected
    t15 = json.loads(json.dumps(wide_cert_305))
    t15["pinched_unreachable_components"] = [{
        "room": "R", "storey": "L1", "component": 1,
        "fc_area2_2x_rat": ["1000", "1"],
        "fc_boundary_loops_2x_rat": [],
    }]
    assert cert_checker.verify_certificate(t15)[0] is False, "tamper T15 (spoofed pinched_unreachable_components) accepted"

    # T16: spoof empty_fc_rooms to hide a non-empty room from continuous_claims -> rejected
    t16 = json.loads(json.dumps(wide_cert_305))
    t16["continuous_claims"] = []
    t16["empty_fc_rooms"] = ["R"]
    assert cert_checker.verify_certificate(t16)[0] is False, "tamper T16 (spoofed empty_fc_rooms on non-empty room) accepted"

    # Also verify a genuine pinched dumbbell room at 305 mm passes check_certificate.py with valid pinched component
    dumb_doc = {
        "schema": "building/1",
        "vertices": {
            "v0": [0, 0], "v1": [3000, 0], "v2": [3000, 1000], "v3": [5000, 1000],
            "v4": [5000, 0], "v5": [8000, 0], "v6": [8000, 3000], "v7": [5000, 3000],
            "v8": [5000, 1500], "v9": [3000, 1500], "v10": [3000, 3000], "v11": [0, 3000],
            "x0": [0, 1000], "x1": [0, 2000],
        },
        "storeys": [{
            "id": "L1", "z_mm": 0, "height_mm": 3000,
            "rooms": [{"id": "Dumbbell", "loop": ["v0","v1","v2","v3","v4","v5","v6","v7","v8","v9","v10","v11"], "egress_sources": [[1000, 1000]]}],
            "doors": [{"id": "X", "a": "x0", "b": "x1", "height": 2100, "rooms": ["Dumbbell", "OUT"]}],
        }],
        "egress": {"clearance_mm": 305},
        "certificates": True,
    }
    dumb_out = run_strata(dumb_doc)
    ok_d, logs_d = cert_checker.verify_document(dumb_out, raw_input=dumb_doc)
    assert ok_d and len(dumb_out["certificates"]["building_egress"]["pinched_unreachable_components"]) == 1, (ok_d, logs_d)
    print(f"OK 12: L0.8 airtight certificates (wide_hole 0mm [{wcc['lo_m']:.6f}, {wcc['hi_m']:.6f}] m, 305mm [{wcc305['lo_m']:.6f}, {wcc305['hi_m']:.6f}] m) + --input + pinched dumbbell + 16/16 tamper rejections")

    # 13. L0.7 IFCX export (--ifcx CLI & "ifcx": true) + fire-separation matrix & diff gate
    bk_path = ROOT / "fixtures" / "brooklyn_walkup.json"
    bk_raw = json.loads(bk_path.read_text(encoding="utf-8"))
    bk_out = run_strata({**bk_raw, "ifcx": True, "certificates": True})
    assert cert_checker.verify_document(bk_out)[0] is True
    assert bk_out["separations"]["pass"] is True
    cli_ifcx1 = subprocess.check_output([str(EXE), "--ifcx", str(bk_path)], text=True)
    cli_ifcx2 = subprocess.check_output([str(EXE), "--ifcx", str(bk_path)], text=True)
    assert cli_ifcx1 == cli_ifcx2, "IFCX CLI output not deterministic"
    ifcx = json.loads(cli_ifcx1)
    assert ifcx["schema"] == "ifcx/1"
    by_p = {n["path"]: n for n in ifcx["data"]}
    for n in ifcx["data"]:
        for cp in n["children"].values():
            assert cp in by_p, f"dangling IFCX child {cp}"
    b_room_area = sum(r["area"] for s in bk_out["storeys"] for r in s["rooms"])
    i_room_area = sum(n["attributes"]["bsi::ifc::prop::area_m2"] for n in ifcx["data"] if n["attributes"].get("bsi::ifc::class", {}).get("code") == "IfcSpace")
    check_close(i_room_area, b_room_area, 1e-9, "IFCX room area conservation")
    b_slab_area = sum(i["area_m2"] for s in bk_out["slabs_2lsb"] for i in s["interfaces"])
    i_slab_area = sum(n["attributes"]["bsi::ifc::prop::area_m2"] for n in ifcx["data"] if n["attributes"].get("bsi::ifc::class", {}).get("code") == "IfcRelSpaceBoundary2ndLevel")
    check_close(i_slab_area, b_slab_area, 1e-9, "IFCX 2LSB slab area conservation")

    bk_unrated = json.loads(json.dumps(bk_raw))
    del bk_unrated["storeys"][0]["slab_rating_hr"]
    bk_unrated_out = run_strata(bk_unrated)
    assert bk_unrated_out["separations"]["pass"] is False
    g_sep = cli_diff(bk_out, bk_unrated_out)
    assert g_sep["issue_gate_blocked"] is True and "SEPARATION_VIOLATION" in g_sep["blocked_codes"], g_sep
    print("OK 13: L0.7 IFCX export deterministic & area-conserving + fire-separation matrix & SEPARATION_VIOLATION gate")
    # 14. L0.9 sound lower bound (audit CE1): exact re-check + tamper rejections
    ce1 = {"schema": "building/1", "certificates": True,
           "vertices": {"a0": [-2000, 0], "m0": [0, 0], "b0": [2000, 0], "b1": [2000, 1100], "b2": [2000, 1400], "b3": [2000, 2000], "m1": [0, 2000], "a1": [-2000, 2000]},
           "storeys": [{"id": "L1", "z_mm": 0, "height_mm": 3000,
                        "rooms": [{"id": "A", "loop": ["a0", "m0", "m1", "a1"]}, {"id": "B", "loop": ["m0", "b0", "b1", "b2", "b3", "m1"]}],
                        "virtual": [["A", "B"]],
                        "doors": [{"id": "ex", "a": "b1", "b": "b2", "height": 2100, "rooms": ["B", "OUT"], "exit": {"kind": "public_way"}}]}]}
    o14 = run_strata(ce1)
    ok, logs = cert_checker.verify_document(o14, raw_input=ce1)
    assert ok, logs
    sl = o14["certificates"]["building_egress"]["sound_lb"]
    lo_a = next(c for c in sl["claims"] if c["room"] == "A")["lo_m"]
    assert lo_a <= math.hypot(4000, 1100) / 1000 + 1e-9
    rej = 0
    for mut in ("claim_up", "piece_up", "exit_nonzero", "drop_portal", "null_piece"):
        t = json.loads(json.dumps(o14))
        s2 = t["certificates"]["building_egress"]["sound_lb"]
        if mut == "claim_up":
            s2["claims"][0]["lo"] += 200000
        elif mut == "piece_up":
            k = max(range(len(s2["pieces"])), key=lambda i: s2["pieces"][i]["lb"] or 0)
            s2["pieces"][k]["lb"] += 500000
        elif mut == "exit_nonzero":
            s2["pieces"][0]["lb"] = 1
        elif mut == "drop_portal":
            s2["portals"] = s2["portals"][1:]
            s2["pieces"] = [dict(p, portal=p["portal"] - 1) for p in s2["pieces"] if p["portal"] > 0]
        elif mut == "null_piece":
            s2["pieces"][-1]["lb"] = None
        okm, _ = cert_checker.verify_document(t, raw_input=ce1)
        rej += not okm
    assert rej == 5, rej
    print(f"OK 14: L0.9 sound lower bound (CE1 room A {lo_a:.6f} <= true 4.148494) + 5/5 tamper rejections")

    # 15. v1.0 IFC/BCF bridge on BIMCraft-authored IFC4 (a door deleted between revisions)
    import zipfile
    import ifcopenshell
    ifc_dir = ROOT / "fixtures" / "ifc"
    with tempfile.TemporaryDirectory() as td:
        r = subprocess.run([sys.executable, str(ROOT / "tools" / "strata_check.py"), str(ifc_dir / "bimcraft_house_door3_deleted.ifc"),
                            "--base", str(ifc_dir / "bimcraft_house.ifc"), "--certificates", "--load-factor-ft2", "200", "--out-dir", td],
                           capture_output=True, text=True)
        assert r.returncode == 1, r.stdout + r.stderr
        gate = json.loads((Path(td) / "gate.json").read_text(encoding="utf-8"))
        assert gate["issue_gate_blocked"] and "LOST_EXIT" in gate["blocked_codes"], gate
        rep = (Path(td) / "report.md").read_text(encoding="utf-8")
        assert "Certificates: **verified**" in rep, rep
        gids = {e.GlobalId for e in ifcopenshell.open(str(ifc_dir / "bimcraft_house_door3_deleted.ifc")).by_type("IfcRoot")}
        with zipfile.ZipFile(Path(td) / "issues.bcf") as z:
            comps = [ln.split('IfcGuid="')[1].split('"')[0] for n in z.namelist() if n.endswith(".bcfv") for ln in z.read(n).decode().splitlines() if "IfcGuid=" in ln]
            n_topics = sum(n.endswith("markup.bcf") for n in z.namelist())
        assert comps and set(comps) <= gids, set(comps) - gids
    print(f"OK 15: IFC4 -> building/1 -> verified certificates -> gate BLOCKED {gate['blocked_codes']} -> {n_topics} BCF topics, {len(set(comps))} component GUIDs all in the IFC")

    # 16. S6 acceptance: the e2e architect's walk-up (BIMCraft, 2026-12-15) and five revisions made as edits of the
    #     same project (GUIDs persist): the gate got 1/5 right before the S6 kernel/bridge fixes
    import zipfile
    expect = {"s1door": (False, set()), "narrow": (True, {"CAPACITY"}), "nopwdoor": (True, {"LOST_EXIT"}),
              "combine": (False, set()), "rename": (False, set())}
    with tempfile.TemporaryDirectory() as td:
        with zipfile.ZipFile(ROOT / "fixtures" / "ifc" / "walkup_e2e.zip") as zf:
            zf.extractall(td)
        tdp = Path(td)
        r = subprocess.run([sys.executable, str(ROOT / "tools" / "strata_check.py"), str(tdp / "it3.ifc"), "--sprinklered",
                            "--certificates", "--out-dir", str(tdp / "base")], capture_output=True, text=True)
        rep = (tdp / "base" / "report.md").read_text(encoding="utf-8")
        assert "Certificates: **verified**" in rep, rep[:2000]
        got = {}
        for name, (blocked, codes) in expect.items():
            args = [sys.executable, str(ROOT / "tools" / "strata_check.py"), str(tdp / f"e_{name}.ifc"), "--base", str(tdp / "it3.ifc"),
                    "--sprinklered", "--out-dir", str(tdp / name)] + (["--certificates"] if name == "nopwdoor" else [])
            subprocess.run(args, capture_output=True, text=True)
            g = json.loads((tdp / name / "gate.json").read_text(encoding="utf-8"))
            got[name] = g["issue_gate_blocked"]
            assert g["issue_gate_blocked"] == blocked and codes <= set(g["blocked_codes"]), (name, g["blocked_codes"], g.get("advisory_codes"))
            if name == "nopwdoor":
                assert "Certificates: **verified**" in (tdp / name / "report.md").read_text(encoding="utf-8")
    print(f"OK 16: e2e walk-up revisions gate 5/5 (was 1/5): {got}; certificates verified on base and nopwdoor")


def virtual_boundaries(raw):
    """Shared open-plan boundaries per storey (L0.5 throat anchors lie anywhere on them)."""
    verts = raw["vertices"]
    out = {}
    for s in raw["storeys"]:
        rooms = {r["id"]: Polygon([verts[k] for k in r["loop"]]) for r in s["rooms"]}
        out[s["id"]] = [rooms[a].boundary.intersection(rooms[b].boundary) for a, b in s.get("virtual", [])]
    return out


def wide_hole_doc():
    verts = {"a": [0, 0], "b": [10000, 0], "c": [10000, 10000], "d": [0, 10000],
             "h0": [1000, 4000], "h1": [9000, 4000], "h2": [9000, 6000], "h3": [1000, 6000],
             "x0": [4500, 0], "x1": [5500, 0]}
    return {"schema": "building/1", "vertices": verts, "storeys": [{
        "id": "L1", "z_mm": 0, "height_mm": 3000,
        "rooms": [{"id": "R", "loop": ["a", "b", "c", "d"], "holes": [{"kind": "courtyard", "loop": ["h0", "h1", "h2", "h3"]}]}],
        "doors": [{"id": "X", "a": "x0", "b": "x1", "height": 2100, "rooms": ["R", "OUT"]}]}]}


def brute_force_worst(poly, exit_pt, step):
    """Independent zero-clearance geodesic worst case: Shapely visibility graph over the hole and
    reflex vertices, Dijkstra from the exit, then every grid and boundary sample at `step` mm."""
    import heapq
    region = poly.buffer(1e-7)
    nodes = [exit_pt] + [tuple(c) for r in [poly.exterior, *poly.interiors] for c in list(r.coords)[:-1]]
    vis = lambda p, q: region.covers(LineString([p, q])) if p != q else True
    dist = [float("inf")] * len(nodes)
    dist[0] = 0.0
    pq = [(0.0, 0)]
    while pq:
        d, i = heapq.heappop(pq)
        if d > dist[i]:
            continue
        for j in range(len(nodes)):
            if j != i and vis(nodes[i], nodes[j]):
                nd = d + Point(nodes[i]).distance(Point(nodes[j]))
                if nd < dist[j]:
                    dist[j] = nd
                    heapq.heappush(pq, (nd, j))
    x0, y0, x1, y1 = poly.bounds
    pts = [(x, y) for x in np.arange(x0, x1 + 1, step) for y in np.arange(y0, y1 + 1, step) if region.covers(Point(x, y))]
    order = sorted(range(len(nodes)), key=lambda i: dist[i])
    worst = 0.0
    for p in pts:
        best = min((dist[i] + Point(p).distance(Point(nodes[i])) for i in order if vis(p, nodes[i])), default=float("inf"))
        worst = max(worst, best)
    return worst / 1000.0


def cli_diff(rev_a, rev_b):
    with tempfile.NamedTemporaryFile("w", suffix=".json", delete=False, encoding="utf-8") as fa, \
         tempfile.NamedTemporaryFile("w", suffix=".json", delete=False, encoding="utf-8") as fb:
        json.dump(rev_a, fa)
        json.dump(rev_b, fb)
        pa, pb = Path(fa.name), Path(fb.name)
    try:
        return json.loads(subprocess.check_output([str(EXE), "--diff", str(pa), str(pb)], text=True))
    finally:
        pa.unlink(missing_ok=True)
        pb.unlink(missing_ok=True)


def ring_stack_doc():
    verts = {"a0": [0, 0], "a1": [10000, 0], "a2": [10000, 10000], "a3": [0, 10000],
             "h0": [3000, 3000], "h1": [7000, 3000], "h2": [7000, 7000], "h3": [3000, 7000]}
    storeys = [{"id": f"L{k}", "z_mm": 3000 * k, "height_mm": 3000,
                "rooms": [{"id": f"R{k}", "loop": ["a0", "a1", "a2", "a3"],
                           "holes": [{"kind": "courtyard", "loop": ["h0", "h1", "h2", "h3"]}]}]} for k in range(3)]
    return {"schema": "building/1", "vertices": verts, "storeys": storeys}


def storey_polys(raw):
    verts = raw["vertices"]
    out = {}
    for s in raw["storeys"]:
        out[s["id"]] = {r["id"]: Polygon([verts[k] for k in r["loop"]],
                                         [[verts[k] for k in h["loop"]] for h in r.get("holes", [])])
                        for r in s["rooms"]}
    return out


def portal_midpoints(raw):
    """Exact door / open-plan midpoints per storey (throat legs end on the wall by design)."""
    verts = raw["vertices"]
    out = {}
    for s in raw["storeys"]:
        mids = set()
        for d in s.get("doors", []):
            a, b = verts[d["a"]], verts[d["b"]]
            mids.add(((a[0] + b[0]) / 2, (a[1] + b[1]) / 2))
        rooms = {r["id"]: Polygon([verts[k] for k in r["loop"]]) for r in s["rooms"]}
        for va, vb in s.get("virtual", []):
            shared = rooms[va].boundary.intersection(rooms[vb].boundary)
            for g in getattr(shared, "geoms", [shared]):
                if g.length > 0:
                    c = list(g.coords)
                    mids.add(((c[0][0] + c[-1][0]) / 2, (c[0][1] + c[-1][1]) / 2))
        out[s["id"]] = mids
    return out


def voxel_betti(raw, step=250):
    """Betti numbers of the union of CLOSED room prisms via a voxel cubical complex: one voxel layer
    per storey, plan cells kept if their centre is inside a room. Independent of the Rust overlay:
    b0 = 26-connected solid components, b2 = bounded 6-connected empty components,
    b1 = b0 + b2 - chi with chi counted on the closed cubical union."""
    from scipy import ndimage
    import shapely
    polys = storey_polys(raw)
    allb = [p.bounds for ps in polys.values() for p in ps.values()]
    x0, y0 = min(b[0] for b in allb), min(b[1] for b in allb)
    x1, y1 = max(b[2] for b in allb), max(b[3] for b in allb)
    nx, ny = int(np.ceil((x1 - x0) / step)), int(np.ceil((y1 - y0) / step))
    xs = x0 + (np.arange(nx) + 0.5) * step
    ys = y0 + (np.arange(ny) + 0.5) * step
    X, Y = np.meshgrid(xs, ys, indexing="ij")
    occ = np.zeros((len(raw["storeys"]), nx, ny), dtype=bool)
    for k, s in enumerate(raw["storeys"]):
        for p in polys[s["id"]].values():
            occ[k] |= shapely.contains_xy(p, X, Y)
    occ = np.pad(occ, 1)
    b0 = ndimage.label(occ, structure=np.ones((3, 3, 3)))[1]
    empty_lab, n_empty = ndimage.label(~occ)
    b2 = n_empty - 1
    # chi of the closed union: count lattice k-cells touching an occupied cube
    def touched(shifts):
        acc = np.zeros(tuple(n + 1 for n in occ.shape), dtype=bool)
        for sh in shifts:
            sl = tuple(slice(s, s + n) for s, n in zip(sh, occ.shape))
            acc[sl] |= occ
        return acc
    import itertools
    V = touched(list(itertools.product([0, 1], repeat=3))).sum()
    E = 0
    for ax in range(3):
        others = [a for a in range(3) if a != ax]
        sh = []
        for o in itertools.product([0, 1], repeat=2):
            s = [0, 0, 0]
            s[others[0]], s[others[1]] = o
            sh.append(tuple(s))
        E += touched(sh).sum()
    F = 0
    for ax in range(3):
        sh = []
        for o in (0, 1):
            s = [0, 0, 0]
            s[ax] = o
            sh.append(tuple(s))
        F += touched(sh).sum()
    C = occ.sum()
    chi = int(V) - int(E) + int(F) - int(C)
    return [int(b0), int(b0 + b2 - chi), int(b2), 0]


if __name__ == "__main__":
    main()
