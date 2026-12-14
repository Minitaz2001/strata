"""Independent Python/Shapely/NumPy verification oracle for Strata."""
import json
import subprocess
import sys
import tempfile
from pathlib import Path
from shapely.geometry import Polygon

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


if __name__ == "__main__":
    main()
