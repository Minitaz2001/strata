//! Exact planar segment arrangements for gluing storeys across a shared slab plane (Strata L0.4).
//!
//! - `node_segments`: splits integer segments at every crossing (rational), T-junction and collinear
//!   overlap end, deduping overlaps. Ported from the hardened Python reference; the Nanbeige swarm
//!   draft of this routine (13/15 hidden) misclassified shared endpoints (p1 == q1 gives both
//!   cross products 0) as "collinear", and filled the GAP between collinear-but-disjoint segments.
//! - `LevelOverlay`: exact vertical (trapezoidal) decomposition of the noded arrangement. Every
//!   kept face is a convex trapezoid/triangle (a closed 2-disk), so the overlay is CW-valid by
//!   construction even where a lower room's ceiling minus the upper rooms would be an annulus.
//!   Faces are kept only if covered by a cell of the storey below and/or above.

use crate::num::{cross128, BigInt, BigRat, Pt};
use std::collections::{BTreeMap as Map, BTreeSet as Set};

type Res<T> = Result<T, String>;
pub type RPt = (BigRat, BigRat);

fn r(v: i64) -> BigRat {
    BigRat::from_i128(v as i128)
}

fn rpt(p: Pt) -> RPt {
    (r(p[0]), r(p[1]))
}

fn on_seg_int(a: Pt, b: Pt, p: Pt) -> bool {
    cross128(a, b, p) == 0
        && a[0].min(b[0]) <= p[0]
        && p[0] <= a[0].max(b[0])
        && a[1].min(b[1]) <= p[1]
        && p[1] <= a[1].max(b[1])
}

/// Noded arrangement edges (u < v lexicographically) of integer segments; exact, deduplicated.
pub fn node_segments(segs: &[(Pt, Pt)]) -> Vec<(RPt, RPt)> {
    let n = segs.len();
    let mut cuts: Vec<Set<RPt>> = segs.iter().map(|&(a, b)| [rpt(a), rpt(b)].into_iter().collect()).collect();
    // L0.9: x-sorted sweep over bounding boxes (each unordered pair once) instead of all ordered pairs
    let bb: Vec<[i64; 4]> = segs.iter().map(|&(a, b)| [a[0].min(b[0]), a[1].min(b[1]), a[0].max(b[0]), a[1].max(b[1])]).collect();
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by_key(|&i| bb[i][0]);
    for oi in 0..n {
        let i = order[oi];
        for &j in &order[oi + 1..] {
            if bb[j][0] > bb[i][2] {
                break;
            }
            if bb[j][1] > bb[i][3] || bb[j][3] < bb[i][1] {
                continue;
            }
            let ((a, b), (c, d)) = (segs[i], segs[j]);
            for p in [c, d] {
                if on_seg_int(a, b, p) {
                    cuts[i].insert(rpt(p));
                }
            }
            for p in [a, b] {
                if on_seg_int(c, d, p) {
                    cuts[j].insert(rpt(p));
                }
            }
            let d1 = cross128(a, b, c);
            let d2 = cross128(a, b, d);
            let d3 = cross128(c, d, a);
            let d4 = cross128(c, d, b);
            if d1.signum() * d2.signum() < 0 && d3.signum() * d4.signum() < 0 {
                let t = BigRat::new(BigInt::from_i128(d3), BigInt::from_i128(d3 - d4));
                let x = &r(a[0]) + &(&t * &r(b[0] - a[0]));
                let y = &r(a[1]) + &(&t * &r(b[1] - a[1]));
                cuts[i].insert((x.clone(), y.clone()));
                cuts[j].insert((x, y));
            }
        }
    }
    let mut out: Set<(RPt, RPt)> = Set::new();
    for c in cuts {
        // all cut points are on segment i, so lexicographic order is the order along it
        let pts: Vec<RPt> = c.into_iter().collect();
        for w in pts.windows(2) {
            out.insert((w[0].clone(), w[1].clone()));
        }
    }
    out.into_iter().collect()
}

/// Exact point-in-polygon for a rational point vs an integer ring.
/// Returns Some(true) strictly inside, Some(false) strictly outside, None on the boundary.
pub fn point_in_ring_rat(x: &BigRat, y: &BigRat, ring: &[Pt]) -> Option<bool> {
    let n = ring.len();
    let mut odd = false;
    for i in 0..n {
        let a = ring[i];
        let b = ring[(i + 1) % n];
        let (ax, ay, bx, by) = (r(a[0]), r(a[1]), r(b[0]), r(b[1]));
        let c = &(&(&bx - &ax) * &(y - &ay)) - &(&(&by - &ay) * &(x - &ax));
        let (lx, hx) = if a[0] <= b[0] { (&ax, &bx) } else { (&bx, &ax) };
        let (ly, hy) = if a[1] <= b[1] { (&ay, &by) } else { (&by, &ay) };
        if c.is_zero() && x >= lx && x <= hx && y >= ly && y <= hy {
            return None;
        }
        if (&ay > y) != (&by > y) {
            // edge straddles the horizontal line through the point
            if (c.signum() > 0) == (b[1] > a[1]) {
                odd = !odd;
            }
        }
    }
    Some(odd)
}

#[derive(Clone, Debug)]
pub struct OverlayFace {
    /// CCW vertex loop (local vertex ids)
    pub verts: Vec<usize>,
    /// (cell index in the storey BELOW the plane, cell index in the storey ABOVE)
    pub lower: Option<usize>,
    pub upper: Option<usize>,
    pub area2: BigRat,
}

#[derive(Clone, Debug)]
struct SlabSeg {
    yl: BigRat,
    yr: BigRat,
}

/// Exact trapezoidal overlay of one level (slab plane) of the building.
pub struct LevelOverlay {
    pub verts: Vec<RPt>,
    vmap: Map<RPt, usize>,
    pub edges: Map<(usize, usize), ()>,
    pub faces: Vec<OverlayFace>,
    xs: Vec<BigRat>,
    ys_at: Vec<Vec<BigRat>>,
}

fn y_at(a: Pt, b: Pt, x: &BigRat) -> BigRat {
    // non-vertical segment a-b evaluated at x (exact)
    let t = &(x - &r(a[0])) / &r(b[0] - a[0]);
    &r(a[1]) + &(&t * &r(b[1] - a[1]))
}

impl LevelOverlay {
    /// `segs`: every plan edge of the storeys below and above this plane (integer).
    /// `locate(x, y)` -> (cell below, cell above) for a strictly-interior face sample point.
    pub fn build<F>(segs: &[(Pt, Pt)], mut locate: F) -> Res<Self>
    where
        F: FnMut(&BigRat, &BigRat) -> Res<(Option<usize>, Option<usize>)>,
    {
        let mut uniq: Set<(Pt, Pt)> = Set::new();
        for &(a, b) in segs {
            if a == b {
                return Err("DEGENERATE_PLAN_EDGE".into());
            }
            uniq.insert((a.min(b), a.max(b)));
        }
        let segs: Vec<(Pt, Pt)> = uniq.into_iter().collect();
        let noded = node_segments(&segs);
        let mut xs_set: Set<BigRat> = Set::new();
        for (u, v) in &noded {
            xs_set.insert(u.0.clone());
            xs_set.insert(v.0.clone());
        }
        let xs: Vec<BigRat> = xs_set.into_iter().collect();

        let mut verts = Vec::new();
        let mut vmap: Map<RPt, usize> = Map::new();
        let mut ys_at: Vec<Vec<BigRat>> = Vec::with_capacity(xs.len());
        // L0.9: sweep in x; `segs` is sorted lexicographically, so a[0] <= b[0] and segments enter in a[0] order
        let mut by_left: Vec<usize> = (0..segs.len()).collect();
        by_left.sort_by_key(|&k| segs[k].0[0]);
        let mut next = 0usize;
        let mut active: Vec<usize> = Vec::new();
        for x in &xs {
            while next < by_left.len() && &r(segs[by_left[next]].0[0]) <= x {
                active.push(by_left[next]);
                next += 1;
            }
            active.retain(|&k| x <= &r(segs[k].1[0]));
            let mut ys: Set<BigRat> = Set::new();
            for &(a, b) in active.iter().map(|&k| &segs[k]) {
                if a[0] == b[0] {
                    if &r(a[0]) == x {
                        ys.insert(r(a[1]));
                        ys.insert(r(b[1]));
                    }
                } else if &r(a[0]) <= x && x <= &r(b[0]) {
                    ys.insert(y_at(a, b, x));
                }
            }
            let ys: Vec<BigRat> = ys.into_iter().collect();
            for y in &ys {
                let key = (x.clone(), y.clone());
                if !vmap.contains_key(&key) {
                    vmap.insert(key.clone(), verts.len());
                    verts.push(key);
                }
            }
            ys_at.push(ys);
        }

        let mut ov = LevelOverlay { verts, vmap, edges: Map::new(), faces: Vec::new(), xs, ys_at };
        let two = BigRat::from_i128(2);
        let four = BigRat::from_i128(4);
        let mut next = 0usize;
        let mut active: Vec<usize> = Vec::new();
        for i in 0..ov.xs.len().saturating_sub(1) {
            let (x0, x1) = (ov.xs[i].clone(), ov.xs[i + 1].clone());
            while next < by_left.len() && r(segs[by_left[next]].0[0]) <= x0 {
                active.push(by_left[next]);
                next += 1;
            }
            active.retain(|&k| x1 <= r(segs[k].1[0]));
            let mut slab: Vec<SlabSeg> = Vec::new();
            for &(a, b) in active.iter().map(|&k| &segs[k]) {
                if a[0] != b[0] && r(a[0]) <= x0 && x1 <= r(b[0]) {
                    slab.push(SlabSeg { yl: y_at(a, b, &x0), yr: y_at(a, b, &x1) });
                }
            }
            // no crossings inside the open slab -> order by mid-height; collinear overlaps coincide
            slab.sort_by(|p, q| (&p.yl + &p.yr).cmp(&(&q.yl + &q.yr)));
            slab.dedup_by(|p, q| p.yl == q.yl && p.yr == q.yr);
            for k in 0..slab.len().saturating_sub(1) {
                let (s, t) = (&slab[k], &slab[k + 1]);
                let sx = &(&x0 + &x1) / &two;
                let sy = &(&(&(&s.yl + &s.yr) + &t.yl) + &t.yr) / &four;
                let (lower, upper) = locate(&sx, &sy)?;
                if lower.is_none() && upper.is_none() {
                    continue;
                }
                let mut lp: Vec<RPt> = Vec::new();
                lp.push((x0.clone(), s.yl.clone()));
                lp.push((x1.clone(), s.yr.clone()));
                for y in ov.ys_at[i + 1].iter().filter(|y| *y > &s.yr && *y < &t.yr) {
                    lp.push((x1.clone(), y.clone()));
                }
                lp.push((x1.clone(), t.yr.clone()));
                lp.push((x0.clone(), t.yl.clone()));
                for y in ov.ys_at[i].iter().rev().filter(|y| *y < &t.yl && *y > &s.yl) {
                    lp.push((x0.clone(), y.clone()));
                }
                lp.dedup();
                if lp.len() > 1 && lp.first() == lp.last() {
                    lp.pop();
                }
                if lp.len() < 3 {
                    return Err("OVERLAY_DEGENERATE_FACE".into());
                }
                let mut vids = Vec::with_capacity(lp.len());
                for p in &lp {
                    vids.push(*ov.vmap.get(p).ok_or("OVERLAY_VERTEX_MISSING")?);
                }
                let mut area2 = BigRat::zero();
                for m in 0..lp.len() {
                    let (p, q) = (&lp[m], &lp[(m + 1) % lp.len()]);
                    area2 = &area2 + &(&(&p.0 * &q.1) - &(&q.0 * &p.1));
                }
                if !area2.is_pos() {
                    return Err("OVERLAY_FACE_NOT_CCW".into());
                }
                for m in 0..vids.len() {
                    let (u, v) = (vids[m], vids[(m + 1) % vids.len()]);
                    ov.edges.insert((u.min(v), u.max(v)), ());
                }
                ov.faces.push(OverlayFace { verts: vids, lower, upper, area2 });
            }
        }
        Ok(ov)
    }

    pub fn vid_int(&self, p: Pt) -> Res<usize> {
        self.vmap.get(&rpt(p)).copied().ok_or_else(|| format!("OVERLAY_PLAN_VERTEX_MISSING {p:?}"))
    }

    /// Overlay vertex ids along plan edge p -> q (inclusive, ordered from p to q).
    pub fn chain(&self, p: Pt, q: Pt) -> Res<Vec<usize>> {
        let mut out = Vec::new();
        if p[0] == q[0] {
            let x = r(p[0]);
            let j = self.xs.binary_search(&x).map_err(|_| "OVERLAY_CHAIN_X_MISSING".to_string())?;
            let (lo, hi) = (r(p[1].min(q[1])), r(p[1].max(q[1])));
            for y in self.ys_at[j].iter().filter(|y| *y >= &lo && *y <= &hi) {
                out.push(self.vmap[&(x.clone(), y.clone())]);
            }
            if p[1] > q[1] {
                out.reverse();
            }
        } else {
            let (a, b) = (p.min(q), p.max(q));
            let (lo, hi) = (r(a[0]), r(b[0]));
            for x in self.xs.iter().filter(|x| *x >= &lo && *x <= &hi) {
                let y = y_at(a, b, x);
                out.push(*self.vmap.get(&(x.clone(), y)).ok_or("OVERLAY_CHAIN_VERTEX_MISSING")?);
            }
            if p > q {
                out.reverse();
            }
        }
        if out.len() < 2 {
            return Err("OVERLAY_CHAIN_TOO_SHORT".into());
        }
        Ok(out)
    }
}
