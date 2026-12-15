"""Build studio/Strata-Studio.html: one self-contained offline page (no server, no CDN, no node_modules).

    python studio/build_studio.py              # cargo build --release --lib --target wasm32-unknown-unknown, then embed
    python studio/build_studio.py --no-cargo   # embed the existing target/ wasm as-is

The page embeds the release wasm32 kernel (custom sections stripped, base64) and the six fixtures. Output is a
pure function of studio/template.html, the stripped wasm and fixtures/*.json, so rebuilding with unchanged
inputs reproduces the file byte for byte (no timestamps).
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
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
TEMPLATE = ROOT / "studio" / "template.html"
OUT = ROOT / "studio" / "Strata-Studio.html"
WASM = ROOT / "target" / "wasm32-unknown-unknown" / "release" / "strata_kernel.wasm"
FIXTURES = ["courtyard_tower", "atrium_ring", "three_storey_ring", "brooklyn_walkup", "studio", "duplex"]


def cargo_env() -> dict:
    """Mirror env.ps1: prefer the sibling local toolchain when it exists."""
    env = os.environ.copy()
    local = ROOT.parent / "bimkernel" / "strata" / "l0"
    if (local / ".cargo" / "bin" / "cargo.exe").is_file():
        env["RUSTUP_HOME"] = str(local / ".rustup")
        env["CARGO_HOME"] = str(local / ".cargo")
        env["PATH"] = str(local / ".cargo" / "bin") + os.pathsep + env.get("PATH", "")
    return env


def build_wasm() -> None:
    env = cargo_env()
    cargo = shutil.which("cargo", path=env["PATH"])  # CreateProcess ignores env PATH on Windows
    if not cargo:
        raise SystemExit("cargo not found (dot-source env.ps1 or install Rust), or pass --no-cargo")
    cmd = [cargo, "build", "--locked", "--release", "--lib", "--target", "wasm32-unknown-unknown"]
    print("+ cargo", " ".join(cmd[1:]), flush=True)
    subprocess.run(cmd, cwd=ROOT, env=env, check=True)


def leb128(buf: bytes, i: int) -> tuple[int, int]:
    val = shift = 0
    while True:
        b = buf[i]
        i += 1
        val |= (b & 0x7F) << shift
        shift += 7
        if b < 0x80:
            return val, i


def strip_custom_sections(wasm: bytes) -> bytes:
    """Drop custom sections (id 0: names, producers, debug info). Code and data are untouched."""
    if wasm[:8] != b"\0asm\x01\0\0\0":
        raise SystemExit("not a wasm v1 module")
    out, i = bytearray(wasm[:8]), 8
    while i < len(wasm):
        sid = wasm[i]
        size, j = leb128(wasm, i + 1)
        if sid != 0:
            out += wasm[i:j + size]
        i = j + size
    return bytes(out)


def src_digest() -> str:
    h = hashlib.sha256()
    files = sorted((ROOT / "src").glob("*.rs")) + [ROOT / "Cargo.toml", ROOT / "Cargo.lock"]
    for f in files:
        h.update(f.name.encode())
        h.update(f.read_bytes().replace(b"\r\n", b"\n"))
    return h.hexdigest()


def embed_json(obj) -> str:
    return json.dumps(obj, separators=(",", ":"), ensure_ascii=True).replace("</", "<\\/")


def build(no_cargo: bool = False) -> dict:
    if not no_cargo:
        build_wasm()
    if not WASM.is_file():
        raise SystemExit(f"missing {WASM}; run without --no-cargo")
    wasm = strip_custom_sections(WASM.read_bytes())
    version = re.search(r'version\s*=\s*"([^"]+)"', (ROOT / "Cargo.toml").read_text(encoding="utf-8")).group(1)
    meta = {
        "kernel": f"strata-l0 {version} (L0.7)",
        "wasm_bytes": len(wasm),
        "wasm_sha256": hashlib.sha256(wasm).hexdigest(),
        "src_sha256": src_digest(),
        "fixtures": FIXTURES,
    }
    fixtures = {k: json.loads((ROOT / "fixtures" / f"{k}.json").read_text(encoding="utf-8")) for k in FIXTURES}
    page = TEMPLATE.read_text(encoding="utf-8")
    for key, val in [
        ("__STRATA_META__", embed_json(meta)),
        ("__STRATA_FIXTURES__", embed_json(fixtures)),
        ("__STRATA_WASM_B64__", base64.b64encode(wasm).decode("ascii")),
    ]:
        if page.count(key) != 1:
            raise SystemExit(f"template placeholder {key} must appear exactly once")
        page = page.replace(key, val)
    OUT.write_bytes(page.replace("\r\n", "\n").encode("utf-8"))
    meta["html_bytes"] = OUT.stat().st_size
    meta["html_sha256"] = hashlib.sha256(OUT.read_bytes()).hexdigest()
    return meta


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--no-cargo", action="store_true", help="embed the existing wasm32 release binary without rebuilding")
    args = ap.parse_args()
    meta = build(args.no_cargo)
    print(json.dumps(meta, indent=1))
    print(f"wrote {OUT.relative_to(ROOT)} ({meta['html_bytes']:,} bytes)")


if __name__ == "__main__":
    sys.exit(main())
