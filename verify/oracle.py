"""Independent Python/Shapely/NumPy verification oracle for Strata."""
import json
import subprocess
import sys
import tempfile
from pathlib import Path
import numpy as np
from shapely.geometry import LineString, Polygon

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
    for label, raw in [("courtyard_tower", tower_raw), ("atrium_ring", atrium_raw)]:
        polys = storey_polys(raw)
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
                    throat = (a[1], a[2]) in portal_mids[a[0]] or (b[1], b[2]) in portal_mids[a[0]]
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
