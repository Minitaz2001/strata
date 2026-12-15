//! `strata.separations/1`: exact BigRat fire-compartment & occupancy-separation matrix (L0.7).
//!
//! Ported from audited kernel S4K3:
//! - Checks BOTH horizontal shared walls (exact BigRat area) and vertical 2LSB slab interfaces.
//! - Supports exact decimal rational `fire_rating_hr` and integer `stc` on:
//!   - `storeys[].slab_rating_hr` / `slab_stc` (default rating of ceiling slab above storey k)
//!   - `storeys[].wall_ratings[]` (`{rooms: [a, b], fire_rating_hr?, stc?}`)
//!   - `code.separations[]` (`{between: [occ_a, occ_b], fire_rating_hr?, min_stc?}`)
//! - Partitions rooms into fire compartments (connected across interfaces below threshold or unrated)
//!   and emits exact-area violation records (`area_mm2_rat`).

use crate::ibc::decimal_rational;
use crate::num::{BigInt, BigRat};
use serde_json::{json, Value as V};
use std::collections::BTreeMap as Map;

type Res<T> = Result<T, String>;

#[derive(Clone, Debug, Default)]
pub struct RatingSpec {
    pub fire_rating_hr: Option<BigRat>,
    pub stc: Option<i64>,
}

#[derive(Clone, Debug)]
pub struct SeparationRule {
    pub occ_a: String,
    pub occ_b: String,
    pub fire_rating_hr: Option<BigRat>,
    pub min_stc: Option<i64>,
}

#[derive(Clone, Debug)]
pub struct SeparationInterface {
    pub kind: &'static str, // "wall" | "slab_2lsb"
    pub location: V,        // storey id or [lo_storey, hi_storey]
    pub room_a: usize,      // 0-based global room index
    pub room_b: usize,      // 0-based global room index
    pub area_mm2: BigRat,
    pub rating: RatingSpec,
}

/// Parse non-negative exact decimal rational (`>= 0`, `<= 1000`).
pub fn parse_rating_hr(v: &V, ctx: &str) -> Res<BigRat> {
    let f = v.as_f64().filter(|x| x.is_finite() && *x >= 0.0 && *x <= 1000.0).ok_or_else(|| format!("BAD_FIRE_RATING {ctx}={v}"))?;
    if f == 0.0 {
        return Ok(BigRat::zero());
    }
    let (n, d) = decimal_rational(f).ok_or_else(|| format!("BAD_FIRE_RATING {ctx}={v}"))?;
    Ok(BigRat::new(BigInt::from_i128(n), BigInt::from_i128(d)))
}

pub fn parse_stc(v: &V, ctx: &str) -> Res<i64> {
    v.as_i64().filter(|x| (0..=200).contains(x)).ok_or_else(|| format!("BAD_STC {ctx}={v}"))
}

pub fn parse_code_separations(v: &V) -> Res<Vec<SeparationRule>> {
    if v.is_null() {
        return Ok(Vec::new());
    }
    let arr = v.as_array().ok_or("BAD_CODE_SEPARATIONS must be an array")?;
    let mut rules = Vec::with_capacity(arr.len());
    for (idx, item) in arr.iter().enumerate() {
        let obj = item.as_object().ok_or_else(|| format!("BAD_CODE_SEPARATION[{idx}] must be an object"))?;
        for k in obj.keys() {
            if !matches!(k.as_str(), "between" | "fire_rating_hr" | "min_stc") {
                return Err(format!("UNKNOWN_SEPARATION_FIELD {k} (between, fire_rating_hr, min_stc)"));
            }
        }
        let bet = obj.get("between").and_then(|x| x.as_array()).ok_or_else(|| format!("BAD_CODE_SEPARATION[{idx}] between must be [occ_a, occ_b]"))?;
        if bet.len() != 2 {
            return Err(format!("BAD_CODE_SEPARATION[{idx}] between must have 2 occupancies"));
        }
        let occ_a = bet[0].as_str().filter(|s| !s.is_empty() && s.len() <= 64).ok_or_else(|| format!("BAD_CODE_SEPARATION[{idx}] occupancy"))?;
        let occ_b = bet[1].as_str().filter(|s| !s.is_empty() && s.len() <= 64).ok_or_else(|| format!("BAD_CODE_SEPARATION[{idx}] occupancy"))?;
        let fire_rating_hr = match obj.get("fire_rating_hr") {
            None | Some(V::Null) => None,
            Some(x) => Some(parse_rating_hr(x, &format!("code.separations[{idx}].fire_rating_hr"))?),
        };
        let min_stc = match obj.get("min_stc") {
            None | Some(V::Null) => None,
            Some(x) => Some(parse_stc(x, &format!("code.separations[{idx}].min_stc"))?),
        };
        if fire_rating_hr.is_none() && min_stc.is_none() {
            return Err(format!("BAD_CODE_SEPARATION[{idx}] must specify fire_rating_hr and/or min_stc"));
        }
        let (oa, ob) = if occ_a <= occ_b { (occ_a.to_string(), occ_b.to_string()) } else { (occ_b.to_string(), occ_a.to_string()) };
        rules.push(SeparationRule { occ_a: oa, occ_b: ob, fire_rating_hr, min_stc });
    }
    Ok(rules)
}

pub fn parse_storey_ratings(
    s: &V,
    sid: &str,
    room_ids: &[String],
) -> Res<(Option<RatingSpec>, Map<(String, String), RatingSpec>)> {
    let mut slab_hr: Option<BigRat> = match &s["slab_rating_hr"] {
        V::Null => None,
        x => Some(parse_rating_hr(x, &format!("{sid}.slab_rating_hr"))?),
    };
    let mut slab_stc: Option<i64> = match &s["slab_stc"] {
        V::Null => None,
        x => Some(parse_stc(x, &format!("{sid}.slab_stc"))?),
    };
    if let Some(obj) = s["slab_rating"].as_object() {
        for k in obj.keys() {
            if !matches!(k.as_str(), "fire_rating_hr" | "stc") {
                return Err(format!("UNKNOWN_SLAB_RATING_FIELD {k} (fire_rating_hr, stc)"));
            }
        }
        if let Some(x) = obj.get("fire_rating_hr").filter(|x| !x.is_null()) {
            slab_hr = Some(parse_rating_hr(x, &format!("{sid}.slab_rating.fire_rating_hr"))?);
        }
        if let Some(x) = obj.get("stc").filter(|x| !x.is_null()) {
            slab_stc = Some(parse_stc(x, &format!("{sid}.slab_rating.stc"))?);
        }
    } else if !s["slab_rating"].is_null() {
        return Err(format!("BAD_SLAB_RATING {sid} must be an object"));
    }
    let slab_spec = if slab_hr.is_some() || slab_stc.is_some() {
        Some(RatingSpec { fire_rating_hr: slab_hr, stc: slab_stc })
    } else {
        None
    };

    let mut wall_map: Map<(String, String), RatingSpec> = Map::new();
    if let Some(arr) = s["wall_ratings"].as_array() {
        for (idx, item) in arr.iter().enumerate() {
            let obj = item.as_object().ok_or_else(|| format!("BAD_WALL_RATING {sid}[{idx}] must be an object"))?;
            for k in obj.keys() {
                if !matches!(k.as_str(), "rooms" | "fire_rating_hr" | "stc") {
                    return Err(format!("UNKNOWN_WALL_RATING_FIELD {k} (rooms, fire_rating_hr, stc)"));
                }
            }
            let rms = obj.get("rooms").and_then(|x| x.as_array()).ok_or_else(|| format!("BAD_WALL_RATING {sid}[{idx}] missing rooms"))?;
            if rms.len() != 2 {
                return Err(format!("BAD_WALL_RATING {sid}[{idx}] rooms must have 2 entries"));
            }
            let ra = rms[0].as_str().ok_or_else(|| format!("BAD_WALL_RATING {sid}[{idx}] room"))?;
            let rb = rms[1].as_str().ok_or_else(|| format!("BAD_WALL_RATING {sid}[{idx}] room"))?;
            if ra == rb || (ra != "OUT" && !room_ids.iter().any(|r| r == ra)) || (rb != "OUT" && !room_ids.iter().any(|r| r == rb)) {
                return Err(format!("BAD_WALL_RATING {sid}[{idx}] unknown or identical rooms [{ra}, {rb}]"));
            }
            let fire_rating_hr = match obj.get("fire_rating_hr") {
                None | Some(V::Null) => None,
                Some(x) => Some(parse_rating_hr(x, &format!("{sid}.wall_ratings[{idx}].fire_rating_hr"))?),
            };
            let stc = match obj.get("stc") {
                None | Some(V::Null) => None,
                Some(x) => Some(parse_stc(x, &format!("{sid}.wall_ratings[{idx}].stc"))?),
            };
            if fire_rating_hr.is_none() && stc.is_none() {
                return Err(format!("BAD_WALL_RATING {sid}[{idx}] must specify fire_rating_hr and/or stc"));
            }
            let key = if ra <= rb { (ra.to_string(), rb.to_string()) } else { (rb.to_string(), ra.to_string()) };
            if wall_map.insert(key.clone(), RatingSpec { fire_rating_hr, stc }).is_some() {
                return Err(format!("DUPLICATE_WALL_RATING {sid} {:?}", key));
            }
        }
    } else if !s["wall_ratings"].is_null() {
        return Err(format!("BAD_WALL_RATINGS {sid} must be an array"));
    }

    Ok((slab_spec, wall_map))
}

pub fn analyze_separations(
    room_ids: &[String],
    occupancies: &[Option<String>],
    interfaces: &[SeparationInterface],
    rules: &[SeparationRule],
) -> V {
    let nr = room_ids.len();
    let mut rule_map: Map<(String, String), (Option<BigRat>, Option<i64>)> = Map::new();
    for r in rules {
        let key = if r.occ_a <= r.occ_b { (r.occ_a.clone(), r.occ_b.clone()) } else { (r.occ_b.clone(), r.occ_a.clone()) };
        let entry = rule_map.entry(key).or_insert((None, None));
        if let Some(hr) = &r.fire_rating_hr {
            if !hr.is_zero() {
                entry.0 = Some(match &entry.0 {
                    Some(cur) if cur >= hr => cur.clone(),
                    _ => hr.clone(),
                });
            }
        }
        if let Some(stc) = r.min_stc {
            entry.1 = Some(entry.1.map_or(stc, |cur| cur.max(stc)));
        }
    }

    let mut parent: Vec<usize> = (0..nr).collect();
    fn find(p: &mut [usize], mut x: usize) -> usize {
        while p[x] != x {
            p[x] = p[p[x]];
            x = p[x];
        }
        x
    }
    fn unite(p: &mut [usize], a: usize, b: usize, ids: &[String]) {
        let ra = find(p, a);
        let rb = find(p, b);
        if ra != rb {
            if ids[ra] < ids[rb] {
                p[rb] = ra;
            } else {
                p[ra] = rb;
            }
        }
    }

    let mut violations: Vec<(String, [String; 2], V)> = Vec::new();
    let mut total_viol_area = BigRat::zero();
    let mut n_walls = 0usize;
    let mut n_slabs = 0usize;

    for iface in interfaces {
        if iface.room_a == iface.room_b || iface.room_a >= nr || iface.room_b >= nr || !iface.area_mm2.is_pos() {
            continue;
        }
        if iface.kind == "wall" {
            n_walls += 1;
        } else {
            n_slabs += 1;
        }
        let actual_hr = iface.rating.fire_rating_hr.clone().unwrap_or_else(BigRat::zero);
        let actual_stc = iface.rating.stc;

        let oa = &occupancies[iface.room_a];
        let ob = &occupancies[iface.room_b];
        let req = match (oa, ob) {
            (Some(a), Some(b)) => {
                let key = if a <= b { (a.clone(), b.clone()) } else { (b.clone(), a.clone()) };
                rule_map.get(&key)
            }
            _ => None,
        };

        let mut fire_viol = false;
        let mut stc_viol = false;
        if let Some((req_hr_opt, req_stc_opt)) = req {
            if let Some(req_hr) = req_hr_opt {
                if &actual_hr < req_hr {
                    fire_viol = true;
                    unite(&mut parent, iface.room_a, iface.room_b, room_ids);
                }
            } else if actual_hr.is_zero() {
                unite(&mut parent, iface.room_a, iface.room_b, room_ids);
            }
            if let Some(min_stc) = req_stc_opt {
                if actual_stc.map_or(true, |s| s < *min_stc) {
                    stc_viol = true;
                }
            }
        } else if actual_hr.is_zero() {
            unite(&mut parent, iface.room_a, iface.room_b, room_ids);
        }

        if fire_viol || stc_viol {
            let (ra_id, rb_id) = (&room_ids[iface.room_a], &room_ids[iface.room_b]);
            let rooms_pair = if ra_id <= rb_id { [ra_id.clone(), rb_id.clone()] } else { [rb_id.clone(), ra_id.clone()] };
            let occ_a = oa.as_deref().unwrap_or("");
            let occ_b = ob.as_deref().unwrap_or("");
            let occ_pair = if occ_a <= occ_b { [occ_a, occ_b] } else { [occ_b, occ_a] };
            let (req_hr_opt, req_stc_opt) = req.unwrap();
            total_viol_area = &total_viol_area + &iface.area_mm2;
            violations.push((
                iface.kind.to_string(),
                rooms_pair.clone(),
                json!({
                    "kind": iface.kind,
                    "location": iface.location,
                    "rooms": rooms_pair,
                    "occupancies": occ_pair,
                    "area_mm2_rat": iface.area_mm2.as_dec_pair(),
                    "area_m2": iface.area_mm2.to_f64() / 1e6,
                    "required_hr": req_hr_opt.as_ref().map(|r| r.to_f64()),
                    "required_hr_rat": req_hr_opt.as_ref().map(|r| r.as_dec_pair()),
                    "actual_hr": iface.rating.fire_rating_hr.as_ref().map(|r| r.to_f64()),
                    "actual_hr_rat": iface.rating.fire_rating_hr.as_ref().map(|r| r.as_dec_pair()),
                    "min_stc": req_stc_opt,
                    "actual_stc": actual_stc,
                    "fire_violation": fire_viol,
                    "stc_violation": stc_viol,
                }),
            ));
        }
    }

    let mut groups: Map<usize, Vec<String>> = Map::new();
    for i in 0..nr {
        let rt = find(&mut parent, i);
        groups.entry(rt).or_default().push(room_ids[i].clone());
    }
    let mut compartments: Vec<Vec<String>> = groups
        .into_values()
        .map(|mut v| {
            v.sort();
            v
        })
        .collect();
    compartments.sort();
    violations.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let viol_json: Vec<V> = violations.into_iter().map(|v| v.2).collect();

    json!({
        "schema": "strata.separations/1",
        "pass": viol_json.is_empty(),
        "compartment_count": compartments.len(),
        "compartments": compartments,
        "violations": viol_json,
        "total_violation_area_mm2_rat": total_viol_area.as_dec_pair(),
        "total_violation_area_m2": total_viol_area.to_f64() / 1e6,
        "rules_count": rule_map.len(),
        "wall_interfaces_checked": n_walls,
        "slab_interfaces_checked": n_slabs,
    })
}
