"""Reusable CLI for the local Nanbeige4.3-3B B=4 DFlash 2 Stigmergic Blackboard Swarm.

Spawns `llama-server.exe` with DFlash 2 speculative decoding (n_max=7), 4 concurrent slots
(-np 4), q8_0 KV cache, and --no-reasoning-preserve. Each wave runs 4 parallel workers
(Wave 0: 4 clean-room explorers; Wave 1+: 75% clean-room explorers + 25% leader repair
optimizer; Auto-Forget on plateau). Reasoning traces are discarded after every wave and
NEVER written to the blackboard. Strict try/finally teardown guarantees 0 MiB model VRAM
remains after completion, error, or cancellation.

Usage:
    python tools/nanbeige_swarm.py --tasks tasks.json --out results.json
    python tools/nanbeige_swarm.py --tasks tasks.json --out results.json --max-waves 3 --think-budget 2200 --max-tokens 5400

Input tasks.json schema:
    [
      {
        "id": "P1_name",
        "func_name": "my_func",
        "spec": "Complete specification prompt...",
        "public_tests": "# 1. test one\\nassert my_func(...) == ...\\n# 2. ...",
        "hidden_tests": "# H1. hidden one\\nassert my_func(...) == ..."
      }
    ]
"""
from __future__ import annotations

import argparse
import ast
import hashlib
import json
import os
import re
import subprocess
import sys
import tempfile
import textwrap
import time
import urllib.request
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

BIN_SERVER = Path(os.environ.get("STRATA_LLAMA_SERVER", r"D:\llama.cpp-basinkv\build-cuda\bin\llama-server.exe"))
TARGET_GGUF = Path(os.environ.get("STRATA_NANBEIGE_GGUF", r"D:\models\Nanbeige4.3-3B-GGUF\Nanbeige4.3-3B-Q4_K_M.gguf"))
DRAFT_GGUF = Path(os.environ.get("STRATA_NANBEIGE_DRAFT", r"D:\models\Nanbeige4.3-3B-GGUF\Nanbeige4.3-3B-Dflash2-Q4_K_M.gguf"))
SERVER_ENV = {
    "LLAMA_FATTN_GQA6_NCOLS2": "2",
    "LLAMA_NANBEIGE_LOOPCD_ALPHA": "0",
}


def kill_tree(proc: subprocess.Popen) -> None:
    try:
        subprocess.run(["taskkill", "/F", "/T", "/PID", str(proc.pid)], capture_output=True, timeout=10)
    except Exception:
        try:
            proc.kill()
        except Exception:
            pass
    try:
        proc.wait(timeout=5)
    except Exception:
        pass


def get_vram_mib() -> int | None:
    try:
        out = subprocess.check_output(
            ["nvidia-smi", "--query-gpu=memory.used", "--format=csv,noheader,nounits"],
            text=True,
            timeout=5,
        ).strip()
        return int(out.splitlines()[0].strip())
    except Exception:
        return None


def start_server(port: int, slots: int, ctx_total: int, log_path: Path):
    if not BIN_SERVER.is_file():
        raise FileNotFoundError(f"Missing llama-server: {BIN_SERVER}")
    if not TARGET_GGUF.is_file() or not DRAFT_GGUF.is_file():
        raise FileNotFoundError(f"Missing Nanbeige GGUFs: {TARGET_GGUF} / {DRAFT_GGUF}")
    cmd = [
        str(BIN_SERVER),
        "-m", str(TARGET_GGUF),
        "-md", str(DRAFT_GGUF),
        "--spec-type", "draft-dflash2",
        "--spec-draft-n-max", "7",
        "--spec-draft-ngl", "99",
        "-ngl", "99",
        "-fa", "on",
        "-kvu",
        "-ctk", "q8_0",
        "-ctv", "q8_0",
        "-np", str(slots),
        "-c", str(ctx_total),
        "-b", "2048",
        "-ub", "1024",
        "--cache-prompt",
        "--cache-reuse", "0",
        "--cache-ram", "0",
        "--no-reasoning-preserve",
        "--jinja",
        "--host", "127.0.0.1",
        "--port", str(port),
    ]
    env = os.environ.copy()
    env.update(SERVER_ENV)
    fh = open(log_path, "w", encoding="utf-8", errors="replace")
    proc = subprocess.Popen(cmd, env=env, stdout=fh, stderr=subprocess.STDOUT)
    t0 = time.time()
    while time.time() - t0 < 60:
        if proc.poll() is not None:
            fh.close()
            raise RuntimeError(f"llama-server exited early with code {proc.returncode}")
        try:
            with urllib.request.urlopen(f"http://127.0.0.1:{port}/health", timeout=2) as r:
                if r.status == 200:
                    return proc, fh
        except Exception:
            pass
        time.sleep(0.4)
    kill_tree(proc)
    fh.close()
    raise RuntimeError("llama-server health timeout")


def chat_call(port: int, prompt_text: str, temp: float, seed: int, think_budget: int, max_tokens: int) -> dict:
    body = {
        "messages": [{"role": "user", "content": prompt_text}],
        "max_tokens": max_tokens,
        "temperature": temp,
        "top_p": 0.95 if temp > 0 else 1.0,
        "top_k": 40 if temp > 0 else 1,
        "seed": seed,
        "cache_prompt": True,
        "chat_template_kwargs": {"enable_thinking": True},
        "reasoning_budget_tokens": think_budget,
        "reasoning_budget_message": "",
    }
    req = urllib.request.Request(
        f"http://127.0.0.1:{port}/v1/chat/completions",
        data=json.dumps(body).encode("utf-8"),
        headers={"Content-Type": "application/json"},
    )
    t0 = time.perf_counter()
    with urllib.request.urlopen(req, timeout=180) as resp:
        d = json.loads(resp.read().decode("utf-8"))
    tm = d.get("timings", {})
    msg = d["choices"][0]["message"]
    return {
        "wall_s": round(time.perf_counter() - t0, 2),
        "content": msg.get("content", ""),
        "gen_n": tm.get("predicted_n") or 0,
        "tok_s": round(tm.get("predicted_per_second") or 0, 1),
    }


def extract_python_block(text: str, func_name: str) -> str | None:
    blocks = re.findall(r"```(?:python)?\s*\n(.*?)```", text, flags=re.S | re.I)
    for b in reversed(blocks):
        if f"def {func_name}" in b:
            try:
                ast.parse(b)
                return b.strip()
            except SyntaxError:
                continue
    return None


def ast_hash(code: str) -> str:
    return hashlib.sha1(ast.dump(ast.parse(code)).encode("utf-8")).hexdigest()[:12]


def run_test_blocks(code: str, test_script: str, timeout_s: float = 5.0) -> dict:
    blocks, preamble, cur_name, cur_lines = [], [], "preamble", []
    for ln in test_script.splitlines():
        if re.match(r"^#\s+(?:[0-9]+\.|H[0-9]+\.)", ln.strip()):
            if cur_name == "preamble":
                preamble = cur_lines
            elif cur_lines:
                blocks.append((cur_name, "\n".join(cur_lines)))
            cur_name = ln.strip().lstrip("# ").strip()
            cur_lines = [ln]
        else:
            cur_lines.append(ln)
    if cur_lines:
        if cur_name == "preamble":
            preamble = cur_lines
        else:
            blocks.append((cur_name, "\n".join(cur_lines)))

    harness = "import json\n" + code + "\n\n" + "\n".join(preamble) + "\n\n_results = []\n"
    for bname, bsrc in blocks:
        indented = textwrap.indent(bsrc, "    ")
        harness += (
            f"try:\n{indented}\n"
            f"    _results.append({{'name': {bname!r}, 'ok': True}})\n"
            f"except Exception as _e:\n"
            f"    _results.append({{'name': {bname!r}, 'ok': False, 'err': f'{{type(_e).__name__}}: {{_e}}'}})\n"
        )
    harness += "print('__SWARM_JSON__' + json.dumps(_results))\n"

    with tempfile.NamedTemporaryFile("w", suffix=".py", delete=False, encoding="utf-8") as tf:
        tf.write(harness)
        tpath = tf.name
    try:
        proc = subprocess.run([sys.executable, "-B", tpath], capture_output=True, text=True, timeout=timeout_s)
        for line in proc.stdout.splitlines()[::-1]:
            if line.startswith("__SWARM_JSON__"):
                items = json.loads(line[len("__SWARM_JSON__"):])
                passed = sum(1 for x in items if x["ok"])
                fails = [x for x in items if not x["ok"]]
                return {"passed": passed, "total": len(items), "first_fail": fails[0] if fails else None, "fails": fails}
        err = (proc.stderr or proc.stdout or f"exit {proc.returncode}")[-400:]
        return {"passed": 0, "total": len(blocks), "first_fail": {"name": "runtime", "err": err}, "fails": [{"name": "runtime", "err": err}]}
    except subprocess.TimeoutExpired:
        return {"passed": 0, "total": len(blocks), "first_fail": {"name": "timeout", "err": f">{timeout_s}s"}, "fails": [{"name": "timeout", "err": f">{timeout_s}s"}]}
    finally:
        try:
            os.remove(tpath)
        except OSError:
            pass


class StigmergicBlackboard:
    def __init__(self) -> None:
        self.leader: dict | None = None
        self.evicted_count = 0
        self.seen_hashes: set[str] = set()
        self.plateau_waves = 0

    def ingest_wave(self, cands: list[dict]) -> bool:
        improved = False
        prev = self.leader["pub_passed"] if self.leader else -1
        for c in cands:
            if not c["code"]:
                self.evicted_count += 1
                continue
            h = ast_hash(c["code"])
            if h in self.seen_hashes:
                self.evicted_count += 1
                continue
            self.seen_hashes.add(h)
            if c["pub_passed"] > prev:
                if self.leader is not None:
                    self.evicted_count += 1
                self.leader = {
                    "hash": h,
                    "code": c["code"],
                    "pub_passed": c["pub_passed"],
                    "pub_total": c["pub_total"],
                    "first_fail": c["first_fail"],
                }
                prev = c["pub_passed"]
                improved = True
            else:
                self.evicted_count += 1
        self.plateau_waves = 0 if improved else (self.plateau_waves + 1)
        return improved

    def clean_room_hint(self) -> str:
        if not self.leader or not self.leader["first_fail"]:
            return ""
        f_json = json.dumps(self.leader["first_fail"], ensure_ascii=True)[:450]
        return (
            f"\n\n[Blackboard verified pitfall — prior attempts passed {self.leader['pub_passed']}/{self.leader['pub_total']} "
            f"but failed on: {f_json}. Write a clean implementation from scratch handling this exact edge case.]"
        )

    def optimizer_prompt(self, base_spec: str) -> str:
        if not self.leader:
            return base_spec
        f_json = json.dumps(self.leader["first_fail"], ensure_ascii=True)[:550]
        return (
            f"{base_spec}\n\n"
            f"[Blackboard leader: passed {self.leader['pub_passed']}/{self.leader['pub_total']} public tests]\n"
            f"```python\n{self.leader['code']}\n```\n\n"
            f"First failing public test: {f_json}\n\n"
            f"Fix the root bug cleanly without hardcoding. Output ONLY one ```python``` block."
        )


def _temp_ladder(n: int, lo: float, hi: float) -> list[float]:
    if n <= 1:
        return [lo]
    return [round(lo + (hi - lo) * i / (n - 1), 2) for i in range(n)]


def solve_task(task: dict, port: int, slots: int, max_waves: int, think_budget: int, max_tokens: int, seed_base: int) -> dict:
    tid = task["id"]
    base_spec = task["spec"]
    board = StigmergicBlackboard()
    waves = []
    t_all = time.perf_counter()

    for wave in range(max_waves):
        auto_forget = (wave > 0 and board.plateau_waves >= 1)
        if wave == 0:
            prompts = [base_spec] * slots
            temps = _temp_ladder(slots, 0.0, 1.0)
        elif auto_forget:
            hint = board.clean_room_hint()
            prompts = [base_spec + hint] * slots
            temps = _temp_ladder(slots, 0.2, 1.0)
        else:
            hint = board.clean_room_hint()
            n_exp = max(1, slots - 1)
            prompts = [base_spec + hint] * n_exp + [board.optimizer_prompt(base_spec)]
            temps = _temp_ladder(n_exp, 0.3, 0.95) + [0.0]

        t0 = time.perf_counter()
        with ThreadPoolExecutor(max_workers=slots) as ex:
            outs = list(
                ex.map(
                    lambda i: chat_call(port, prompts[i], temps[i], seed_base + wave * 100 + i, think_budget, max_tokens),
                    range(slots),
                )
            )
        wall = round(time.perf_counter() - t0, 2)

        evals = []
        for o in outs:
            code = extract_python_block(o["content"], task["func_name"])
            if not code:
                evals.append({"code": None, "pub_passed": 0, "pub_total": 0, "first_fail": {"name": "no_valid_block", "err": f"gen_n={o['gen_n']}"}})
            else:
                res = run_test_blocks(code, task["public_tests"], timeout_s=5.0)
                evals.append({"code": code, "pub_passed": res["passed"], "pub_total": res["total"], "first_fail": res["first_fail"]})

        improved = board.ingest_wave(evals)
        lpub = board.leader["pub_passed"] if board.leader else 0
        ltot = board.leader["pub_total"] if board.leader else max((e["pub_total"] for e in evals), default=0)
        ff = board.leader["first_fail"] if board.leader else evals[0]["first_fail"]
        waves.append({
            "wave": wave,
            "mode": "FORGET" if auto_forget else ("75/25" if wave > 0 else "INIT"),
            "wall_s": wall,
            "slot_tps": [o["tok_s"] for o in outs],
            "slot_toks": [o["gen_n"] for o in outs],
            "slot_pub": [e["pub_passed"] for e in evals],
            "leader_pub": lpub,
            "pub_total": ltot,
            "improved": improved,
            "evicted_total": board.evicted_count,
        })
        print(
            f"[{tid}] W{wave} {waves[-1]['mode']:6s} wall={wall:5.1f}s pub={lpub}/{ltot} "
            f"slots={[e['pub_passed'] for e in evals]} toks={[o['gen_n'] for o in outs]} "
            f"tps={[o['tok_s'] for o in outs]} fail={str(ff)[:90]}",
            flush=True,
        )
        if ltot > 0 and lpub == ltot:
            break

    hid = (
        run_test_blocks(board.leader["code"], task["hidden_tests"], timeout_s=6.0)
        if (board.leader and board.leader["code"] and task.get("hidden_tests"))
        else {"passed": 0, "total": 0, "first_fail": None, "fails": []}
    )
    total_wall = round(time.perf_counter() - t_all, 2)
    print(
        f"[{tid}] FINAL pub={board.leader['pub_passed'] if board.leader else 0}/{board.leader['pub_total'] if board.leader else 0} "
        f"hid={hid['passed']}/{hid['total']} wall={total_wall}s hid_fail={hid['first_fail']}\n",
        flush=True,
    )
    return {
        "id": tid,
        "func_name": task["func_name"],
        "pub_passed": board.leader["pub_passed"] if board.leader else 0,
        "pub_total": board.leader["pub_total"] if board.leader else 0,
        "hid_passed": hid["passed"],
        "hid_total": hid["total"],
        "hid_fails": hid.get("fails", []),
        "total_wall_s": total_wall,
        "waves": waves,
        "evicted_total": board.evicted_count,
        "code": board.leader["code"] if board.leader else None,
    }


def main() -> None:
    ap = argparse.ArgumentParser(description="Nanbeige4.3-3B B=5 DFlash 2 Stigmergic Blackboard Swarm")
    ap.add_argument("--tasks", required=True, help="Path to JSON array of task specs")
    ap.add_argument("--out", required=True, help="Output JSON results path")
    ap.add_argument("--slots", type=int, default=5, help="Parallel server slots -np (default 5; fits 12 GB RTX 4080 at ~8.2 GiB)")
    ap.add_argument("--max-waves", type=int, default=3)
    ap.add_argument("--think-budget", type=int, default=2200)
    ap.add_argument("--max-tokens", type=int, default=5400)
    ap.add_argument("--port", type=int, default=8098)
    ap.add_argument("--ctx-total", type=int, default=32768, help="Total KV context across slots (default 32768 = ~6.5k/slot at B=5)")
    ap.add_argument("--seed", type=int, default=61000)
    args = ap.parse_args()

    tasks = json.loads(Path(args.tasks).read_text(encoding="utf-8"))
    out_path = Path(args.out)
    out_path.parent.mkdir(parents=True, exist_ok=True)
    log_path = out_path.with_suffix(".server.log")

    proc, fh = start_server(args.port, args.slots, args.ctx_total, log_path)
    results = {"tasks": [], "slots": args.slots, "peak_vram_mib": None, "post_vram_mib": None}
    peak = get_vram_mib() or 0
    try:
        for i, task in enumerate(tasks):
            results["tasks"].append(
                solve_task(task, args.port, args.slots, args.max_waves, args.think_budget, args.max_tokens, args.seed + i * 1000)
            )
            v = get_vram_mib()
            if v and v > peak:
                peak = v
    finally:
        kill_tree(proc)
        fh.close()
        time.sleep(1.0)

    results["peak_vram_mib"] = peak
    results["post_vram_mib"] = get_vram_mib()
    out_path.write_text(json.dumps(results, indent=2), encoding="utf-8")
    print(f"DONE | Peak VRAM: {peak} MiB | Post VRAM: {results['post_vram_mib']} MiB | Saved {out_path}", flush=True)


if __name__ == "__main__":
    main()
