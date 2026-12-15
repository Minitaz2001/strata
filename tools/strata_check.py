"""One-shot Strata check of an authored model: IFC4 in, BCF 3.0 issues + a report out.

    python tools/strata_check.py model.ifc [--base previous.ifc] [--code ibc2021] [--sprinklered] [--clearance 305]
                                 [--certificates] [--out-dir strata-check]

1. `ifc2strata` turns each IFC into `building/1` (assumptions recorded in the map file);
2. the Strata kernel compiles it (IBC 2021 Chapter 10 predicates, egress, certificates when asked);
3. certificates are re-checked by the independent verifier (`verify/check_certificate.py --input`);
4. with `--base`, the two revisions are diffed and the issue gate says whether the change may merge;
5. every failing / undecided predicate, unreachable room, blocked gate code and warning becomes a BCF 3.0 topic whose
   viewpoint selects the IFC spaces and doors it is about, so the author opens it in Revit, ArchiCAD, BIMCraft,
   Bonsai or any BCF reader and lands on the element.
"""
from __future__ import annotations

import argparse
import datetime as dt
import json
import re
import subprocess
import sys
import uuid
import zipfile
from pathlib import Path
from xml.sax.saxutils import escape

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(ROOT / "verify"))
import ifc2strata  # noqa: E402

EXE = ROOT / "target" / "release" / ("strata-l0.exe" if sys.platform == "win32" else "strata-l0")

PRED_CODE = {
    "exits": "LOST_EXIT", "remoteness": "REMOTENESS", "travel": "TRAVEL_OVER_LIMIT", "common_path": "COMMON_PATH_OVER_LIMIT",
    "dead_end": "DEAD_END_OVER_LIMIT", "capacity": "CAPACITY", "tenancy": "THROUGH_TENANCY",
}
PRED_CITE = {
    "exits": "IBC 2021 1006.2 / 1006.3", "remoteness": "IBC 2021 1007.1.1", "travel": "IBC 2021 1017.2",
    "common_path": "IBC 2021 1006.2.1", "dead_end": "IBC 2021 1020.5", "capacity": "IBC 2021 1005.3 / 1010.1.1",
    "tenancy": "IBC 2021 1016.2",
}


def compile_doc(doc: dict, path: Path) -> dict:
    path.write_text(json.dumps(doc), encoding="utf-8")
    r = subprocess.run([str(EXE), str(path)], capture_output=True, text=True)
    out = json.loads(r.stdout or "{}")
    if "error" in out:
        raise SystemExit(f"strata: {out['error']}")
    return out


def topics_from(out: dict, ids: dict, gate: dict | None, doc: dict) -> list[dict]:
    rooms, doors = ids["rooms"], ids["doors"]
    t: list[dict] = []
    ibc = out.get("ibc") or {}
    room_rec = {r["room"]: r for r in ibc.get("rooms", [])}
    for s in ibc.get("storeys", []):
        sid = s["storey"]
        for p, v in (s.get("predicates") or {}).items():
            if v not in ("fail", "undecided"):
                continue
            sel_rooms = [r["room"] for r in ibc.get("rooms", []) if r.get("storey") == sid]
            sel_doors: list[str] = []
            detail = ""
            if p == "travel":
                worst = sorted(sel_rooms, key=lambda r: -(room_rec[r].get("exit_access_travel_m") or 1e9))[:3]
                sel_rooms = worst
                detail = f"max exit access travel {s.get('max_exit_access_travel_m')} m (anchored model, upper bound at sampled points); sound lower bound {s.get('max_exit_access_travel_lb_m')} m; limit {ibc.get('limits', {}).get('travel_m')} m"
            elif p == "common_path":
                sel_rooms = sorted(sel_rooms, key=lambda r: -(room_rec[r].get("common_path_m") or 0))[:3]
                detail = f"max common path {s.get('max_common_path_m')} m; limit {ibc.get('limits', {}).get('common_path_m')} m"
            elif p == "capacity":
                cap = s.get("capacity", {})
                sel_doors = [d.get("door") for d in cap.get("doors_below_min_width", [])]
                detail = f"occupant load {cap.get('occupant_load')}, capacity {cap.get('total_capacity_occupants')}, doors below min width {sel_doors}"
                if v == "undecided":
                    detail += "; exit doors without clear_width_mm only bound the clear width from above (IBC 1010.1.1 measures it open 90 degrees): give the clear width"
            elif p == "exits":
                detail = f"{s.get('exit_count')} exit(s), {s.get('required_exits')} required ({s.get('required_exits_source')})"
            elif p == "remoteness":
                rem = s.get("remoteness", {})
                detail = f"exit separation^2 {rem.get('separation_sq_mm2')} mm^2 vs diagonal^2 {rem.get('diagonal_sq_mm2')} with k={rem.get('k')}"
            elif p == "dead_end":
                detail = f"max dead end {s.get('max_dead_end_m')} m; pockets {s.get('dead_end_pockets')}"
            elif p == "tenancy":
                detail = f"routes through other tenancies: {s.get('through_tenancy')}"
            t.append({
                "type": "Issue" if v == "fail" else "Warning",
                "title": f"{sid}: {PRED_CODE[p]} ({v})",
                "desc": f"{PRED_CITE[p]}. {detail}",
                "rooms": sel_rooms, "doors": sel_doors,
            })
        for r in s.get("unreachable", []):
            t.append({"type": "Issue", "title": f"{sid}: {r} has no exit route", "desc": "No path to any exit in the egress model.", "rooms": [r], "doors": []})
    for w in ibc.get("warnings", []):
        toks = w.replace("[", " ").replace("]", " ").replace(",", " ").split()
        head = w.split(" ")[0]
        # a code (CLEAR_WIDTH_UNKNOWN ...) titles the topic; a warning that opens with a number or a word gets its first words
        title = head if re.fullmatch(r"[A-Z][A-Z0-9_]+", head) else " ".join(w.split()[:10])
        t.append({"type": "Info", "title": title, "desc": w,
                  "rooms": [x for x in toks if x in rooms], "doors": [x for x in toks if x in doors]})
    for dg in out.get("diagnostics", []):
        t.append({"type": "Issue", "title": f"{dg.get('code')}: {dg.get('door', '')}", "desc": f"{dg.get('message', '')} (at {dg.get('at')}, storey {dg.get('storey')}); this element was skipped, the rest was checked",
                  "rooms": [r for r in dg.get("found_rooms", []) if r in rooms], "doors": [dg["door"]] if dg.get("door") in doors else []})
    if gate is not None:
        for c in gate.get("blocked_codes", []):
            t.append({"type": "Issue", "title": f"GATE BLOCKED: {c}", "desc": f"The change from the base revision regresses {c}; see the diff report.", "rooms": [], "doors": []})
    # plan extent (mm) and floor level of everything a topic names, for its camera
    V = doc["vertices"]
    where: dict[str, tuple[list, int]] = {}
    for st in doc["storeys"]:
        for r in st["rooms"]:
            where[r["id"]] = ([V[v] for v in r["loop"]], st["z_mm"])
        for d in st["doors"]:
            where[d["id"]] = ([V[d["a"]], V[d["b"]]], st["z_mm"])
    every = [p for pts, _ in where.values() for p in pts] or [[0, 0]]
    for tp in t:
        tp["guids"] = [g for g in [rooms.get(r) for r in tp["rooms"]] + [doors.get(d) for d in tp["doors"]] if g]
        named = [where[x] for x in tp["rooms"] + tp["doors"] if x in where]
        pts = [p for ps, _ in named for p in ps] or every
        zf = max((zz for _, zz in named), default=0)
        tp["extent"] = (min(p[0] for p in pts), min(p[1] for p in pts), max(p[0] for p in pts), max(p[1] for p in pts), zf)
    return t


def write_bcf(topics: list[dict], path: Path) -> None:
    now = dt.datetime.now(dt.timezone.utc).replace(microsecond=0).isoformat()
    with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as z:
        z.writestr("bcf.version", '<?xml version="1.0" encoding="UTF-8"?>\n<Version VersionId="3.0" />\n')
        types = sorted({tp["type"] for tp in topics}) or ["Issue"]
        z.writestr("extensions.xml", '<?xml version="1.0" encoding="UTF-8"?>\n<Extensions>\n  <TopicTypes>\n'
                   + "".join(f"    <TopicType>{x}</TopicType>\n" for x in types)
                   + "  </TopicTypes>\n  <TopicStatuses>\n    <TopicStatus>Open</TopicStatus>\n  </TopicStatuses>\n</Extensions>\n")
        for tp in topics:
            g, vg = str(uuid.uuid4()), str(uuid.uuid4())
            comps = "".join(f'        <Component IfcGuid="{escape(x)}" />\n' for x in tp["guids"])
            # a top-down orthogonal camera over what the topic names (metres, the IFC's internal origin)
            x0, y0, x1, y1, zf = tp["extent"]
            cx, cy, cz = (x0 + x1) / 2000, (y0 + y1) / 2000, zf / 1000 + 20.0
            span = max(x1 - x0, y1 - y0, 4000) * 1.3 / 1000
            cam = (f"  <OrthogonalCamera>\n    <CameraViewPoint><X>{cx:.3f}</X><Y>{cy:.3f}</Y><Z>{cz:.3f}</Z></CameraViewPoint>\n"
                   "    <CameraDirection><X>0</X><Y>0</Y><Z>-1</Z></CameraDirection>\n    <CameraUpVector><X>0</X><Y>1</Y><Z>0</Z></CameraUpVector>\n"
                   f"    <ViewToWorldScale>{span:.3f}</ViewToWorldScale>\n    <AspectRatio>1.6</AspectRatio>\n  </OrthogonalCamera>\n")
            sel = f"    <Selection>\n{comps}    </Selection>\n" if comps else ""
            z.writestr(f"{g}/viewpoint.bcfv", f'<?xml version="1.0" encoding="UTF-8"?>\n<VisualizationInfo Guid="{vg}">\n  <Components>\n'
                       f"{sel}    <Visibility DefaultVisibility=\"true\" />\n  </Components>\n{cam}</VisualizationInfo>\n")
            vp = f'    <Viewpoints>\n      <ViewPoint Guid="{vg}">\n        <Viewpoint>viewpoint.bcfv</Viewpoint>\n      </ViewPoint>\n    </Viewpoints>\n'
            z.writestr(f"{g}/markup.bcf", '<?xml version="1.0" encoding="UTF-8"?>\n<Markup>\n'
                       f'  <Topic Guid="{g}" TopicType="{escape(tp["type"])}" TopicStatus="Open">\n'
                       f"    <Title>{escape(tp['title'][:250])}</Title>\n    <Labels>\n      <Label>strata</Label>\n    </Labels>\n"
                       f"    <CreationDate>{now}</CreationDate>\n    <CreationAuthor>strata</CreationAuthor>\n"
                       f"    <Description>{escape(tp['desc'])}</Description>\n{vp}  </Topic>\n</Markup>\n")


def main(argv: list[str]) -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("ifc")
    ap.add_argument("--base", help="the previous revision's IFC: diff it and run the issue gate")
    ap.add_argument("--code", choices=["ibc2021"], default="ibc2021")
    ap.add_argument("--sprinklered", action="store_true")
    ap.add_argument("--unsprinklered", action="store_true")
    ap.add_argument("--exits", choices=["fireexit", "exterior"])
    ap.add_argument("--clearance", type=int, default=0)
    ap.add_argument("--certificates", action="store_true")
    ap.add_argument("--load-factor-ft2", type=float)
    ap.add_argument("--min-room-m2", type=float, default=0.25)
    ap.add_argument("--top-height-mm", type=int, default=3000)
    ap.add_argument("--out-dir", default="strata-check")
    args = ap.parse_args(argv[1:])
    od = Path(args.out_dir)
    od.mkdir(parents=True, exist_ok=True)

    doc, meta = ifc2strata.convert(args.ifc, args)
    out = compile_doc(doc, od / "model.building.json")
    (od / "model.out.json").write_text(json.dumps(out), encoding="utf-8")
    (od / "model.map.json").write_text(json.dumps(meta, indent=1), encoding="utf-8")
    verified = None
    if args.certificates:
        import check_certificate

        ok, logs = check_certificate.verify_document(out, raw_input=doc)
        verified = (ok, logs)
    gate = None
    if args.base:
        bdoc, bmeta = ifc2strata.convert(args.base, args)
        bout = compile_doc(bdoc, od / "base.building.json")
        (od / "base.out.json").write_text(json.dumps(bout), encoding="utf-8")
        r = subprocess.run([str(EXE), "--diff", str(od / "base.out.json"), str(od / "model.out.json")], capture_output=True, text=True)
        gate = json.loads(r.stdout)
        (od / "gate.json").write_text(json.dumps(gate, indent=1), encoding="utf-8")
    topics = topics_from(out, meta["ids"], gate, doc)
    write_bcf(topics, od / "issues.bcf")

    ibc = out.get("ibc") or {}
    lines = [f"# Strata check: {Path(args.ifc).name}", "",
             f"Kernel verdict: **{'PASS' if ibc.get('pass') else 'NOT PASSING'}** ({', '.join(ibc.get('failing_codes', [])) or 'no failing codes'})", ""]
    if verified is not None:
        lines += [f"Certificates: **{'verified' if verified[0] else 'REJECTED'}** by the independent checker", ""] + [f"- {x}" for x in verified[1]] + [""]
    if gate is not None:
        lines += [f"Issue gate vs `{Path(args.base).name}`: **{'BLOCKED ' + ', '.join(gate.get('blocked_codes', [])) if gate.get('issue_gate_blocked') else 'clear to merge'}**"
                  + (f" (advisory: {', '.join(gate.get('advisory_codes', []))})" if gate.get("advisory_codes") else ""), ""]
    lines += ["| storey | exits | travel m (lb / model) | common path m | " + " | ".join(PRED_CODE) + " |",
              "|---|---|---|---|" + "---|" * len(PRED_CODE)]
    for s in ibc.get("storeys", []):
        pr = s.get("predicates", {})
        lines.append(f"| {s['storey']} | {s.get('exit_count')}/{s.get('required_exits')} | {s.get('max_exit_access_travel_lb_m')} / {s.get('max_exit_access_travel_m')} | {s.get('max_common_path_m')} | "
                     + " | ".join(pr.get(p, "") for p in PRED_CODE) + " |")
    cov = ibc.get("coverage") or {}
    lines += ["", f"{len(topics)} BCF topics in `issues.bcf`.", ""]
    if cov:
        lines += ["## What this result covers", "", "Evaluated: " + "; ".join(cov.get("evaluated", [])), "",
                  "**Not evaluated** (a PASS says nothing about these): " + "; ".join(cov.get("not_evaluated", [])), "",
                  "Assumptions: " + json.dumps(cov.get("assumptions", {})), ""]
    lines += ["## Conversion notes", ""] + [f"- {n}" for n in meta["notes"]]
    (od / "report.md").write_text("\n".join(lines) + "\n", encoding="utf-8")
    print("\n".join(lines[:4 + (3 if gate else 0)]))
    print(f"-> {od / 'report.md'}, {od / 'issues.bcf'} ({len(topics)} topics)")
    return 0 if (ibc.get("pass") and not (gate and gate.get("issue_gate_blocked")) and (verified is None or verified[0])) else 1


if __name__ == "__main__":
    raise SystemExit(main(sys.argv))
