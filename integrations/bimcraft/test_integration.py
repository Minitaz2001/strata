"""Headless BIMCraft integration test: run the Strata Check PyAddin through `bimcraft-cli mcp` on BIMCraft's sample
house, delete an interior door with a BIMCraft command, run it again, and expect the issue gate to block.

    BIMCRAFT_CLI=path/to/bimcraft-cli STRATA_PYTHON=python-with-ifcopenshell python integrations/bimcraft/test_integration.py
"""
import json
import os
import pathlib
import subprocess
import sys
import tempfile

strata = pathlib.Path(__file__).resolve().parents[2]
work = pathlib.Path(tempfile.mkdtemp(prefix="strata-bimcraft-"))
env = dict(os.environ, BIMCRAFT_PYADDINS=str(work / "pyaddins"), STRATA_HOME=str(strata),
           STRATA_PYTHON=os.environ.get("STRATA_PYTHON", sys.executable), STRATA_STATE=str(work / "state"))
cli = os.environ["BIMCRAFT_CLI"]
house = work / "house.bimc"
subprocess.run([cli, "run", "--sample", "--save", str(house)], check=True, capture_output=True)
p = subprocess.Popen([cli, "mcp", str(house)], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                     text=True, env=env, encoding="utf-8")
seq = [0]


def rpc(method, params=None, notify=False):
    msg = {"jsonrpc": "2.0", "method": method, "params": params or {}}
    if not notify:
        seq[0] += 1
        msg["id"] = seq[0]
    p.stdin.write(json.dumps(msg) + "\n")
    p.stdin.flush()
    if notify:
        return None
    while True:
        line = p.stdout.readline()
        if not line:
            raise SystemExit("bimcraft-cli closed: " + p.stderr.read()[-2000:])
        r = json.loads(line)
        if r.get("id") == seq[0]:
            return r


def tool(name, args):
    res = rpc("tools/call", {"name": name, "arguments": args}).get("result", {})
    return res.get("isError"), "".join(c.get("text", "") for c in res.get("content", []))


try:
    rpc("initialize", {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "strata-test", "version": "1"}})
    rpc("notifications/initialized", notify=True)
    code = (strata / "integrations" / "bimcraft" / "Strata Check.py").read_text(encoding="utf-8")
    err, txt = tool("pyaddin_save", {"name": "Strata Check", "code": code})
    assert not err, txt
    runs = []
    for k in range(2):
        err, txt = tool("pyaddin_run", {"name": "Strata Check", "inputs": {"load_factor_ft2": 200.0, "certificates": True}})
        assert not err, txt
        runs.append(txt)
        if k == 0:
            doors = json.loads(tool("execute", {"command": "elements", "params": {"category": "door"}})[1])["elements"]
            interior = [d["id"] for d in doors if "800" in str(d.get("type", d.get("Type", "")))]
            err, txt = tool("execute", {"command": "delete", "params": {"ids": interior[1:2]}})
            assert not err, txt
    assert "verified" in runs[0] and "REJECTED" not in runs[0], runs[0][-2000:]
    assert "BLOCKED" in runs[1] and "LOST_EXIT" in runs[1], runs[1][-2000:]
    assert '"select"' in runs[1]
    print("OK: Strata Check ran inside BIMCraft twice; deleting an interior door blocked the issue gate and selected the rooms")
finally:
    p.kill()
