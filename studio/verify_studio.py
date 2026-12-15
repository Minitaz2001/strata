"""Verify studio/Strata-Studio.html end to end, with no node_modules and no server.

    python studio/verify_studio.py                 # staleness + Node WASM harness + headless Edge self-test
    python studio/verify_studio.py --shots DIR     # also save 1600x1000 screenshots of every view mode

1. Staleness: the embedded wasm is byte-identical to the stripped target/ release build and the embedded
   fixtures equal fixtures/*.json (so the page is never an old kernel).
2. Node (built-in WebAssembly only): extract the base64 kernel from the HTML, instantiate it with an empty
   import object, compile every fixture with `"scene": true`, check homology, both egress clearances,
   scene/2LSB consistency, and run diff/1 (self PASS, closed exits BLOCKED LOST_EXTERIOR).
3. Headless Edge (if installed): load the page with ?selftest=1, which drives the real UI code through every
   preset, view mode, clearance, door closure, re-fragmentation and split scenario, then read the verdict
   from the dumped DOM.
"""
from __future__ import annotations

import argparse
import base64
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
HTML = ROOT / "studio" / "Strata-Studio.html"
sys.path.insert(0, str(ROOT / "studio"))
from build_studio import FIXTURES, WASM, strip_custom_sections  # noqa: E402

EXPECT_BETA = {"courtyard_tower": [1, 0, 0, 0], "atrium_ring": [1, 0, 1, 0], "three_storey_ring": [1, 1, 0, 0],
               "brooklyn_walkup": [1, 0, 0, 0], "studio": [1, 0, 0, 0], "duplex": [1, 0, 0, 0]}

NODE_HARNESS = r"""
import fs from "node:fs";
const html = fs.readFileSync(process.argv[2], "utf8");
const grab = (id) => html.match(new RegExp(`<script type="[^"]+" id="${id}">([\\s\\S]*?)</script>`))[1];
const bin = Buffer.from(grab("strata-wasm").trim(), "base64");
const fixtures = JSON.parse(grab("strata-fixtures"));
const mod = await WebAssembly.compile(bin);
const { exports: K } = await WebAssembly.instantiate(mod, {});
const enc = new TextEncoder(), dec = new TextDecoder();
function evaluate(doc) {
  const b = enc.encode(JSON.stringify(doc));
  const p = K.input_buf(b.length);
  new Uint8Array(K.memory.buffer, p, b.length).set(b);
  const t0 = performance.now();
  const n = K.evaluate(b.length, 0);
  const ms = performance.now() - t0;
  const o = K.output();
  return [JSON.parse(dec.decode(new Uint8Array(K.memory.buffer, o, n))), ms];
}
const compact = (o) => o.storeys ? { storeys: o.storeys.map((s) => ({ id: s.id, walls: s.walls, rooms: s.rooms, doors: s.doors })), building_hops: o.building_hops } : { walls: o.walls, rooms: o.rooms, doors: o.doors };
const res = { imports: WebAssembly.Module.imports(mod).length, exports: WebAssembly.Module.exports(mod).map((e) => e.name), fixtures: {} };
// Test dynamic alloc/dealloc + input_buf > 1 MiB (1.2 MiB padded JSON)
const bigPtr = K.alloc(1300000);
K.dealloc(bigPtr, 1300000);
const bigDoc = structuredClone(fixtures.duplex);
bigDoc._pad = "x".repeat(1200000);
const [bigOut] = evaluate(bigDoc);
res.large_input_ok = !bigOut.error && bigOut.homology.closed_complex.betti.join(",") === "1,0,0,0";
for (const [key, doc] of Object.entries(fixtures)) {
  const d = structuredClone(doc); d.scene = true;
  if (d.schema === "building/1") { d.certificates = true; d.ifcx = true; }
  const [o, ms] = evaluate(d);
  const r = { ms: Math.round(ms), error: o.error || null };
  if (!o.error) {
    const h = o.global_homology ? o.global_homology.closed_complex : o.homology.closed_complex;
    r.beta = h.betti; r.scene = o.scene.kind;
    if (o.scene.kind === "building") {
      r.egress = Object.fromEntries(Object.entries(o.scene.egress).map(([c, e]) => [c, [e.max_building_travel_m, e.unreachable_rooms.length]]));
      // slab pieces reproduce the 2LSB interface areas exactly (same BigRat strings)
      const key2 = (x) => `${x.lower}|${x.upper}|${x.area_mm2_rat.join("/")}`;
      r.slabs_exact = o.scene.slabs.every((sl, k) => JSON.stringify(sl.pieces.map(key2).sort()) === JSON.stringify(o.slabs_2lsb[k].interfaces.map(key2).sort()));
      r.has_cont = Boolean(o.certificates && o.certificates.building_egress && o.certificates.building_egress.continuous_claims && o.certificates.building_egress.continuous_claims.length > 0);
      const d305 = structuredClone(doc); d305.certificates = true; d305.egress = { clearance_mm: 305 };
      const [o305] = evaluate(d305);
      r.has_cont_305 = Boolean(o305.certificates && o305.certificates.building_egress && o305.certificates.building_egress.continuous_claims && o305.certificates.building_egress.continuous_claims.length > 0);
      r.ifcx_ok = Boolean(o.ifcx && o.ifcx.schema === "ifcx/1" && o.ifcx.data.length > 0);
      if (key === "brooklyn_walkup") r.sep_pass = Boolean(o.separations && o.separations.pass);
    }
    if (o.scene.kind !== "boxes") {
      const [self] = evaluate({ schema: "diff/1", rev_a: compact(o), rev_b: compact(o) });
      const closed = structuredClone(doc);
      const keep = (ds) => (ds || []).filter((x) => !x.rooms.includes("OUT"));
      if (closed.storeys) closed.storeys.forEach((s) => (s.doors = keep(s.doors))); else closed.doors = keep(closed.doors);
      const [oc] = evaluate(closed);
      const [g] = evaluate({ schema: "diff/1", rev_a: compact(o), rev_b: compact(oc) });
      r.diff_self = self.issue_gate_blocked; r.diff_closed = g.blocked_codes;
    }
  }
  res.fixtures[key] = r;
}
console.log(JSON.stringify(res));
"""


def find_edge() -> str | None:
    for p in [os.environ.get("STRATA_EDGE", ""),
              r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
              r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
              shutil.which("msedge") or "", shutil.which("microsoft-edge") or ""]:
        if p and Path(p).is_file():
            return p
    return None


def edge_run(edge: str, args: list[str], timeout: int = 180) -> subprocess.CompletedProcess:
    profile = tempfile.mkdtemp(prefix="strata-edge-")
    try:
        cmd = [edge, "--headless=new", "--disable-gpu", "--no-first-run", "--no-default-browser-check",
               f"--user-data-dir={profile}", *args]
        return subprocess.run(cmd, capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=timeout)
    finally:
        shutil.rmtree(profile, ignore_errors=True)


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--shots", help="directory for headless Edge screenshots of every view mode")
    args = ap.parse_args()
    html = HTML.read_text(encoding="utf-8")
    ok = True

    # 1. staleness
    grab = lambda i: re.search(rf'<script type="[^"]+" id="{i}">(.*?)</script>', html, re.S).group(1)
    wasm = base64.b64decode(grab("strata-wasm").strip())
    meta = json.loads(grab("strata-meta"))
    fx = json.loads(grab("strata-fixtures").replace("<\\/", "</"))
    assert hashlib.sha256(wasm).hexdigest() == meta["wasm_sha256"], "meta sha mismatch"
    if WASM.is_file():
        fresh = strip_custom_sections(WASM.read_bytes())
        assert fresh == wasm, "embedded wasm is stale: run python studio/build_studio.py"
    for k in FIXTURES:
        assert fx[k] == json.loads((ROOT / "fixtures" / f"{k}.json").read_text(encoding="utf-8")), f"fixture {k} stale"
    assert not re.search(r'<(script|link)[^>]+(src|href)="https?:', html), "external resource reference"
    print(f"OK 1: embedded wasm == target build (sha256 {meta['wasm_sha256'][:16]}, {len(wasm):,} B), {len(FIXTURES)} fixtures current, no external URLs")

    # 2. Node harness
    node = shutil.which("node")
    if node:
        with tempfile.NamedTemporaryFile("w", suffix=".mjs", delete=False, encoding="utf-8") as tf:
            tf.write(NODE_HARNESS)
        try:
            out = subprocess.run([node, tf.name, str(HTML)], capture_output=True, text=True, timeout=300)
        finally:
            os.unlink(tf.name)
        if out.returncode != 0:
            print(out.stderr[-2000:])
            raise SystemExit("node harness failed")
        res = json.loads(out.stdout)
        assert res["imports"] == 0 and {"memory", "input", "input_buf", "alloc", "dealloc", "evaluate", "output"} <= set(res["exports"]), res
        assert res["large_input_ok"] is True, "dynamic >1 MiB WASM input test failed"
        for k, r in res["fixtures"].items():
            assert r["error"] is None, (k, r)
            assert r["beta"] == EXPECT_BETA[k], (k, r["beta"])
            if r["scene"] == "building":
                exp_unreach = 1 if k == "brooklyn_walkup" else 0
                assert set(r["egress"]) == {"0", "305"} and all(v[1] == exp_unreach for v in r["egress"].values()), (k, r)
                assert r["slabs_exact"] is True and r["has_cont"] is True and r["has_cont_305"] is True and r["ifcx_ok"] is True, (k, r)
                if k == "brooklyn_walkup":
                    assert r["sep_pass"] is True, (k, r)
            if r["scene"] != "boxes":
                assert r["diff_self"] is False and r["diff_closed"] == ["LOST_EXTERIOR"], (k, r)
        ms = {k: r["ms"] for k, r in res["fixtures"].items()}
        print(f"OK 2: Node instantiates the embedded kernel (0 imports), compiles all {len(FIXTURES)} fixtures with scene+certs+ifcx {ms} ms, diff/1 PASS/BLOCKED as expected")
    else:
        print("SKIP 2: node not on PATH")

    # 3. headless Edge self-test through the real UI code
    edge = find_edge()
    if edge:
        url = HTML.resolve().as_uri()
        out = edge_run(edge, ["--virtual-time-budget=60000", "--dump-dom", url + "?selftest=1"])
        m = re.search(r'<pre id="selftest"[^>]*>(.*?)</pre>', out.stdout, re.S)
        if not m:
            print(out.stderr[-1500:])
            raise SystemExit("Edge produced no self-test verdict")
        verdict = json.loads(m.group(1).replace("&quot;", '"').replace("&amp;", "&"))
        if not verdict["ok"]:
            print(json.dumps(verdict, indent=1))
            ok = False
        else:
            p = {x["key"]: x for x in verdict["presets"]}
            print("OK 3: headless Edge self-test PASS: " + "; ".join(
                f"{k} beta={x['beta']}"
                + (f" cert={x['cert']['cont']}({x['cert']['leaves']}/{x['cert']['leaves305']}L,tamper={x['cert']['tamper']})" if x.get("cert") else "")
                + (f" gate(closed exits)={x.get('exits_closed')}" if x.get("exits_closed") else "")
                + (f" split={x['split']}" if x.get("split") else "") for k, x in p.items()))
        if args.shots:
            d = Path(args.shots)
            d.mkdir(parents=True, exist_ok=True)
            for preset, mode, extra in [("courtyard_tower", "topology", ""), ("courtyard_tower", "slabs", ""),
                                        ("three_storey_ring", "egress", "&clear=305"), ("three_storey_ring", "thermal", ""),
                                        ("atrium_ring", "diff", ""), ("brooklyn_walkup", "ibc", ""),
                                        ("duplex", "topology", ""), ("studio", "thermal", "")]:
                f = d / f"{preset}_{mode}.png"
                edge_run(edge, ["--hide-scrollbars", "--window-size=1600,1000", "--virtual-time-budget=20000",
                                f"--screenshot={f}", f"{url}?preset={preset}&mode={mode}{extra}"])
                print("   shot", f, f.stat().st_size if f.exists() else "MISSING")
    else:
        print("SKIP 3: Microsoft Edge not found (set STRATA_EDGE)")
    if not ok:
        raise SystemExit(1)
    print("STUDIO VERIFIED")


if __name__ == "__main__":
    main()
