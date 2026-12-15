"""Slow end-to-end check of the agent loop (minutes, not seconds): both loop briefs must reach a certified PASS.

    python solver/e2e_loop.py [--time 60] [--iters 12]

loop_A: infeasible as written; the loop must relax (zones / widths toward floors / the bedrooms' east option) and
        never touch a locked requirement or cross a floor.
loop_T: feasible but over a synthetic 16 m travel limit; the loop must add at least one `model` travel cut (the
kernel's own rule, S7) and never a heuristic tightening; the independent travel oracle must agree with the kernel.
Traces land in solver/out/e2e_loop_A and solver/out/e2e_loop_T (trace.md / trace.json).
"""
import argparse
import json
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import agent_loop as al  # noqa: E402


def run(name, seconds, iters):
    brief = json.loads((HERE / "briefs" / f"{name}.json").read_text(encoding="utf-8"))
    tr = al.loop(brief, HERE / "out" / f"e2e_{name}", iters, seconds, al.DeterministicReviser())
    print(f"{name}: {tr['result']} in {tr['total_s']} s, {len(tr['iterations'])} iterations")
    assert tr["result"] == "PASS, certified", tr["result"]
    acts = [a for r in tr["iterations"] for a in r.get("actions", [])]
    for a in acts:  # locks and floors
        assert a.get("priority", 0) < al.LOCKED, a
    final = {r["id"]: r for r in tr["final_brief"]["rooms"]}
    for rid, r in final.items():
        if "min_side_floor_mm" in r:
            assert r["min_side_mm"] >= r["min_side_floor_mm"], rid
        if "area_floor_m2" in r:
            assert r["area_m2"][0] >= r["area_floor_m2"], rid
    for p in ("fixed", "exit_enclosure"):
        orig = {r["id"]: r.get(p) for r in brief["rooms"]}
        assert all(final[k].get(p) == v for k, v in orig.items()), p
    assert tr["final_brief"]["links"] == brief["links"] and tr["final_brief"]["exits"] == brief["exits"]
    return tr, acts


def main(argv):
    ap = argparse.ArgumentParser()
    ap.add_argument("--time", type=float, default=60.0)
    ap.add_argument("--iters", type=int, default=12)
    a = ap.parse_args(argv[1:])
    trA, actsA = run("loop_A", a.time, a.iters)
    assert any(x["op"] == "set" and x["field"] == "light" for x in actsA), "loop_A should end up taking a light option"
    trT, actsT = run("loop_T", a.time, a.iters)
    assert any(x["op"] == "add_cut" and x["cut"]["basis"] == "model" for x in actsT), "loop_T should add a model cut"
    assert not any(x["op"] == "tighten_cut" for x in actsT), "loop_T needed a heuristic tightening"
    for tr_ in (trA, trT):
        oc = tr_["iterations"][-1].get("oracle") or {}
        assert oc.get("max_diff_mm", 1e9) < 1.0, oc
    print("e2e ok")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv))
