//! `strata-bim MODEL.bimc [--base BASE.bimc] [--sprinklered|--unsprinklered] [--exits exterior] [--certificates]
//! [--clearance MM] [--out-dir DIR]`: a BIMCraft project checked by the Strata kernel in process, and, with `--base`, the
//! revision gate from the base. Writes `model.building.json`, `model.out.json`, `model.map.json` (and `gate.json`) to the
//! output directory. Exit code 0 when it passes (and the gate is clear), 1 when not, 2 on an error.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use strata_bim::{Exits, Options, check, compile, gate};

fn load(p: &Path) -> Result<std::sync::Arc<bimcraft_core::model::Model>, String> {
    bimcraft_core::engine::read_project(p, None).map_err(|e| format!("{}: {e}", p.display()))
}

fn write(dir: &Path, name: &str, v: &serde_json::Value) -> Result<(), String> {
    let s = serde_json::to_string_pretty(v).map_err(|e| e.to_string())?;
    std::fs::write(dir.join(name), s).map_err(|e| format!("{name}: {e}"))
}

fn run() -> Result<bool, String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut o = Options::default();
    let mut model: Option<PathBuf> = None;
    let mut base: Option<PathBuf> = None;
    let mut out = PathBuf::from("strata-out");
    let mut i = 0;
    while i < args.len() {
        let next = |i: usize| args.get(i + 1).cloned().ok_or_else(|| format!("{} needs a value", args[i]));
        match args[i].as_str() {
            "--sprinklered" => o.sprinklered = Some(true),
            "--unsprinklered" => o.sprinklered = Some(false),
            "--certificates" => o.certificates = true,
            "--no-code" => o.code = false,
            "--exits" => {
                o.exits = if next(i)? == "exterior" { Exits::Exterior } else { Exits::FireExit };
                i += 1;
            }
            "--clearance" => {
                o.clearance_mm = next(i)?.parse().map_err(|_| "--clearance takes millimetres")?;
                i += 1;
            }
            "--base" => {
                base = Some(PathBuf::from(next(i)?));
                i += 1;
            }
            "--out-dir" => {
                out = PathBuf::from(next(i)?);
                i += 1;
            }
            a if a.starts_with("--") => return Err(format!("unknown option {a}")),
            a => model = Some(PathBuf::from(a)),
        }
        i += 1;
    }
    let path = model.ok_or("usage: strata-bim MODEL.bimc [--base BASE.bimc] [--sprinklered|--unsprinklered] [--exits exterior] [--certificates] [--out-dir DIR]")?;
    std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    let m = load(&path)?;
    let c = compile(&m, &o)?;
    write(&out, "model.building.json", &c.building)?;
    write(&out, "model.map.json", &c.map)?;
    let res = check(&c)?;
    write(&out, "model.out.json", &res)?;
    let ibc = &res["ibc"];
    let pass = ibc["pass"].as_bool().unwrap_or(false);
    println!("{}: {}", path.display(), if pass { "PASS" } else { "NOT PASSING" });
    for s in ibc["storeys"].as_array().into_iter().flatten() {
        let bad: Vec<String> = s["predicates"]
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(_, v)| v.as_str() == Some("fail") || v.as_str() == Some("undecided"))
            .map(|(k, v)| format!("{k} {}", v.as_str().unwrap_or("")))
            .collect();
        println!("  {}: {}", s["storey"].as_str().unwrap_or("?"), if bad.is_empty() { "pass".into() } else { bad.join(", ") });
    }
    for n in c.map["notes"].as_array().into_iter().flatten().filter_map(|n| n.as_str()) {
        if !n.starts_with("FACE_WITHOUT_ROOM") {
            println!("  note: {n}");
        }
    }
    let widths = strata_bim::egress_widths(&m, &c, &res);
    write(&out, "egress_widths.json", &serde_json::json!(widths))?;
    let mut widths_ok = true;
    for w in &widths {
        widths_ok &= w["verdict"] == "pass";
        println!(
            "  width: {} {} ({}) clear {} mm, needs {} mm ({}): {}",
            w["storey"].as_str().unwrap_or(""),
            w["name"].as_str().unwrap_or(""),
            w["role"].as_str().unwrap_or(""),
            w["clear_mm"],
            w["need_mm"],
            w["rule"].as_str().unwrap_or(""),
            w["verdict"].as_str().unwrap_or("")
        );
    }
    let pass = pass && widths_ok;
    let mut clear = true;
    if let Some(b) = base {
        let bm = load(&b)?;
        let bc = compile(&bm, &o)?;
        let bres = check(&bc)?;
        let narrowed = strata_bim::width_regressions(&strata_bim::egress_widths(&bm, &bc, &bres), &widths);
        write(&out, "base.out.json", &bres)?;
        let g = gate(&bres, &res)?;
        write(&out, "gate.json", &g.report)?;
        clear = !g.blocked && narrowed.is_empty();
        if !narrowed.is_empty() {
            println!("gate: BLOCKED EGRESS_WIDTH [{}]", narrowed.join("; "));
        }
        println!(
            "gate vs {}: {}{}",
            b.display(),
            if g.blocked { format!("BLOCKED {}", g.blocked_codes.join(", ")) } else { "clear to merge".into() },
            if g.advisory_codes.is_empty() { String::new() } else { format!(" (advisory: {})", g.advisory_codes.join(", ")) }
        );
    }
    Ok(pass && clear)
}

fn main() -> ExitCode {
    match run() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::from(2)
        }
    }
}
