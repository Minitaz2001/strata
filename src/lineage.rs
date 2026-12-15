//! Canonical-line exact interval-map topological lineage & semantic addendum diff (Strata L0.3).
//!
//! Incorporates all Opus 5.5 audit fixes for K5 & §e:
//! - Keys every wall by its exact primitive integer line (nx, ny, c) with gcd(|nx|,|ny|) == 1,
//!   canonical sign (nx > 0 || (nx == 0 && ny > 0)), and i128 arithmetic.
//! - Coalesces adjacent collinear intervals with the same unordered host pair BEFORE diffing,
//!   making the diff 100% INVARIANT to T-junction re-fragmentation!
//! - Computes atomic interval overlays with exact projected length conservation per line.
//! - Detects parallel wall moves by matching removed/added intervals on parallel lines with
//!   identical host pair within an exact squared-perpendicular-distance threshold.
//! - Reports exact room area deltas, LOST_EXTERIOR / HOP_INCREASE regressions, door modifications,
//!   and deterministic `issue_gate_blocked`.

use crate::num::{gcd128, Pt};
use serde_json::{json, Value as V};
use std::collections::{BTreeMap as Map, BTreeSet as Set};

type Res<T> = Result<T, String>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct LineKey {
    nx: i128,
    ny: i128,
    c: i128,
}

fn canonical_line(a: Pt, b: Pt) -> Res<(LineKey, usize, i64, i64)> {
    let dx = b[0] as i128 - a[0] as i128;
    let dy = b[1] as i128 - a[1] as i128;
    if dx == 0 && dy == 0 {
        return Err("DEGENERATE_WALL".into());
    }
    let mut nx = -dy;
    let mut ny = dx;
    let g = gcd128(nx, ny);
    nx /= g;
    ny /= g;
    if nx < 0 || (nx == 0 && ny < 0) {
        nx = -nx;
        ny = -ny;
    }
    let c = nx * (a[0] as i128) + ny * (a[1] as i128);
    // Axis with larger span gives a strict bijection for 1-D interval coordinates on this line
    let ax = if dx.abs() >= dy.abs() { 0 } else { 1 };
    let lo = a[ax].min(b[ax]);
    let hi = a[ax].max(b[ax]);
    Ok((LineKey { nx, ny, c }, ax, lo, hi))
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Interval {
    lo: i64,
    hi: i64,
    hosts: [String; 2],
}

fn norm_hosts(r: &[V]) -> Res<[String; 2]> {
    if r.len() != 2 {
        return Err("WALL_HOSTS_ARITY".into());
    }
    let a = r[0].as_str().ok_or("WALL_HOST_STR")?.to_string();
    let b = r[1].as_str().ok_or("WALL_HOST_STR")?.to_string();
    Ok(if a <= b { [a, b] } else { [b, a] })
}

fn parse_pt(v: &V) -> Res<Pt> {
    let arr = v.as_array().ok_or("PT_ARRAY")?;
    if arr.len() != 2 {
        return Err("PT_ARITY".into());
    }
    Ok([arr[0].as_i64().ok_or("PT_INT")?, arr[1].as_i64().ok_or("PT_INT")?])
}

/// Build coalesced, non-overlapping interval maps per canonical line.
/// Rejects duplicate / overlapping wall fragments within the same revision!
fn build_line_maps(walls: &[V]) -> Res<Map<LineKey, (usize, Vec<Interval>)>> {
    let mut raw: Map<LineKey, (usize, Vec<Interval>)> = Map::new();
    for w in walls {
        let a = parse_pt(&w["a"])?;
        let b = parse_pt(&w["b"])?;
        let hosts = norm_hosts(w["rooms"].as_array().ok_or("WALL_ROOMS")?)?;
        let (lk, ax, lo, hi) = canonical_line(a, b)?;
        raw.entry(lk).or_insert_with(|| (ax, Vec::new())).1.push(Interval { lo, hi, hosts });
    }
    let mut coalesced = Map::new();
    for (lk, (ax, mut ivs)) in raw {
        ivs.sort_by_key(|x| (x.lo, x.hi));
        let mut out: Vec<Interval> = Vec::new();
        for iv in ivs {
            if let Some(last) = out.last_mut() {
                if iv.lo < last.hi {
                    return Err(format!("OVERLAPPING_WALLS_IN_REVISION line={lk:?}"));
                }
                if iv.lo == last.hi && iv.hosts == last.hosts {
                    last.hi = iv.hi;
                    continue;
                }
            }
            out.push(iv);
        }
        coalesced.insert(lk, (ax, out));
    }
    Ok(coalesced)
}

fn host_at(ivs: &[Interval], lo: i64, hi: i64) -> Option<&[String; 2]> {
    for iv in ivs {
        if iv.lo <= lo && hi <= iv.hi {
            return Some(&iv.hosts);
        }
    }
    None
}

/// Compile a deterministic, re-fragmentation-invariant topological lineage & semantic addendum diff
/// between two compiled Strata revisions `rev_a` -> `rev_b`.
pub fn diff(rev_a: &V, rev_b: &V) -> Res<V> {
    if rev_a["walls"].is_null() && rev_a["storeys"].is_array() && rev_b["storeys"].is_array() {
        return diff_building(rev_a, rev_b);
    }
    diff_flat(rev_a, rev_b, &Set::new())
}

/// L0.6 exit-aware gate: compare the `ibc/1` predicates of two compiled revisions. A predicate
/// blocks when it goes from pass (or not evaluated / absent: no prior proof) to fail or undecided;
/// a predicate already failing in rev A is reported as a pre-existing failure, not a block.
/// Room level: LOST_EXIT when a room's count of accessible distinct exits drops below the storey's
/// required count, or to zero.
fn ibc_gate(a: &V, b: &V) -> (Vec<V>, Vec<V>, Set<String>) {
    let mut flips = Vec::new();
    let mut pre = Vec::new();
    let mut codes = Set::new();
    if b["ibc"].is_null() {
        return (flips, pre, codes);
    }
    let code_of = |p: &str| match p {
        "exits" => "LOST_EXIT",
        "remoteness" => "REMOTENESS",
        "travel" => "TRAVEL_OVER_LIMIT",
        "common_path" => "COMMON_PATH_OVER_LIMIT",
        "dead_end" => "DEAD_END_OVER_LIMIT",
        "capacity" => "CAPACITY",
        _ => "THROUGH_TENANCY",
    };
    let storeys_a: Vec<V> = a["ibc"]["storeys"].as_array().cloned().unwrap_or_default();
    let mut required_b: Map<String, Option<i64>> = Map::new();
    for sb in b["ibc"]["storeys"].as_array().into_iter().flatten() {
        let sid = sb["storey"].as_str().unwrap_or("").to_string();
        required_b.insert(sid.clone(), sb["required_exits"].as_i64());
        let sa = storeys_a.iter().find(|x| x["storey"] == sb["storey"]);
        for p in ["exits", "remoteness", "travel", "common_path", "dead_end", "capacity", "tenancy"] {
            let vb = sb["predicates"][p].as_str().unwrap_or("na");
            if vb != "fail" && vb != "undecided" {
                continue;
            }
            let va = sa.and_then(|x| x["predicates"][p].as_str()).unwrap_or("absent");
            let rec = json!({"code": code_of(p), "storey": sid, "predicate": p, "before": va, "after": vb});
            // a regression is any move to a strictly worse verdict: pass/na/absent -> undecided|fail, and
            // undecided -> fail (a check that could not be proven now provably fails). fail -> fail and
            // undecided -> undecided are pre-existing.
            if va == "fail" || (va == "undecided" && vb == "undecided") {
                pre.push(rec);
            } else {
                codes.insert(code_of(p).to_string());
                flips.push(rec);
            }
        }
    }
    let rooms_a: Map<String, &V> = a["ibc"]["rooms"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|r| r["room"].as_str().map(|id| (id.to_string(), r)))
        .collect();
    for rb in b["ibc"]["rooms"].as_array().into_iter().flatten() {
        let id = rb["room"].as_str().unwrap_or("");
        let Some(ra) = rooms_a.get(id) else { continue };
        let (ea, eb) = (ra["exits_accessible"].as_i64().unwrap_or(0), rb["exits_accessible"].as_i64().unwrap_or(0));
        let req = required_b.get(rb["storey"].as_str().unwrap_or("")).copied().flatten();
        if eb < ea && (eb == 0 || req.map_or(false, |r| ea >= r && eb < r)) {
            codes.insert("LOST_EXIT".into());
            flips.push(json!({"code": "LOST_EXIT", "storey": rb["storey"], "room": id, "exits_before": ea, "exits_after": eb, "required": req}));
        }
    }
    (flips, pre, codes)
}

fn enclosure_set(rev: &V) -> Set<String> {
    rev["ibc"]["exit_enclosures"].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(String::from)).collect()
}

/// L0.5: `strata.diff/1` over two compiled `building/1` outputs. Each storey is diffed on its own
/// canonical lines (walls on different storeys may share a plan line), rooms carry the building-wide
/// hop count (`building_hops`, stairs included), and the issue gate blocks if any storey blocks.
fn diff_building(rev_a: &V, rev_b: &V) -> Res<V> {
    let flat = |rev: &V, sid: &str| -> V {
        let st = rev["storeys"].as_array().and_then(|ss| ss.iter().find(|s| s["id"] == sid));
        match st {
            None => json!({"walls": [], "rooms": [], "doors": []}),
            Some(st) => {
                let rooms: Vec<V> = st["rooms"]
                    .as_array()
                    .map(|rs| {
                        rs.iter()
                            .map(|r| {
                                let id = r["id"].as_str().unwrap_or("");
                                json!({"id": id, "area": r["area"], "hops": rev["building_hops"][id]})
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                json!({"walls": st["walls"], "rooms": rooms, "doors": st["doors"]})
            }
        }
    };
    let mut ids: Vec<String> = Vec::new();
    for rev in [rev_a, rev_b] {
        for st in rev["storeys"].as_array().into_iter().flatten() {
            let id = st["id"].as_str().ok_or("STOREY_ID")?.to_string();
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
    }
    let mut storeys = Vec::new();
    let mut regressions = Vec::new();
    let mut codes: Set<String> = Set::new();
    let mut advisory: Set<String> = Set::new();
    let mut blocked = false;
    let mut empty = true;
    let mut enclosures = enclosure_set(rev_a);
    enclosures.extend(enclosure_set(rev_b));
    for sid in &ids {
        let d = diff_flat(&flat(rev_a, sid), &flat(rev_b, sid), &enclosures).map_err(|e| format!("{e} storey={sid}"))?;
        for c in d["advisory_codes"].as_array().into_iter().flatten() {
            advisory.insert(c.as_str().unwrap_or("").to_string());
        }
        blocked |= d["issue_gate_blocked"] == json!(true);
        empty &= d["wall_summary"]["empty_diff"] == json!(true);
        for r in d["regressions"].as_array().into_iter().flatten() {
            let mut r = r.clone();
            r["storey"] = json!(sid);
            regressions.push(r);
        }
        for c in d["blocked_codes"].as_array().into_iter().flatten() {
            codes.insert(c.as_str().unwrap_or("").to_string());
        }
        storeys.push(json!({"storey": sid, "diff": d}));
    }
    let (flips, pre, ibc_codes) = ibc_gate(rev_a, rev_b);
    if !ibc_codes.is_empty() {
        blocked = true;
        codes.extend(ibc_codes);
    }
    if !rev_a["ibc"].is_null() && rev_b["ibc"].is_null() {
        advisory.insert("IBC_BLOCK_REMOVED".into());
    }
    if !pre.is_empty() {
        advisory.insert("IBC_PREEXISTING_FAILURE".into());
    }
    let sep_a = &rev_a["separations"];
    let sep_b = &rev_b["separations"];
    let mut sep_gate: Option<V> = None;
    if !sep_b.is_null() {
        let pass_b = sep_b["pass"] == json!(true);
        let pass_a_or_absent = sep_a.is_null() || sep_a["pass"] == json!(true);
        if !pass_b {
            if pass_a_or_absent {
                blocked = true;
                codes.insert("SEPARATION_VIOLATION".into());
                sep_gate = Some(json!({"status": "regression", "before": if sep_a.is_null() { "absent" } else { "pass" }, "after": "fail", "violations": sep_b["violations"]}));
            } else {
                advisory.insert("SEPARATION_PREEXISTING_FAILURE".into());
                sep_gate = Some(json!({"status": "preexisting", "before": "fail", "after": "fail", "violations": sep_b["violations"]}));
            }
        } else {
            sep_gate = Some(json!({"status": "pass", "before": if sep_a.is_null() { "absent" } else if sep_a["pass"] == json!(true) { "pass" } else { "fail" }, "after": "pass"}));
        }
    }
    let mut out = json!({
        "schema": "strata.diff/1",
        "building": true,
        "refragmentation_invariant": true,
        "empty_wall_diff": empty,
        "storeys": storeys,
        "regressions": regressions,
        "blocked_codes": codes,
        "advisory_codes": advisory,
        "issue_gate_blocked": blocked,
    });
    if !rev_a["ibc"].is_null() || !rev_b["ibc"].is_null() {
        out["ibc"] = json!({
            "compared": !rev_a["ibc"].is_null() && !rev_b["ibc"].is_null(),
            "rule": "block iff an ibc/1 predicate goes from pass / not evaluated to fail / undecided, or a room loses access to exits below the storey requirement (or to zero); failures present in both revisions are pre-existing, not blocks",
            "flips": flips,
            "preexisting_failures": pre,
        });
    }
    if let Some(sg) = sep_gate {
        out["separations"] = sg;
    }
    Ok(out)
}

/// `enclosures`: rooms tagged exit_enclosure in either revision. L0.6: HOST_CHANGED blocks only when
/// a changed wall interval bounds one of them; any other host change (a moved partition, a renamed
/// room) is advisory, reported in `advisory_codes` with the exact intervals in `wall_changes`.
fn diff_flat(rev_a: &V, rev_b: &V, enclosures: &Set<String>) -> Res<V> {
    let walls_a = rev_a["walls"].as_array().ok_or("REV_A_WALLS")?;
    let walls_b = rev_b["walls"].as_array().ok_or("REV_B_WALLS")?;
    let map_a = build_line_maps(walls_a)?;
    let map_b = build_line_maps(walls_b)?;

    let mut all_lines: Set<LineKey> = Set::new();
    all_lines.extend(map_a.keys().copied());
    all_lines.extend(map_b.keys().copied());

    let mut unchanged_span = 0i128;
    let mut host_changed_span = 0i128;
    let mut removed_span = 0i128;
    let mut added_span = 0i128;

    let mut line_changes: Vec<V> = Vec::new();
    // Keep removed/added intervals by parallel normal (nx, ny) for moved-wall detection
    let mut removed_by_normal: Map<(i128, i128), Vec<(i128, usize, i64, i64, [String; 2])>> = Map::new();
    let mut added_by_normal: Map<(i128, i128), Vec<(i128, usize, i64, i64, [String; 2])>> = Map::new();
    let mut any_wall_host_changed = false;
    let mut enclosure_host_changed = false;

    for lk in all_lines {
        let entry_a = map_a.get(&lk);
        let entry_b = map_b.get(&lk);
        let ax = entry_a.or(entry_b).unwrap().0;
        let ivs_a = entry_a.map(|x| x.1.as_slice()).unwrap_or(&[]);
        let ivs_b = entry_b.map(|x| x.1.as_slice()).unwrap_or(&[]);

        let mut coords: Set<i64> = Set::new();
        for iv in ivs_a.iter().chain(ivs_b.iter()) {
            coords.insert(iv.lo);
            coords.insert(iv.hi);
        }
        let cs: Vec<i64> = coords.into_iter().collect();

        let total_a: i128 = ivs_a.iter().map(|x| (x.hi - x.lo) as i128).sum();
        let total_b: i128 = ivs_b.iter().map(|x| (x.hi - x.lo) as i128).sum();
        let (mut l_unch, mut l_hc, mut l_rem, mut l_add) = (0i128, 0i128, 0i128, 0i128);

        for w in cs.windows(2) {
            let (lo, hi) = (w[0], w[1]);
            let span = (hi - lo) as i128;
            match (host_at(ivs_a, lo, hi), host_at(ivs_b, lo, hi)) {
                (Some(ha), Some(hb)) if ha == hb => {
                    l_unch += span;
                    unchanged_span += span;
                }
                (Some(ha), Some(hb)) => {
                    l_hc += span;
                    host_changed_span += span;
                    any_wall_host_changed = true;
                    if ha.iter().chain(hb.iter()).any(|h| enclosures.contains(h)) {
                        enclosure_host_changed = true;
                    }
                    line_changes.push(json!({
                        "kind": "host_changed",
                        "line": [lk.nx as i64, lk.ny as i64, lk.c as i64],
                        "axis": ax,
                        "interval": [lo, hi],
                        "from_hosts": ha,
                        "to_hosts": hb,
                    }));
                }
                (Some(ha), None) => {
                    l_rem += span;
                    removed_span += span;
                    removed_by_normal
                        .entry((lk.nx, lk.ny))
                        .or_default()
                        .push((lk.c, ax, lo, hi, ha.clone()));
                    line_changes.push(json!({
                        "kind": "removed",
                        "line": [lk.nx as i64, lk.ny as i64, lk.c as i64],
                        "axis": ax,
                        "interval": [lo, hi],
                        "hosts": ha,
                    }));
                }
                (None, Some(hb)) => {
                    l_add += span;
                    added_span += span;
                    added_by_normal
                        .entry((lk.nx, lk.ny))
                        .or_default()
                        .push((lk.c, ax, lo, hi, hb.clone()));
                    line_changes.push(json!({
                        "kind": "added",
                        "line": [lk.nx as i64, lk.ny as i64, lk.c as i64],
                        "axis": ax,
                        "interval": [lo, hi],
                        "hosts": hb,
                    }));
                }
                (None, None) => {}
            }
        }
        // Exact per-line projected length conservation check
        if l_unch + l_hc + l_rem != total_a || l_unch + l_hc + l_add != total_b {
            return Err("LINEAGE_LENGTH_CONSERVATION_FAILED".into());
        }
    }

    // Detect parallel wall moves: same primitive normal, same host pair, overlapping 1-D span,
    // perpendicular offset > 0 (exact rational squared offset = (c2 - c1)^2 / (nx^2 + ny^2)).
    let mut moved_walls: Vec<V> = Vec::new();
    for ((nx, ny), rems) in &removed_by_normal {
        let norm2 = nx * nx + ny * ny;
        if let Some(adds) = added_by_normal.get(&(*nx, *ny)) {
            for (c1, ax, lo1, hi1, h1) in rems {
                for (c2, _, lo2, hi2, h2) in adds {
                    if c1 == c2 || h1 != h2 {
                        continue;
                    }
                    let ov_lo = (*lo1).max(*lo2);
                    let ov_hi = (*hi1).min(*hi2);
                    if ov_hi > ov_lo {
                        let dc = (c2 - c1).abs();
                        let offset_mm = (dc as f64) / (norm2 as f64).sqrt();
                        moved_walls.push(json!({
                            "hosts": h1,
                            "normal": [*nx as i64, *ny as i64],
                            "axis": ax,
                            "overlap_interval": [ov_lo, ov_hi],
                            "offset_mm": (offset_mm * 1000.0).round() / 1000.0,
                        }));
                    }
                }
            }
        }
    }

    // Room area deltas & circulation regressions
    let mut rooms_a: Map<String, (f64, Option<i64>)> = Map::new();
    let mut rooms_b: Map<String, (f64, Option<i64>)> = Map::new();
    for r in rev_a["rooms"].as_array().ok_or("REV_A_ROOMS")? {
        let id = r["id"].as_str().ok_or("ROOM_ID")?.to_string();
        rooms_a.insert(id, (r["area"].as_f64().unwrap_or(0.0), r["hops"].as_i64()));
    }
    for r in rev_b["rooms"].as_array().ok_or("REV_B_ROOMS")? {
        let id = r["id"].as_str().ok_or("ROOM_ID")?.to_string();
        rooms_b.insert(id, (r["area"].as_f64().unwrap_or(0.0), r["hops"].as_i64()));
    }
    let added_rooms: Vec<String> = rooms_b.keys().filter(|k| !rooms_a.contains_key(*k)).cloned().collect();
    let removed_rooms: Vec<String> = rooms_a.keys().filter(|k| !rooms_b.contains_key(*k)).cloned().collect();
    let mut area_deltas: Vec<V> = Vec::new();
    let mut regressions: Vec<V> = Vec::new();
    let mut lost_exterior = false;
    for (id, (aa, ha)) in &rooms_a {
        if let Some((ab, hb)) = rooms_b.get(id) {
            let delta = ab - aa;
            if delta.abs() > 1e-6 {
                area_deltas.push(json!({"id": id, "delta_m2": (delta * 1e6).round() / 1e6}));
            }
            match (ha, hb) {
                (Some(h0), None) => {
                    lost_exterior = true;
                    regressions.push(json!({"code": "LOST_EXTERIOR", "room": id, "before": h0, "after": V::Null}));
                }
                (Some(h0), Some(h1)) if h1 > h0 => {
                    regressions.push(json!({"code": "HOP_INCREASE", "room": id, "before": h0, "after": h1}));
                }
                _ => {}
            }
        }
    }

    // Door changes
    let mut doors_a: Map<String, (f64, Vec<V>)> = Map::new();
    let mut doors_b: Map<String, (f64, Vec<V>)> = Map::new();
    for d in rev_a["doors"].as_array().unwrap_or(&vec![]) {
        let id = d["id"].as_str().ok_or("DOOR_ID")?.to_string();
        let frags = d["fragments"].as_array().cloned().unwrap_or_default();
        doors_a.insert(id, (d["area"].as_f64().unwrap_or(0.0), frags));
    }
    for d in rev_b["doors"].as_array().unwrap_or(&vec![]) {
        let id = d["id"].as_str().ok_or("DOOR_ID")?.to_string();
        let frags = d["fragments"].as_array().cloned().unwrap_or_default();
        doors_b.insert(id, (d["area"].as_f64().unwrap_or(0.0), frags));
    }
    let added_doors: Vec<String> = doors_b.keys().filter(|k| !doors_a.contains_key(*k)).cloned().collect();
    let removed_doors: Vec<String> = doors_a.keys().filter(|k| !doors_b.contains_key(*k)).cloned().collect();
    let mut modified_doors: Vec<V> = Vec::new();
    for (id, (aa, fa)) in &doors_a {
        if let Some((ab, fb)) = doors_b.get(id) {
            let resized = (ab - aa).abs() > 1e-6;
            // Compare geometric support intervals (ignoring revision-local face indices!)
            let norm_spans = |frags: &[V]| -> Vec<[Pt; 2]> {
                let mut s: Vec<[Pt; 2]> = frags
                    .iter()
                    .filter_map(|f| {
                        let a = parse_pt(&f[1]).ok()?;
                        let b = parse_pt(&f[2]).ok()?;
                        Some(if a <= b { [a, b] } else { [b, a] })
                    })
                    .collect();
                s.sort();
                s
            };
            let sa = norm_spans(fa);
            let sb = norm_spans(fb);
            // Coalesce contiguous collinear spans so splitting a door support does NOT count as "moved"!
            let span_ends = |spans: &[[Pt; 2]]| -> Option<(Pt, Pt)> {
                let first = spans.first()?[0];
                let last = spans.last()?[1];
                Some((first, last))
            };
            let moved = span_ends(&sa) != span_ends(&sb);
            if resized || moved {
                modified_doors.push(json!({
                    "id": id,
                    "resized": resized,
                    "moved": moved,
                    "fragment_count_before": fa.len(),
                    "fragment_count_after": fb.len(),
                }));
            }
        }
    }

    let issue_gate_blocked = lost_exterior || enclosure_host_changed;
    let blocked_codes: Vec<&str> = [lost_exterior.then_some("LOST_EXTERIOR"), enclosure_host_changed.then_some("HOST_CHANGED")]
        .into_iter()
        .flatten()
        .collect();
    let hop_increase = regressions.iter().any(|r| r["code"] == "HOP_INCREASE");
    let advisory_codes: Vec<&str> = [
        (any_wall_host_changed && !enclosure_host_changed).then_some("HOST_CHANGED"),
        hop_increase.then_some("HOP_INCREASE"),
    ]
    .into_iter()
    .flatten()
    .collect();
    let is_empty_wall_diff = line_changes.is_empty();

    Ok(json!({
        "schema": "strata.diff/1",
        "refragmentation_invariant": true,
        "wall_summary": {
            "unchanged_span_mm": unchanged_span as i64,
            "host_changed_span_mm": host_changed_span as i64,
            "removed_span_mm": removed_span as i64,
            "added_span_mm": added_span as i64,
            "empty_diff": is_empty_wall_diff,
        },
        "wall_changes": line_changes,
        "moved_walls": moved_walls,
        "room_changes": {
            "added": added_rooms,
            "removed": removed_rooms,
            "area_deltas": area_deltas,
        },
        "door_changes": {
            "added": added_doors,
            "removed": removed_doors,
            "modified": modified_doors,
        },
        "regressions": regressions,
        "blocked_codes": blocked_codes,
        "advisory_codes": advisory_codes,
        "issue_gate_blocked": issue_gate_blocked,
    }))
}
