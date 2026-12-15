//! Clear widths of corridors and exit passageways, which the kernel cannot judge (it reasons on centre lines and has no
//! wall thickness) and BIMCraft can measure (the room bounded at its walls' finish faces).
//!
//! IBC 2021 1020.3 (corridors) and 1024.2 (exit passageways): 44 in (1118 mm), or 36 in (914 mm) where the occupant load
//! served is under 50. The load served is taken as the whole storey's (conservative). Values from memory of the 2021 text,
//! section numbers only; check against the code before citing.

use std::collections::BTreeMap;

use bimcraft_core::geom::{self, P2};
use bimcraft_core::model::{Element, Model, RoomArea};
use serde_json::{Value, json};

use crate::{Compiled, sid};

const WIDTH_44_MM: f64 = 1118.0;
const WIDTH_36_MM: f64 = 914.0;
const SAMPLE_MM: f64 = 50.0;

/// The narrowest clear dimension of a region: the least, over sample points inside it, of the shorter of the horizontal
/// and vertical runs through the point. Exact for rectilinear regions to the sampling pitch; an upper bound otherwise.
pub fn narrowest(g: &geom::Region) -> Option<f64> {
    let rings: Vec<&Vec<P2>> = std::iter::once(&g.outer).chain(g.holes.iter()).collect();
    let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    for p in &g.outer {
        x0 = x0.min(p.0);
        y0 = y0.min(p.1);
        x1 = x1.max(p.0);
        y1 = y1.max(p.1);
    }
    if !(x1 > x0 && y1 > y0) {
        return None;
    }
    // the run through `at` on the line `c` (horizontal when `along_x`), between consecutive crossings of every ring
    let run = |c: f64, along_x: bool, at: f64| -> f64 {
        let mut xs: Vec<f64> = Vec::new();
        for r in &rings {
            for (a, b) in geom::ring_edges(r) {
                let (pa, pb, qa, qb) = if along_x { (a.1, b.1, a.0, b.0) } else { (a.0, b.0, a.1, b.1) };
                if (pa <= c && c < pb) || (pb <= c && c < pa) {
                    xs.push(qa + (c - pa) / (pb - pa) * (qb - qa));
                }
            }
        }
        xs.sort_by(f64::total_cmp);
        xs.chunks(2).find(|w| w.len() == 2 && w[0] <= at && at <= w[1]).map_or(0.0, |w| w[1] - w[0])
    };
    let inside = |p: P2| geom::contains(&g.outer, p) && !g.holes.iter().any(|h| geom::contains(h, p));
    let mut best: Option<f64> = None;
    let mut y = y0 + SAMPLE_MM / 2.0;
    while y < y1 {
        let mut x = x0 + SAMPLE_MM / 2.0;
        while x < x1 {
            let p = P2(x, y);
            if inside(p) {
                let w = run(y, true, x).min(run(x, false, y));
                if w > 0.0 {
                    best = Some(best.map_or(w, |b: f64| b.min(w)));
                }
            }
            x += SAMPLE_MM;
        }
        y += SAMPLE_MM;
    }
    best
}

/// Every corridor's and exit passageway's clear width against its floor: `[{room, name, storey, role, clear_mm, need_mm,
/// occupant_load_served, verdict, rule}]`; verdict pass | fail | undecided (a region BIMCraft cannot bound).
pub fn egress_widths(m: &Model, c: &Compiled, out: &Value) -> Vec<Value> {
    let rooms_index = bimcraft_core::rooms::Rooms::new(m);
    let mut role_of: BTreeMap<String, (&'static str, String)> = BTreeMap::new();
    for s in c.building["storeys"].as_array().into_iter().flatten() {
        let storey = s["id"].as_str().unwrap_or("").to_string();
        for r in s["rooms"].as_array().into_iter().flatten() {
            let role = if r["exit_passageway"] == true {
                "exit_passageway"
            } else if r["corridor"] == true {
                "corridor"
            } else {
                continue;
            };
            role_of.insert(r["id"].as_str().unwrap_or("").to_string(), (role, storey.clone()));
        }
    }
    let load: BTreeMap<String, i64> = out["ibc"]["storeys"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|s| (s["storey"].as_str().unwrap_or("").to_string(), s["occupant_load"].as_i64().unwrap_or(i64::MAX)))
        .collect();
    let mut res = Vec::new();
    for (_, g, e) in m.elements.with_guids() {
        let Element::Room(r) = e else { continue };
        let id = sid(g);
        let Some((role, storey)) = role_of.get(&id) else { continue };
        let served = load.get(storey).copied().unwrap_or(i64::MAX);
        let need = if served < 50 { WIDTH_36_MM } else { WIDTH_44_MM };
        let clear = rooms_index.region_at(r, RoomArea::Finish).as_ref().and_then(narrowest);
        let verdict = match clear {
            None => "undecided",
            Some(w) if w + 0.5 >= need => "pass",
            Some(_) => "fail",
        };
        res.push(json!({
            "room": id, "name": r.name, "storey": storey, "role": role, "clear_mm": clear.map(|w| w.round() as i64),
            "need_mm": need as i64, "occupant_load_served": served, "verdict": verdict,
            "rule": if *role == "corridor" { "IBC 2021 1020.3" } else { "IBC 2021 1024.2" },
        }));
    }
    res
}

/// Width verdicts that go from pass (or absent) to fail or undecided between two revisions, as readable lines.
pub fn width_regressions(before: &[Value], after: &[Value]) -> Vec<String> {
    let was: BTreeMap<&str, &str> = before.iter().filter_map(|w| Some((w["room"].as_str()?, w["verdict"].as_str()?))).collect();
    after
        .iter()
        .filter(|w| w["verdict"] != "pass" && was.get(w["room"].as_str().unwrap_or("")).is_none_or(|v| *v == "pass"))
        .map(|w| {
            format!(
                "{} {} {} mm < {} mm",
                w["storey"].as_str().unwrap_or(""),
                w["name"].as_str().unwrap_or(""),
                w["clear_mm"],
                w["need_mm"]
            )
        })
        .collect()
}
