"""Check the open project with the Strata kernel: IBC 2021 Chapter 10 egress, certified travel, and the issue gate
against the last checked revision. Failing spaces and doors are selected; the BCF issues are kept beside the project."""
__title__ = "Strata Check"
import json
import os
import subprocess
import tempfile
from pathlib import Path

import bimcraft as bc

# Written by integrations/bimcraft/install.py; environment variables win.
STRATA_HOME = os.environ.get("STRATA_HOME", r"@STRATA_HOME@")
STRATA_PYTHON = os.environ.get("STRATA_PYTHON", r"@STRATA_PYTHON@")


def main(sprinklered: bool = False,
         clearance: bc.Length = 0,
         certificates: bool = True,
         compare_to_last: bool = True,
         load_factor_ft2: float = 0.0):
    """Export the project as IFC4, check it with Strata, and select what fails.

    sprinklered: use the IBC 2021 sprinklered travel, common path and dead-end limits
    clearance: walker clearance radius for egress paths (0 = centreline travel)
    certificates: emit travel certificates and re-check them with the independent verifier
    compare_to_last: diff against the last checked revision and run the issue gate
    load_factor_ft2: IBC 1004.5 area per occupant for spaces whose IFC has none (0 = leave unknown)
    """
    state = Path(os.environ.get("STRATA_STATE", Path.home() / ".strata" / "bimcraft"))
    state.mkdir(parents=True, exist_ok=True)
    work = Path(tempfile.mkdtemp(prefix="strata-"))
    ifc = work / "model.ifc"
    bc.execute("export", format="ifc4", path=str(ifc), overwrite=True)
    last = state / "last.ifc"
    cmd = [STRATA_PYTHON, str(Path(STRATA_HOME) / "tools" / "strata_check.py"), str(ifc), "--out-dir", str(work / "check")]
    if sprinklered:
        cmd.append("--sprinklered")
    if clearance:
        cmd += ["--clearance", str(int(round(clearance)))]
    if certificates:
        cmd.append("--certificates")
    if load_factor_ft2 > 0:
        cmd += ["--load-factor-ft2", str(load_factor_ft2)]
    if compare_to_last and last.exists():
        cmd += ["--base", str(last)]
    r = subprocess.run(cmd, capture_output=True, text=True)
    report = work / "check" / "report.md"
    if not report.exists():
        raise RuntimeError("strata_check failed:\n" + (r.stderr or r.stdout)[-2000:])
    print(report.read_text(encoding="utf-8"))
    last.write_bytes(ifc.read_bytes())
    bcf = work / "check" / "issues.bcf"
    keep = state / "issues.bcf"
    keep.write_bytes(bcf.read_bytes())
    topics = bc.execute("bcf_read", path=str(keep)).get("topics", [])
    guids = []
    for t in topics:
        if t.get("kind") == "Issue":
            for vp in t.get("viewpoints", []):
                guids += [c.get("ifc_guid") for c in vp.get("selection", [])]
    out = json.loads((work / "check" / "model.out.json").read_text(encoding="utf-8"))
    ibc = out.get("ibc") or {}
    if guids:
        found = bc.execute("select_by_id", text=" ".join(g for g in guids if g)).get("ids", [])
        bc.select(found)
    verdict = "PASS" if ibc.get("pass") else "NOT PASSING: " + ", ".join(ibc.get("failing_codes", []))
    return "%s; %d BCF topics in %s" % (verdict, len(topics), keep)
