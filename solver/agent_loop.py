"""The agent loop: propose (CP-SAT) -> judge (Strata kernel) -> revise -> propose, with no human in between.

    python solver/agent_loop.py brief.json [--out-dir out/run] [--iters 10] [--time 60] [--reviser deterministic]

Contract of one iteration (everything lands in trace.json / trace.md):
  0. topology pre-check on the link graph (graph_precheck): errors stop the loop with the rooms named;
  1. solve the brief (warm-started from the last plan);
  2a. INFEASIBLE -> the minimal conflicting set of requirements (labelled minimal / not proved minimal) -> the
      reviser relaxes the lowest-priority category in it (locked ones, priority >= 9, never; floors never crossed)
      -> next iteration;
  2b. a plan -> the kernel -> PASS: certify (certificates + independent verifier) and stop;
      NOT PASSING -> kernel facts become constraints of the brief:
        travel over the limit in room r -> a cut "every corner of r within L of some exit" (straight-line distance
        never exceeds travel, so with the pass limit L it is NECESSARY for a pass and never cuts off a passing plan);
        the same room failing again -> the cut tightens by the detour the kernel measured (heuristic, labelled);
        failures the loop cannot turn into geometry (exit count, capacity, tenancy) stop it with the reason.
The reviser is pluggable (`Reviser.revise(state) -> list of patch ops`); the deterministic one reads its policy from
the brief, so the brief's author decides what may give first.
"""
from __future__ import annotations

import argparse
import copy
import hashlib
import json
import math
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(HERE.parent / "verify"))
import rooms_first as rf  # noqa: E402
from graph_precheck import precheck  # noqa: E402

DEFAULT_PRIORITY = {"zone": 1, "area": 3, "min_side": 4, "light": 6, "link": 9, "exit": 10, "pin": 10, "fill": 10, "cut": 10, "stack": 10}
LOCKED = 9
# least clear widths of egress components, mm (IBC 2021 1020.3 corridors, 1024.2 exit passageways; 44 in, and 36 in for
# corridors only where the occupant load served is under 50, which the solver does not know, so 44 in is not assumed for
# corridors): a floor the reviser never relaxes below, whatever the brief's own floor
EGRESS_WIDTH_FLOOR_MM = {"exit_passageway": 1118, "corridor": 914}


def prio(brief: dict, item: dict) -> int:
    pol = {**DEFAULT_PRIORITY, **brief.get("priorities", {})}
    base = pol.get(item.get("kind"), 10)
    room = next((r for r in brief["rooms"] if r["id"] == item.get("room")), None)
    if room is not None:
        base = room.get("priority", {}).get(item["kind"], base) if isinstance(room.get("priority"), dict) else base
    return base


class DeterministicReviser:
    """Relax the lowest-priority relaxable category of the conflict in one step (mode "category", the default: e.g.
    every zone at once, or every width in the conflict one notch toward its floor), or one item (mode "single")."""

    name = "deterministic"
    # S9: zones give only for the conflict's rooms (round 2, run1: one zone conflict deleted every zone of an 87-room
    # building and the next solve found nothing in 240 s); a brief may still ask for {"zone": "brief"} in relax_scope
    SCOPE: dict = {}

    def __init__(self, mode: str = "category"):
        assert mode in ("category", "single")
        self.mode = mode

    def relax_ops(self, brief: dict, item: dict) -> list[dict]:
        r = next((x for x in brief["rooms"] if x["id"] == item.get("room")), None)
        k = item.get("kind")
        if r is None:
            return []
        if k == "zone" and "zone" in r:
            return [{"op": "remove", "room": r["id"], "field": "zone", "why": "zones are rough guidance"}]
        if k == "area" and "area_m2" in r:
            # the range only widens toward the author's own bounds: down to area_floor_m2, up to area_ceiling_m2;
            # a side without one stays put (no floor = the author did not say the room may shrink)
            lo, hi = r["area_m2"]
            floor, ceil = r.get("area_floor_m2", lo), r.get("area_ceiling_m2", hi)
            nlo, nhi = max(floor, round(lo * 0.85, 2)), min(ceil, round(hi * 1.15, 2))
            if (nlo, nhi) != (lo, hi):
                return [{"op": "set", "room": r["id"], "field": "area_m2", "value": [nlo, nhi], "was": [lo, hi]}]
        if k == "min_side" and "min_side_mm" in r:
            # never below an egress width floor the kernel does not check (round S9: the loop "passed" a walk-up by
            # narrowing its exit passageway to 840 mm clear, which no geometry predicate catches)
            code = max([EGRESS_WIDTH_FLOOR_MM[x] for x in EGRESS_WIDTH_FLOOR_MM if r.get(x)] or [0])
            floor = max(r.get("min_side_floor_mm", 0), code)
            nv = max(floor, r["min_side_mm"] - 300)
            if nv < r["min_side_mm"]:
                return [{"op": "set", "room": r["id"], "field": "min_side_mm", "value": nv, "was": r["min_side_mm"]}]
        if k == "light" and r.get("light_options"):
            extra = [e for e in r["light_options"] if e not in r.get("light", [])]
            if extra:
                return [{"op": "set", "room": r["id"], "field": "light", "value": r.get("light", []) + extra[:1], "was": r.get("light", [])}]
        return []

    def revise(self, brief: dict, state: dict) -> list[dict]:
        if state.get("capacity"):
            c = state["capacity"]
            return [{"op": "add_fillers", "storey": c["storey"], "n": c["add_fillers"], "priority": 0,
                     "because": f"{c['storey'] or 'the plan'} is infeasible with {c['had']} leftover pieces and feasible with {c['had'] + c['add_fillers']}: capacity, not a requirement"}]
        return self.expand_stacks(brief, self._revise(brief, state))

    @staticmethod
    def expand_stacks(brief: dict, ops: list[dict]) -> list[dict]:
        """A relaxation reaches every stacked copy of its room, and every typical-floor twin (the same id after the storey
        prefix, holding the same value): relaxing L2's copy alone only moves the conflict to L3, then L4 (round 2, run3;
        S9 walk-up: three iterations for one decision)."""
        by_stack: dict = {}
        for r in brief["rooms"]:
            if r.get("stack"):
                by_stack.setdefault(r["stack"], []).append(r)
        out, seen = [], set()
        for o in ops:
            out.append(o)
            seen.add((o.get("room"), o.get("field")))
        def twins(r):
            # typical floors written out per storey: the same id after the storey prefix (L2_A_KIT, L3_A_KIT, ...)
            sid = r.get("storey")
            if not sid or not r["id"].startswith(f"{sid}_"):
                return []
            tail = r["id"][len(sid) + 1:]
            return [x for x in brief["rooms"] if x is not r and x.get("storey") and x["id"] == f"{x['storey']}_{tail}"]

        for o in ops:
            r = next((x for x in brief["rooms"] if x["id"] == o.get("room")), None)
            if r is None or o["op"] not in ("set", "remove"):
                continue
            partners = (by_stack.get(r["stack"], []) if r.get("stack") else []) + twins(r)
            for p in partners:
                if (p["id"], o["field"]) in seen or p.get(o["field"]) != r.get(o["field"]):
                    continue
                seen.add((p["id"], o["field"]))
                link = f"stacked with {r['id']} ({r['stack']})" if r.get("stack") and p.get("stack") == r["stack"] else f"typical-floor twin of {r['id']}"
                out.append({**o, "room": p["id"], "because": f"{link}: {o.get('because', '')}"})
        return out

    def _revise(self, brief: dict, state: dict) -> list[dict]:
        conflict = state["conflict"]
        probe = state.get("category_probe")
        if probe:
            # the conflict is not proved minimal; the categories that, dropped alone, restore feasibility are the real
            # candidates, so relax among them first
            narrowed = [it for it in conflict if it.get("kind") in probe]
            if narrowed:
                state = {**state, "conflict": narrowed}
        cands = sorted((prio(brief, it), i, it) for i, it in enumerate(state["conflict"]))
        for p, _, it in cands:
            if p >= LOCKED:
                continue
            if not self.relax_ops(brief, it):
                continue
            items = [it] if self.mode == "single" else self.category(brief, state, it["kind"], p)
            out = []
            for x in items:
                for o in self.relax_ops(brief, x):
                    o["because"] = x["text"]
                    o["priority"] = p
                    out.append(o)
            return out
        return []

    def category(self, brief: dict, state: dict, kind: str, p: int) -> list[dict]:
        """Every relaxable item of the lowest-priority category in the conflict. Zones are rough guidance and give
        brief-wide (every zone at once); sizes and daylight are room-specific, so only the conflict's own items give."""
        scope = {**self.SCOPE, **brief.get("relax_scope", {})}.get(kind, "conflict")
        if scope == "brief":
            pool = [{"kind": kind, "room": r["id"], "text": f"{r['id']} {kind} (category relaxed with the conflict's)"}
                    for r in brief["rooms"]]
            for it in state["conflict"]:  # keep the conflict's own wording for its items
                for x in pool:
                    if x["room"] == it.get("room") and it.get("kind") == kind:
                        x["text"] = it["text"]
        else:
            pool = list(state["conflict"])
        seen, out = set(), []
        for x in pool:
            if x.get("kind") == kind and x.get("room") not in seen and prio(brief, x) == p and self.relax_ops(brief, x):
                seen.add(x.get("room"))
                out.append(x)
        return out


def apply(brief: dict, ops: list[dict]) -> dict:
    b = copy.deepcopy(brief)
    for o in ops:
        if o["op"] in ("set", "remove"):
            r = next(x for x in b["rooms"] if x["id"] == o["room"])
            if o["op"] == "set":
                r[o["field"]] = o["value"]
            else:
                r.pop(o["field"], None)
        elif o["op"] == "add_fillers":
            b = rf.with_fillers(b, o["storey"], o["n"])
        elif o["op"] == "add_cut":
            b.setdefault("cuts", []).append(o["cut"])
        elif o["op"] == "tighten_cut":
            b["cuts"][o["index"]]["max_mm"] = o["value"]
            b["cuts"][o["index"]]["basis"] = "heuristic"
        else:
            raise ValueError(o)
    return b


def kernel_feedback(brief: dict, out: dict, history: dict) -> tuple[list[dict], list[str]]:
    """Turn the kernel's verdict into brief patches (cuts) or into reasons the loop must stop."""
    ibc = out.get("ibc") or {}
    exits = sorted({r["id"] for r in brief["rooms"] if r.get("exit_enclosure")} | {e["room"] for e in brief.get("exits", [])})
    ops, stops = [], []
    if out.get("diagnostics"):
        stops += [f"input diagnostic {d['code']} {d.get('door')}" for d in out["diagnostics"]]
    for rr in ibc.get("rooms", []):
        rid = rr["room"]
        if rr.get("travel") in ("fail", "undecided") and rr.get("limits", {}).get("travel_m"):
            lim_pass = rr["limits"]["travel_m"][0] * 1000.0
            cuts = brief.get("cuts", [])
            ix = next((i for i, c in enumerate(cuts) if c["room"] == rid and c["kind"] == "travel"), None)
            if ix is None:
                # S7: the kernel's own anchored-travel rule as a constraint (basis "model": sufficient for the kernel's
                # travel predicate on rectangular rooms; necessary straight-line bounds ride along)
                ops.append({"op": "add_cut", "cut": {"room": rid, "kind": "travel", "max_mm": lim_pass, "exits": exits, "basis": "model"},
                            "because": f"{rid} travel {rr.get('exit_access_travel_m')} m vs pass limit {lim_pass / 1000:.2f} m ({rr['travel']})"})
            else:
                # the straight-line bound held and travel still failed: tighten by the detour the kernel measured
                t = rr.get("exit_access_travel_m") or lim_pass / 1000 * 1.2
                ratio = min(0.95, (lim_pass / 1000) / t)
                ops.append({"op": "tighten_cut", "index": ix, "value": round(cuts[ix]["max_mm"] * ratio),
                            "because": f"{rid} still at {t} m with the cut; detour ratio {ratio:.3f} (heuristic)"})
    for s in ibc.get("storeys", []):
        for p, v in s.get("predicates", {}).items():
            if v in ("fail", "undecided") and p != "travel":
                why = [w for w in ibc.get("warnings", []) if f"storey {s['storey']} " in w and (p == "capacity" and "CLEAR_WIDTH_UNKNOWN" in w)]
                stops.append(f"{s['storey']} {p} {v}: not a geometric distance the loop can cut; revise the brief (topology, exits, widths, load)"
                             + (f" [{why[0].split(' (')[0]}]" if why else ""))
    return ops, stops


def oracle_check(doc: dict, out: dict) -> dict:
    """Independent travel (solver/travel_oracle.py, written apart from the kernel) for every room the kernel reports,
    from the plan alone; returns the largest |oracle - kernel| in mm. Valid for rectangular rooms at zero clearance."""
    from travel_oracle import anchored_travel

    V = doc["vertices"]
    worst, rows = 0.0, {}
    for st in doc["storeys"]:
        sub = _oracle_storey(V, st, out)
        rows.update(sub)
        worst = max([worst] + list(sub.values()))
    return {"max_diff_mm": round(worst, 3), "rooms": rows}


def _oracle_storey(V: dict, st: dict, out: dict) -> dict:
    from travel_oracle import anchored_travel

    loops = {r["id"]: [tuple(V[v]) for v in r["loop"]] for r in st["rooms"]}
    rect = {k: (min(x for x, _ in v), min(y for _, y in v), max(x for x, _ in v), max(y for _, y in v)) for k, v in loops.items()}
    links = [(d["rooms"][0], d["rooms"][1], tuple(V[d["a"]]), tuple(V[d["b"]]), False) for d in st["doors"]]
    for a, b in st.get("virtual", []):
        A, B = rect[a], rect[b]
        if A[2] == B[0] or A[0] == B[2]:
            x = A[2] if A[2] == B[0] else A[0]
            links.append((a, b, (x, max(A[1], B[1])), (x, min(A[3], B[3])), True))
        else:
            y = A[3] if A[3] == B[1] else A[1]
            links.append((a, b, (max(A[0], B[0]), y), (min(A[2], B[2]), y), True))
    enc = {r["id"] for r in st["rooms"] if r.get("exit_enclosure") or r.get("exit_passageway")}
    ten = {r["id"]: r.get("tenancy") for r in st["rooms"]}
    rows = {}
    for rr in (out.get("ibc") or {}).get("rooms", []):
        if rr.get("exit_access_travel_m") is None or rr["room"] not in loops:
            continue
        # the kernel's tenancy rule (IBC 1016.2): only the room's own tenancy and untagged rooms are walkable
        t0 = ten.get(rr["room"])
        okr = lambda r: r == "OUT" or r in enc or ten.get(r) in (None, t0)
        mine = [lk for lk in links if okr(lk[0]) and okr(lk[1])]
        t = anchored_travel(mine, enc, rr["room"], loops[rr["room"]])
        rows[rr["room"]] = round(abs(t - rr["exit_access_travel_m"] * 1000), 3)
    return rows


def digest(brief: dict) -> str:
    return hashlib.sha256(json.dumps(brief, sort_keys=True).encode()).hexdigest()[:12]


def loop(brief: dict, out_dir: Path, iters: int, seconds: float, reviser) -> dict:
    out_dir.mkdir(parents=True, exist_ok=True)
    trace = {"reviser": reviser.name, "iterations": [], "result": None}
    hint = None
    history: dict = {}
    t_all = time.time()
    for it in range(1, iters + 1):
        rec = {"iter": it, "brief": digest(brief)}
        probs = precheck(brief)
        rec["precheck"] = [p for p in probs if p.get("severity") != "warning"]
        if rec["precheck"]:
            rec["stop"] = "topology: " + "; ".join(p["message"] for p in rec["precheck"])
            trace["iterations"].append(rec)
            trace["result"] = "stopped: topology"
            break
        res = rf.step(brief, seconds, out_dir / f"it{it:02d}", hint=hint, rank=lambda mt, b=brief: prio(b, mt))
        rec.update(status=res["status"], solve_s=res["solve_s"])
        if "capacity" in res:
            rec["capacity"] = res["capacity"]
            rec["conflict_s"] = res.get("conflict_s")
            ops = reviser.revise(brief, res)
            rec["actions"] = ops
            trace["iterations"].append(rec)
            brief = apply(brief, ops)
            continue
        if "conflict" in res:
            rec["conflict"] = [c["text"] for c in res["conflict"]]
            rec["conflict_storey"] = res.get("conflict_storey")
            rec["conflict_minimal"] = res.get("conflict_minimal")
            rec["conflict_s"] = res.get("conflict_s")
            rec["conflict_unproved"] = res.get("conflict_unproved")
            rec["category_probe"] = res.get("category_probe")
            ops = reviser.revise(brief, res)
            rec["actions"] = ops
            trace["iterations"].append(rec)
            if not ops:
                trace["result"] = "stopped: every requirement in the conflict is locked or at its floor"
                break
            brief = apply(brief, ops)
            continue
        if "out" not in res:
            rec["stop"] = f"solver gave no plan ({res['status']})"
            trace["iterations"].append(rec)
            trace["result"] = "stopped: no plan in time"
            break
        out = res["out"]
        if "error" in out:
            rec["stop"] = f"kernel rejected the plan: {out['error']}"
            trace["iterations"].append(rec)
            trace["result"] = "stopped: kernel input error"
            break
        hint = res["rect"]
        ibc = out.get("ibc") or {}
        rec["kernel"] = {"pass": ibc.get("pass"), "failing": ibc.get("failing_codes"),
                         "predicates": {s["storey"]: s["predicates"] for s in ibc.get("storeys", [])}}
        if ibc.get("pass"):
            # certify: certificates + the independent verifier against the kernel's own input
            cert = rf.run_kernel({**res["doc"], "certificates": True}, out_dir / f"it{it:02d}" / "certified.building.json")
            import check_certificate

            ok, logs = check_certificate.verify_document(cert, raw_input={**res["doc"], "certificates": True})
            rec["certified"] = {"verified": ok, "log": logs}
            rec["oracle"] = oracle_check(res["doc"], out)
            rec["absorbed"] = res.get("absorbed", [])
            trace["iterations"].append(rec)
            trace["result"] = "PASS, certified" if ok else "PASS, certificate REJECTED"
            (out_dir / "final.building.json").write_text(json.dumps(res["doc"], indent=1), encoding="utf-8")
            (out_dir / "final.brief.json").write_text(json.dumps(brief, indent=1), encoding="utf-8")
            break
        ops, stops = kernel_feedback(brief, out, history)
        rec["actions"] = ops
        if stops and not ops:
            rec["stop"] = "; ".join(stops)
            trace["iterations"].append(rec)
            trace["result"] = "stopped: kernel failure the loop cannot repair"
            break
        rec["deferred"] = stops
        trace["iterations"].append(rec)
        brief = apply(brief, ops)
    else:
        trace["result"] = trace["result"] or f"stopped: {iters} iterations"
    trace["result"] = trace["result"] or "stopped"
    trace["total_s"] = round(time.time() - t_all, 1)
    trace["final_brief"] = brief
    (out_dir / "trace.json").write_text(json.dumps(trace, indent=1, default=str), encoding="utf-8")
    (out_dir / "trace.md").write_text(render(trace), encoding="utf-8")
    return trace


def render(trace: dict) -> str:
    L = [f"# Agent loop trace ({trace['reviser']} reviser)", "", f"**Result:** {trace['result']} in {trace['total_s']} s", ""]
    for r in trace["iterations"]:
        L.append(f"## Iteration {r['iter']} (brief {r['brief']})")
        if r.get("status"):
            L.append(f"- solver: {r['status']} in {r['solve_s']} s")
        if r.get("conflict"):
            L.append(f"- conflict ({'proved minimal' if r.get('conflict_minimal') else 'NOT proved minimal'}, {r.get('conflict_s')} s):")
        unp = set(r.get("conflict_unproved") or [])
        if r.get("capacity"):
            c = r["capacity"]
            L.append(f"- capacity: {c['storey'] or 'the plan'} infeasible with {c['had']} leftover pieces, feasible with {c['had'] + c['add_fillers']} ({r.get('conflict_s')} s): fillers added, no requirement relaxed")
        if r.get("category_probe") is not None:
            L.append(f"- category probe (dropped alone, makes it feasible): {', '.join(r['category_probe']) or 'none'}")
        if r.get("conflict_storey"):
            L.append(f"  - the conflict is on {r['conflict_storey']} alone (that storey is infeasible by itself)")
        for c in r.get("conflict", []):
            L.append(f"  - {c}{' (not proved necessary)' if c in unp else ''}")
        if r.get("kernel"):
            k = r["kernel"]
            L.append(f"- kernel: {'PASS' if k['pass'] else 'not passing ' + ', '.join(k['failing'] or [])}")
        for a in r.get("actions", []):
            what = {"set": lambda o: f"set {o['room']}.{o['field']} {o.get('was')} -> {o['value']}",
                    "remove": lambda o: f"remove {o['room']}.{o['field']}",
                    "add_cut": lambda o: f"add cut: {o['cut']['room']} within {o['cut']['max_mm'] / 1000:.2f} m of an exit ({o['cut']['basis']}{': the kernel rule, exactly' if o['cut']['basis'] == 'model' else ''})",
                    "tighten_cut": lambda o: f"tighten cut {o['index']} to {o['value'] / 1000:.2f} m (heuristic)"}[a["op"]](a)
            L.append(f"- action: {what} (because: {a.get('because')}{', priority ' + str(a['priority']) if 'priority' in a else ''})")
        if r.get("certified"):
            L.append(f"- certificates: {'verified' if r['certified']['verified'] else 'REJECTED'}")
        if r.get("oracle"):
            L.append(f"- independent travel oracle vs kernel: max difference {r['oracle']['max_diff_mm']} mm over {len(r['oracle']['rooms'])} rooms")
        if r.get("absorbed"):
            L.append(f"- leftover folded into rooms: {', '.join(f'{f} -> {t}' for f, t in r['absorbed'])}")
        if r.get("stop"):
            L.append(f"- stop: {r['stop']}")
        L.append("")
    return "\n".join(L)


def main(argv):
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("brief")
    ap.add_argument("--out-dir")
    ap.add_argument("--iters", type=int, default=10)
    ap.add_argument("--time", type=float, default=60.0)
    ap.add_argument("--reviser", default="deterministic", choices=["deterministic"])
    a = ap.parse_args(argv[1:])
    brief = json.loads(Path(a.brief).read_text(encoding="utf-8"))
    od = Path(a.out_dir or (HERE / "out" / ("loop_" + Path(a.brief).stem)))
    tr = loop(brief, od, a.iters, a.time, DeterministicReviser())
    print(render(tr))
    return 0 if tr["result"].startswith("PASS, certified") else 1


if __name__ == "__main__":
    raise SystemExit(main(sys.argv))
