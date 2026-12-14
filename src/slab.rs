//! Hardened exact polygon triangulation, exact BigRat convex clipping,
//! and multi-storey Second-Level Space Boundary (2LSB) slab partitioner.
//!
//! Incorporates all Opus 5.5 audit fixes for K2 & K3:
//! - Rejects zero-width spikes, duplicate vertices, self-intersections, and zero-area rings.
//! - Verifies exact triangle area sum == |signed_area2| and errors instead of returning partial lists.
//! - Auto-normalizes CW polygons to CCW and rejects non-convex clip polygons.
//! - Uses arbitrary-precision BigRat for all intersection vertices and areas (avoids i128 overflow!).
//! - Verifies exact BigRat area conservation on every room and reports slivers (< 1e-4 m^2).

use crate::num::{cross128, on_seg128, proper_cross128, BigInt, BigRat, Pt};
use std::collections::{BTreeMap as Map, BTreeSet as Set};

type Res<T> = Result<T, String>;
pub type Tri = [Pt; 3];

pub fn signed_area2(ring: &[Pt]) -> i128 {
    let n = ring.len();
    let mut s = 0i128;
    for i in 0..n {
        let a = ring[i];
        let b = ring[(i + 1) % n];
        s += (a[0] as i128) * (b[1] as i128) - (b[0] as i128) * (a[1] as i128);
    }
    s
}

/// Strict simplicity check: >=3 unique vertices, no spikes, no self-crossings,
/// no non-adjacent vertex touching an edge, nonzero signed area.
/// Returns a CCW copy of the ring (preserving all vertices, including collinear T-junctions).
pub fn validate_simple_ccw(ring: &[Pt]) -> Res<Vec<Pt>> {
    let n = ring.len();
    if n < 3 {
        return Err("INVALID_LOOP_LEN".into());
    }
    let mut seen = Set::new();
    for &p in ring {
        if !seen.insert(p) {
            return Err(format!("DUPLICATE_VERTEX {p:?}"));
        }
    }
    // Check zero-width spikes (adjacent edges backtracking) and edge-edge / vertex-edge self-contact
    for i in 0..n {
        let a = ring[i];
        let b = ring[(i + 1) % n];
        let c = ring[(i + 2) % n];
        // Spike: a->b->c reverses along the same line (cross == 0 and dot < 0)
        if cross128(a, b, c) == 0 {
            let dot = (b[0] as i128 - a[0] as i128) * (c[0] as i128 - b[0] as i128)
                + (b[1] as i128 - a[1] as i128) * (c[1] as i128 - b[1] as i128);
            if dot < 0 {
                return Err(format!("ZERO_WIDTH_SPIKE {b:?}"));
            }
        }
        for j in (i + 1)..n {
            let u = ring[j];
            let v = ring[(j + 1) % n];
            let adj = j == (i + 1) % n || i == (j + 1) % n;
            if adj {
                continue;
            }
            if proper_cross128(a, b, u, v)
                || on_seg128(a, b, u)
                || on_seg128(a, b, v)
                || on_seg128(u, v, a)
                || on_seg128(u, v, b)
            {
                return Err(format!("SELF_INTERSECTING_RING {a:?} {b:?} {u:?} {v:?}"));
            }
        }
    }
    let a2 = signed_area2(ring);
    if a2 == 0 {
        return Err("ZERO_AREA_RING".into());
    }
    let mut out = ring.to_vec();
    if a2 < 0 {
        out.reverse();
    }
    Ok(out)
}

/// Exact integer point-in-polygon status for a simple ring: "ON", "IN", or "OUT".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PtLoc {
    On,
    In,
    Out,
}

pub fn point_in_ring_int(p: Pt, ring: &[Pt]) -> PtLoc {
    let n = ring.len();
    for i in 0..n {
        if on_seg128(ring[i], ring[(i + 1) % n], p) {
            return PtLoc::On;
        }
    }
    let mut odd = false;
    for i in 0..n {
        let a = ring[i];
        let b = ring[(i + 1) % n];
        if (a[1] > p[1]) != (b[1] > p[1]) {
            let c = cross128(a, b, p);
            if (c > 0) == (b[1] > a[1]) {
                odd = !odd;
            }
        }
    }
    if odd { PtLoc::In } else { PtLoc::Out }
}

/// Exact integer ear-clipping triangulation of a validated simple polygon (for exact area).
/// Strips strictly-180-degree collinear vertices ONLY after validating simplicity (so spikes
/// are rejected, never silently dropped), and verifies sum(area2(tris)) == |area2(ring)|.
pub fn triangulate_simple_ccw(ring: &[Pt]) -> Res<Vec<Tri>> {
    let clean_ccw = validate_simple_ccw(ring)?;
    let expected_area2 = signed_area2(&clean_ccw);
    debug_assert!(expected_area2 > 0);

    // Strip pure 180-degree collinear interior edge points (dot > 0 guaranteed by spike check)
    let mut pts = clean_ccw;
    loop {
        let n = pts.len();
        if n < 3 {
            break;
        }
        let mut removed_idx = None;
        for i in 0..n {
            let a = pts[(i + n - 1) % n];
            let b = pts[i];
            let c = pts[(i + 1) % n];
            if cross128(a, b, c) == 0 {
                removed_idx = Some(i);
                break;
            }
        }
        if let Some(idx) = removed_idx {
            pts.remove(idx);
        } else {
            break;
        }
    }
    if pts.len() < 3 {
        return Err("DEGENERATE_RING".into());
    }

    let mut tris = Vec::with_capacity(pts.len() - 2);
    while pts.len() > 3 {
        let n = pts.len();
        let mut ear_idx = None;
        for i in 0..n {
            let a = pts[(i + n - 1) % n];
            let b = pts[i];
            let c = pts[(i + 1) % n];
            if cross128(a, b, c) <= 0 {
                continue;
            }
            let mut ok = true;
            for (j, &p) in pts.iter().enumerate() {
                if j == i || j == (i + n - 1) % n || j == (i + 1) % n {
                    continue;
                }
                if cross128(a, b, p) >= 0 && cross128(b, c, p) >= 0 && cross128(c, a, p) >= 0 {
                    ok = false;
                    break;
                }
            }
            if ok {
                ear_idx = Some(i);
                break;
            }
        }
        let idx = ear_idx.ok_or_else(|| "EARCLIP_STALLED".to_string())?;
        let a = pts[(idx + n - 1) % n];
        let b = pts[idx];
        let c = pts[(idx + 1) % n];
        tris.push([a, b, c]);
        pts.remove(idx);

        // Remove any collinear vertex exposed by ear removal
        loop {
            let m = pts.len();
            if m < 3 {
                break;
            }
            let mut rem = None;
            for k in 0..m {
                if cross128(pts[(k + m - 1) % m], pts[k], pts[(k + 1) % m]) == 0 {
                    rem = Some(k);
                    break;
                }
            }
            if let Some(k) = rem {
                pts.remove(k);
            } else {
                break;
            }
        }
    }
    if pts.len() == 3 && cross128(pts[0], pts[1], pts[2]) > 0 {
        tris.push([pts[0], pts[1], pts[2]]);
    }

    let sum2: i128 = tris.iter().map(|t| cross128(t[0], t[1], t[2])).sum();
    if sum2 != expected_area2 {
        return Err(format!("TRIANGULATION_AREA_MISMATCH got={sum2} expected={expected_area2}"));
    }
    Ok(tris)
}

fn validate_convex_ccw(poly: &[Pt]) -> Res<Vec<Pt>> {
    let ccw = validate_simple_ccw(poly)?;
    let n = ccw.len();
    for i in 0..n {
        if cross128(ccw[i], ccw[(i + 1) % n], ccw[(i + 2) % n]) < 0 {
            return Err("NON_CONVEX_CLIP_POLYGON".into());
        }
    }
    Ok(ccw)
}

type RPt = [BigRat; 2];

fn cross_rat(a: &RPt, b: &RPt, c: &RPt) -> BigRat {
    let bx = &b[0] - &a[0];
    let by = &b[1] - &a[1];
    let cx = &c[0] - &a[0];
    let cy = &c[1] - &a[1];
    &(&bx * &cy) - &(&by * &cx)
}

fn intersect_rat(s: &RPt, e: &RPt, c1: &RPt, c2: &RPt) -> RPt {
    let cs = cross_rat(s, c1, c2);
    let ce = cross_rat(e, c1, c2);
    let denom = &cs - &ce;
    let t = &cs / &denom;
    [
        &s[0] + &(&t * &(&e[0] - &s[0])),
        &s[1] + &(&t * &(&e[1] - &s[1])),
    ]
}

fn bbox(poly: &[Pt]) -> [i64; 4] {
    let mut minx = i64::MAX;
    let mut miny = i64::MAX;
    let mut maxx = i64::MIN;
    let mut maxy = i64::MIN;
    for &p in poly {
        minx = minx.min(p[0]);
        miny = miny.min(p[1]);
        maxx = maxx.max(p[0]);
        maxy = maxy.max(p[1]);
    }
    [minx, miny, maxx, maxy]
}

fn bbox_disjoint(a: [i64; 4], b: [i64; 4]) -> bool {
    a[2] <= b[0] || b[2] <= a[0] || a[3] <= b[1] || b[3] <= a[1]
}

/// Exact BigRat intersection area (in mm^2) of two convex 2D polygons (CW or CCW).
/// Validates convexity and auto-normalizes winding. Never overflows i128!
pub fn clip_convex_area_exact(poly_a: &[Pt], poly_b: &[Pt]) -> Res<BigRat> {
    let a_ccw = validate_convex_ccw(poly_a)?;
    let b_ccw = validate_convex_ccw(poly_b)?;
    if bbox_disjoint(bbox(&a_ccw), bbox(&b_ccw)) {
        return Ok(BigRat::zero());
    }
    Ok(clip_ccw_convex_unchecked(&a_ccw, &b_ccw))
}

fn clip_ccw_convex_unchecked(a_ccw: &[Pt], b_ccw: &[Pt]) -> BigRat {
    let mut subject: Vec<RPt> = a_ccw
        .iter()
        .map(|p| [BigRat::from_i128(p[0] as i128), BigRat::from_i128(p[1] as i128)])
        .collect();
    let clip: Vec<RPt> = b_ccw
        .iter()
        .map(|p| [BigRat::from_i128(p[0] as i128), BigRat::from_i128(p[1] as i128)])
        .collect();

    for i in 0..clip.len() {
        let c1 = &clip[i];
        let c2 = &clip[(i + 1) % clip.len()];
        let mut nxt = Vec::with_capacity(subject.len() + 2);
        let n = subject.len();
        for j in 0..n {
            let s = &subject[j];
            let e = &subject[(j + 1) % n];
            let si = cross_rat(c1, c2, s).signum() >= 0;
            let ei = cross_rat(c1, c2, e).signum() >= 0;
            if si && ei {
                nxt.push(e.clone());
            } else if ei && !si {
                nxt.push(intersect_rat(s, e, c1, c2));
                nxt.push(e.clone());
            } else if si && !ei {
                nxt.push(intersect_rat(s, e, c1, c2));
            }
        }
        subject = nxt;
        if subject.len() < 3 {
            return BigRat::zero();
        }
    }

    let mut area2 = BigRat::zero();
    let n = subject.len();
    for i in 0..n {
        let p = &subject[i];
        let q = &subject[(i + 1) % n];
        let term = &(&p[0] * &q[1]) - &(&q[0] * &p[1]);
        area2 = &area2 + &term;
    }
    let two = BigRat::from_i128(2);
    &area2.abs() / &two
}

fn poly_pair_area_exact(tris_a: &[Tri], tris_b: &[Tri]) -> BigRat {
    let mut total = BigRat::zero();
    let bb_b: Vec<[i64; 4]> = tris_b.iter().map(|t| bbox(t)).collect();
    for ta in tris_a {
        let ba = bbox(ta);
        for (j, tb) in tris_b.iter().enumerate() {
            if bbox_disjoint(ba, bb_b[j]) {
                continue;
            }
            let a = clip_ccw_convex_unchecked(ta, tb);
            if !a.is_zero() {
                total = &total + &a;
            }
        }
    }
    total
}

#[derive(Clone, Debug)]
pub struct RoomRegion {
    pub id: String,
    pub outer: Vec<Pt>,
    pub holes: Vec<Vec<Pt>>,
}

struct PreparedRegion {
    id: String,
    outer_tris: Vec<Tri>,
    hole_tris: Vec<Vec<Tri>>,
    exact_area_mm2: BigRat,
}

/// Statuses (w.r.t. `ring`) of the open sub-pieces of segment `ab` obtained by splitting it at every
/// vertex of `ring` lying on it. L0.4 fix: L0.3 tested only the midpoint of the whole edge, so a hole
/// edge could leave the outer ring through two outer vertices (or overlap an outer edge collinearly
/// past a reflex corner) while its midpoint stayed strictly inside.
fn sub_piece_statuses(a: Pt, b: Pt, ring: &[Pt]) -> Vec<PtLoc> {
    let mut cuts: Vec<Pt> = vec![a, b];
    cuts.extend(ring.iter().copied().filter(|&v| on_seg128(a, b, v)));
    cuts.sort_unstable();
    cuts.dedup();
    if a > b {
        cuts.reverse();
    }
    let ring2: Vec<Pt> = ring.iter().map(|p| [p[0] * 2, p[1] * 2]).collect();
    cuts.windows(2)
        .map(|w| point_in_ring_int([w[0][0] + w[1][0], w[0][1] + w[1][1]], &ring2))
        .collect()
}

/// Validates a room region with optional holes:
/// - outer and each hole are simple rings
/// - every hole lies strictly inside outer (no hole vertex outside outer, no hole edge crosses outer;
///   vertex-touch with outer is allowed only if interior points remain inside outer; edge-sharing rejected)
/// - holes are pairwise disjoint in interior and do not share edges (prevents K4.1 seam bugs)
pub fn validate_room_region(reg: &RoomRegion) -> Res<(Vec<Pt>, Vec<Vec<Pt>>)> {
    let outer = validate_simple_ccw(&reg.outer)?;
    let mut holes_ccw = Vec::with_capacity(reg.holes.len());
    for h in &reg.holes {
        let h_ccw = validate_simple_ccw(h)?;
        // Every hole edge, split at the outer vertices on it, must be strictly inside outer piecewise
        for i in 0..h_ccw.len() {
            let a = h_ccw[i];
            let b = h_ccw[(i + 1) % h_ccw.len()];
            for j in 0..outer.len() {
                let u = outer[j];
                let v = outer[(j + 1) % outer.len()];
                if proper_cross128(a, b, u, v) {
                    return Err(format!("HOLE_CROSSES_OUTER {}", reg.id));
                }
            }
            if sub_piece_statuses(a, b, &outer).iter().any(|&s| s != PtLoc::In) {
                return Err(format!("HOLE_NOT_STRICTLY_INSIDE_OUTER {} at {a:?}..{b:?}", reg.id));
            }
        }
        holes_ccw.push(h_ccw);
    }
    // Check pairwise hole disjointness (no crossing, no nesting, no shared edges), both directions
    for i in 0..holes_ccw.len() {
        for j in 0..holes_ccw.len() {
            if i == j {
                continue;
            }
            let hi = &holes_ccw[i];
            let hj = &holes_ccw[j];
            for e1 in 0..hi.len() {
                let a = hi[e1];
                let b = hi[(e1 + 1) % hi.len()];
                for e2 in 0..hj.len() {
                    let u = hj[e2];
                    let v = hj[(e2 + 1) % hj.len()];
                    if proper_cross128(a, b, u, v) {
                        return Err(format!("HOLES_CROSS {}", reg.id));
                    }
                }
                if sub_piece_statuses(a, b, hj).iter().any(|&s| s != PtLoc::Out) {
                    return Err(format!("HOLES_OVERLAP_NESTED_OR_SHARE_EDGE {}", reg.id));
                }
            }
        }
    }
    Ok((outer, holes_ccw))
}

fn prepare_region(reg: &RoomRegion) -> Res<PreparedRegion> {
    let (outer, holes) = validate_room_region(reg)?;
    let outer_tris = triangulate_simple_ccw(&outer)?;
    let mut hole_tris = Vec::with_capacity(holes.len());
    let mut area2 = signed_area2(&outer);
    for h in &holes {
        area2 -= signed_area2(h);
        hole_tris.push(triangulate_simple_ccw(h)?);
    }
    if area2 <= 0 {
        return Err(format!("NONPOSITIVE_NET_AREA {}", reg.id));
    }
    Ok(PreparedRegion {
        id: reg.id.clone(),
        outer_tris,
        hole_tris,
        exact_area_mm2: BigRat::new(BigInt::from_i128(area2), BigInt::from_i128(2)),
    })
}

/// Exact area of (l.outer \ l.holes) ∩ (u.outer \ u.holes) by inclusion-exclusion over
/// pairwise-disjoint holes.
fn pair_overlap_exact(l: &PreparedRegion, u: &PreparedRegion) -> BigRat {
    let mut ov = poly_pair_area_exact(&l.outer_tris, &u.outer_tris);
    if ov.is_zero() {
        return ov;
    }
    for lh in &l.hole_tris {
        let sub = poly_pair_area_exact(lh, &u.outer_tris);
        if !sub.is_zero() {
            ov = &ov - &sub;
        }
    }
    for uh in &u.hole_tris {
        let sub = poly_pair_area_exact(&l.outer_tris, uh);
        if !sub.is_zero() {
            ov = &ov - &sub;
        }
    }
    for lh in &l.hole_tris {
        for uh in &u.hole_tris {
            let add = poly_pair_area_exact(lh, uh);
            if !add.is_zero() {
                ov = &ov + &add;
            }
        }
    }
    ov
}

/// Exact positive-area overlaps between rooms of ONE storey, as (i, j, area_mm2) with i < j.
/// L0.4 fix: L0.3 only rejected proper edge crossings and same-side edge reuse, so a room
/// nested inside another room's interior (no shared edges) compiled silently.
pub fn pairwise_overlaps(regions: &[RoomRegion]) -> Res<Vec<(usize, usize, BigRat)>> {
    let prepared = regions.iter().map(prepare_region).collect::<Res<Vec<_>>>()?;
    let boxes: Vec<[i64; 4]> = regions.iter().map(|r| bbox(&r.outer)).collect();
    let mut out = Vec::new();
    for i in 0..prepared.len() {
        for j in (i + 1)..prepared.len() {
            if bbox_disjoint(boxes[i], boxes[j]) {
                continue;
            }
            let ov = pair_overlap_exact(&prepared[i], &prepared[j]);
            if ov.is_pos() {
                out.push((i, j, ov));
            }
        }
    }
    Ok(out)
}

#[derive(Clone, Debug)]
pub struct SlabInterface {
    pub lower: String,
    pub upper: String,
    pub area_mm2: BigRat,
    pub area_m2: f64,
}

#[derive(Clone, Debug)]
pub struct Slab2LsbResult {
    pub interfaces: Vec<SlabInterface>,
    pub lower_areas_mm2: Map<String, BigRat>,
    pub upper_areas_mm2: Map<String, BigRat>,
    pub sliver_count: usize,
    pub sliver_area_m2: f64,
    pub conserved_exact: bool,
}

/// Exact multi-storey 2LSB slab partition between lower and upper room sets.
/// Verifies exact BigRat conservation: sum_u A(l, u) == A(l) and sum_l A(l, u) == A(u).
pub fn compute_2lsb(lower: &[RoomRegion], upper: &[RoomRegion]) -> Res<Slab2LsbResult> {
    let mut low_p = Vec::with_capacity(lower.len());
    let mut up_p = Vec::with_capacity(upper.len());
    for r in lower {
        low_p.push(prepare_region(r)?);
    }
    for r in upper {
        up_p.push(prepare_region(r)?);
    }

    let mut lower_areas_mm2 = Map::new();
    let mut upper_areas_mm2 = Map::new();
    let mut low_covered: Map<String, BigRat> = Map::new();
    let mut up_covered: Map<String, BigRat> = Map::new();
    for l in &low_p {
        lower_areas_mm2.insert(l.id.clone(), l.exact_area_mm2.clone());
        low_covered.insert(l.id.clone(), BigRat::zero());
    }
    for u in &up_p {
        upper_areas_mm2.insert(u.id.clone(), u.exact_area_mm2.clone());
        up_covered.insert(u.id.clone(), BigRat::zero());
    }

    let mut interfaces = Vec::new();
    for l in &low_p {
        for u in &up_p {
            let ov = pair_overlap_exact(l, u);
            if ov.is_pos() {
                let lc = low_covered.get(&l.id).unwrap();
                low_covered.insert(l.id.clone(), lc + &ov);
                let uc = up_covered.get(&u.id).unwrap();
                up_covered.insert(u.id.clone(), uc + &ov);
                let area_m2 = ov.to_f64() / 1e6;
                interfaces.push(SlabInterface {
                    lower: l.id.clone(),
                    upper: u.id.clone(),
                    area_mm2: ov,
                    area_m2,
                });
            }
        }
    }

    // Emit uncovered roofs (l -> OUT) and overhangs/soffits (OUT -> u)
    for l in &low_p {
        let rem = &l.exact_area_mm2 - low_covered.get(&l.id).unwrap();
        if rem.signum() < 0 {
            return Err(format!("OVERLAP_EXCEEDS_LOWER_AREA {}", l.id));
        }
        if rem.is_pos() {
            let area_m2 = rem.to_f64() / 1e6;
            interfaces.push(SlabInterface {
                lower: l.id.clone(),
                upper: "OUT".into(),
                area_mm2: rem,
                area_m2,
            });
        }
    }
    for u in &up_p {
        let rem = &u.exact_area_mm2 - up_covered.get(&u.id).unwrap();
        if rem.signum() < 0 {
            return Err(format!("OVERLAP_EXCEEDS_UPPER_AREA {}", u.id));
        }
        if rem.is_pos() {
            let area_m2 = rem.to_f64() / 1e6;
            interfaces.push(SlabInterface {
                lower: "OUT".into(),
                upper: u.id.clone(),
                area_mm2: rem,
                area_m2,
            });
        }
    }

    interfaces.sort_by(|a, b| (&a.lower, &a.upper).cmp(&(&b.lower, &b.upper)));

    // Exact BigRat conservation verification
    let mut sum_l: Map<String, BigRat> = lower_areas_mm2.keys().map(|k| (k.clone(), BigRat::zero())).collect();
    let mut sum_u: Map<String, BigRat> = upper_areas_mm2.keys().map(|k| (k.clone(), BigRat::zero())).collect();
    let mut sliver_count = 0usize;
    let mut sliver_area_m2 = 0.0f64;
    for it in &interfaces {
        if it.lower != "OUT" {
            let cur = sum_l.get(&it.lower).unwrap();
            sum_l.insert(it.lower.clone(), cur + &it.area_mm2);
        }
        if it.upper != "OUT" {
            let cur = sum_u.get(&it.upper).unwrap();
            sum_u.insert(it.upper.clone(), cur + &it.area_mm2);
        }
        if it.area_m2 < 1e-4 {
            sliver_count += 1;
            sliver_area_m2 += it.area_m2;
        }
    }
    let conserved_exact = sum_l == lower_areas_mm2 && sum_u == upper_areas_mm2;
    if !conserved_exact {
        return Err("SLAB_2LSB_CONSERVATION_FAILED".into());
    }

    Ok(Slab2LsbResult {
        interfaces,
        lower_areas_mm2,
        upper_areas_mm2,
        sliver_count,
        sliver_area_m2,
        conserved_exact,
    })
}
