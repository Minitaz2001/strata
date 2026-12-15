//! Hardened exact-predicate 2D visibility graph & certified f64 egress distance (Strata L0.3).
//!
//! Incorporates all Opus 5.5 audit fixes for K4 & Â§d:
//! - Validates polygon-with-holes via `slab::validate_room_region` (rejects edge-sharing holes,
//!   holes outside outer, and nested holes -> eliminates the K4.1 seam walk-through bug!).
//! - Enforces r-set regularization cl(int(F)): a segment running ON a boundary must have at least
//!   one infinitesimal normal side inside int(F) (eliminates the K4.2 dangling 1-D piece bug!).
//! - Enforces a combinatorial pinch-vertex guard: if segment PQ passes through a vertex shared by
//!   >=2 loops (or touching hole-hole / hole-outer corner), verifies that incoming and outgoing
//!   rays belong to the SAME connected angular sector of int(F) at that vertex (eliminates K4.3!).
//! - Honest metric reporting: visibility edges are exact-predicate verified; path lengths are
//!   f64 sums of square roots with an explicit rounding bound `eps_bound_m` and `clearance_mm: 0`.

use crate::arrangement::{point_in_ring_rat, LevelOverlay, RPt};
use crate::num::{cross128, floor_div128, gcd128, isqrt128, len_from_sq, proper_cross128, BigInt, BigRat, Pt};
use crate::scene::boundary_loops;
use crate::slab::{point_in_ring_int, signed_area2, triangulate_simple_ccw, validate_room_region, PtLoc, RoomRegion};
use serde_json::{json, Value as V};
use std::cmp::Ordering;
use std::collections::{BTreeMap as Map, BTreeSet as Set, BinaryHeap};

type Res<T> = Result<T, String>;

// ---------------------------------------------------------------------------------------------
// L0.6 exact visibility predicate (i128, no allocation per test point).
//
// Every point the regularized visibility test evaluates is either a ring vertex, an input
// endpoint, or the midpoint of two lattice points that are consecutive along the segment, so it is
// a HALF-lattice point: 2M = A + B is integral. All point/side tests below therefore take the
// doubled point `m2 = 2M` and double the ring vertices inline. Bit budget: ring and query
// coordinates |x| < 2^22 (egress already works in 2x mm, |x| <= 2e6), doubled < 2^23, so
// crosses of doubled points < 2^48; direction vectors are < 2^48 (pinch bisectors), crosses with
// edge vectors < 2^72. The L0.5 BigRat version (`bigrat_reference`) is kept and differentially
// tested against this one; the 1e-9 rational nudges it used become exact local sector tests.
// ---------------------------------------------------------------------------------------------

#[inline]
fn dbl(p: Pt) -> Pt {
    [2 * p[0], 2 * p[1]]
}

#[inline]
fn vsub(a: Pt, b: Pt) -> (i128, i128) {
    (a[0] as i128 - b[0] as i128, a[1] as i128 - b[1] as i128)
}

#[inline]
fn xcross(a: (i128, i128), b: (i128, i128)) -> i128 {
    a.0 * b.1 - a.1 * b.0
}

/// Exact status of M = m2 / 2 against `ring` (same rule as `point_in_ring_int`: ON first, then
/// even-odd crossing parity), with the ring doubled inline.
fn point_in_ring_half(m2: Pt, ring: &[Pt]) -> PtLoc {
    let n = ring.len();
    let mut odd = false;
    for i in 0..n {
        let a = dbl(ring[i]);
        let b = dbl(ring[(i + 1) % n]);
        if a[0].min(b[0]) <= m2[0] && m2[0] <= a[0].max(b[0]) && a[1].min(b[1]) <= m2[1] && m2[1] <= a[1].max(b[1]) && cross128(a, b, m2) == 0 {
            return PtLoc::On;
        }
        if (a[1] > m2[1]) != (b[1] > m2[1]) {
            let c = cross128(a, b, m2);
            if (c > 0) == (b[1] > a[1]) {
                odd = !odd;
            }
        }
    }
    if odd { PtLoc::In } else { PtLoc::Out }
}

fn ring_is_ccw(ring: &[Pt]) -> bool {
    let n = ring.len();
    let mut a2 = 0i128;
    for i in 0..n {
        let (p, q) = (ring[i], ring[(i + 1) % n]);
        a2 += p[0] as i128 * q[1] as i128 - q[0] as i128 * p[1] as i128;
    }
    a2 > 0
}

/// Status of direction `d` relative to the OPEN sector swept counter-clockwise from ray `s` to ray
/// `e`: On if `d` points along a bounding ray, In if strictly inside, Out otherwise.
fn dir_in_ccw_sector(s: (i128, i128), e: (i128, i128), d: (i128, i128)) -> PtLoc {
    let along = |r: (i128, i128)| xcross(r, d) == 0 && r.0 * d.0 + r.1 * d.1 > 0;
    if along(s) || along(e) {
        return PtLoc::On;
    }
    let se = xcross(s, e);
    let inside = if se > 0 {
        xcross(s, d) > 0 && xcross(d, e) > 0
    } else if se < 0 {
        !(xcross(e, d) >= 0 && xcross(d, s) >= 0)
    } else if s.0 * e.0 + s.1 * e.1 < 0 {
        xcross(s, d) > 0 // straight vertex: the half-plane left of s
    } else {
        false // zero-width spike tip (rejected by ring validation anyway)
    };
    if inside { PtLoc::In } else { PtLoc::Out }
}

/// Exact status of the point M + eps * d (eps -> 0+) against `ring`, M = m2 / 2. Replaces the L0.5
/// rational nudge `M + d / (1e9 * max|d|)`: that point lies within ~1.5e-9 of M while every ring
/// feature not through M is at least ~8e-8 away, so the two agree; here the local structure at M
/// (vertex sector, edge half-plane, or plain point status) is evaluated exactly.
fn local_status_half(m2: Pt, d: (i128, i128), ring: &[Pt], ccw: bool) -> PtLoc {
    let n = ring.len();
    for i in 0..n {
        let v = dbl(ring[i]);
        if v == m2 {
            let next = vsub(dbl(ring[(i + 1) % n]), v);
            let prev = vsub(dbl(ring[(i + n - 1) % n]), v);
            return if ccw { dir_in_ccw_sector(next, prev, d) } else { dir_in_ccw_sector(prev, next, d) };
        }
    }
    for i in 0..n {
        let a = dbl(ring[i]);
        let b = dbl(ring[(i + 1) % n]);
        if a[0].min(b[0]) <= m2[0] && m2[0] <= a[0].max(b[0]) && a[1].min(b[1]) <= m2[1] && m2[1] <= a[1].max(b[1]) && cross128(a, b, m2) == 0 {
            let c = xcross(vsub(b, a), d);
            return if c == 0 {
                PtLoc::On
            } else if (c > 0) == ccw {
                PtLoc::In
            } else {
                PtLoc::Out
            };
        }
    }
    point_in_ring_half(m2, ring)
}

/// Exact r-set check for the doubled midpoint m2 of a sub-segment of PQ (direction (dx, dy)):
/// strictly inside int(F) -> true; ON a boundary edge -> true iff at least one infinitesimal normal
/// side of PQ at M lies in int(F) (the L0.5 rule, decided exactly).
fn midpoint_ok_half(m2: Pt, dx: i128, dy: i128, outer: &[Pt], holes: &[Vec<Pt>]) -> bool {
    let so = point_in_ring_half(m2, outer);
    if so == PtLoc::Out {
        return false;
    }
    let mut on_any = so == PtLoc::On;
    for h in holes {
        match point_in_ring_half(m2, h) {
            PtLoc::In => return false,
            PtLoc::On => on_any = true,
            PtLoc::Out => {}
        }
    }
    if !on_any {
        return true;
    }
    let co = ring_is_ccw(outer);
    let hc: Vec<bool> = holes.iter().map(|h| ring_is_ccw(h)).collect();
    for nrm in [(-dy, dx), (dy, -dx)] {
        if local_status_half(m2, nrm, outer, co) == PtLoc::In
            && holes.iter().zip(&hc).all(|(h, &c)| local_status_half(m2, nrm, h, c) == PtLoc::Out)
        {
            return true;
        }
    }
    false
}

/// Exact combinatorial pinch-vertex guard (L0.5 rule): when PQ passes through a ring vertex `v`
/// strictly between P and Q and `v` carries more than two boundary rays (a vertex shared by two
/// rings), the incoming ray (P - v) and outgoing ray (Q - v) must lie in the SAME free sector at v.
/// Rays are collected, as in L0.5, from the rings that have `v` as a vertex; each sector between
/// consecutive rays is classified by an exact local test of its integer bisector.
fn pinch_vertex_traversable(v: Pt, p: Pt, q: Pt, outer: &[Pt], holes: &[Vec<Pt>]) -> bool {
    let mut rays: Vec<(i128, i128)> = Vec::new();
    let collect = |ring: &[Pt], out: &mut Vec<(i128, i128)>| {
        let n = ring.len();
        for i in 0..n {
            if ring[i] == v {
                out.push(vsub(ring[(i + n - 1) % n], v));
                out.push(vsub(ring[(i + 1) % n], v));
            }
        }
    };
    collect(outer, &mut rays);
    for h in holes {
        collect(h, &mut rays);
    }
    if rays.len() <= 2 {
        return true; // simple manifold vertex of a single ring; the midpoint checks suffice
    }
    let half = |d: (i128, i128)| -> u8 {
        if d.1 > 0 || (d.1 == 0 && d.0 > 0) { 0 } else { 1 }
    };
    let cmp_dir = |a: &(i128, i128), b: &(i128, i128)| -> Ordering {
        let (ha, hb) = (half(*a), half(*b));
        if ha != hb {
            return ha.cmp(&hb);
        }
        0.cmp(&xcross(*a, *b))
    };
    rays.sort_by(cmp_dir);
    let mut b_rays: Vec<(i128, i128)> = Vec::new();
    for r in rays {
        if b_rays.last().map_or(true, |last| cmp_dir(last, &r) != Ordering::Equal) {
            b_rays.push(r);
        }
    }
    let m = b_rays.len();
    let v2 = dbl(v);
    let co = ring_is_ccw(outer);
    let hc: Vec<bool> = holes.iter().map(|h| ring_is_ccw(h)).collect();
    let mut sector_free = vec![false; m];
    for i in 0..m {
        let a = b_rays[i];
        let b = b_rays[(i + 1) % m];
        let la = a.0.abs() + a.1.abs();
        let lb = b.0.abs() + b.1.abs();
        let cr = xcross(a, b);
        let bis_raw = if cr > 0 {
            (a.0 * lb + b.0 * la, a.1 * lb + b.1 * la)
        } else if cr < 0 {
            (-(a.0 * lb + b.0 * la), -(a.1 * lb + b.1 * la))
        } else {
            (-a.1, a.0)
        };
        let bg = gcd128(bis_raw.0, bis_raw.1).max(1);
        let bis = (bis_raw.0 / bg, bis_raw.1 / bg);
        sector_free[i] = local_status_half(v2, bis, outer, co) == PtLoc::In
            && holes.iter().zip(&hc).all(|(h, &c)| local_status_half(v2, bis, h, c) == PtLoc::Out);
    }
    let dir_sectors = |d: (i128, i128)| -> Vec<usize> {
        for i in 0..m {
            if cmp_dir(&b_rays[i], &d) == Ordering::Equal {
                let mut s = Vec::new();
                if sector_free[(i + m - 1) % m] {
                    s.push((i + m - 1) % m);
                }
                if sector_free[i] {
                    s.push(i);
                }
                return s;
            }
        }
        let pos = b_rays.partition_point(|r| cmp_dir(r, &d) == Ordering::Less);
        let sec = if pos == 0 { m - 1 } else { pos - 1 };
        if sector_free[sec] { vec![sec] } else { vec![] }
    };
    let s_in = dir_sectors(vsub(p, v));
    let s_out = dir_sectors(vsub(q, v));
    s_in.iter().any(|si| s_out.contains(si))
}

/// Exact-predicate visibility in the regularized closure `cl(int(outer \ union(holes)))`: no proper
/// crossing with any ring edge, the pinch guard at every ring vertex strictly inside PQ, and the
/// regularized midpoint test on every open sub-segment between consecutive ring vertices on PQ.
/// Same decisions as the L0.5 BigRat predicate (`bigrat_reference::segment_visible`), in i128.
pub fn segment_visible(outer: &[Pt], holes: &[Vec<Pt>], p: Pt, q: Pt) -> bool {
    if p == q {
        if point_in_ring_int(p, outer) == PtLoc::Out {
            return false;
        }
        return holes.iter().all(|h| point_in_ring_int(p, h) != PtLoc::In);
    }
    let (bx0, bx1) = (p[0].min(q[0]), p[0].max(q[0]));
    let (by0, by1) = (p[1].min(q[1]), p[1].max(q[1]));
    let dx = q[0] as i128 - p[0] as i128;
    let dy = q[1] as i128 - p[1] as i128;
    let dd = dx * dx + dy * dy;
    // 1. proper crossings (an edge whose bbox misses PQ's bbox cannot cross it) and 2. the ring
    // vertices on PQ, keyed by their exact projection (v - p).(q - p) in [0, |PQ|^2]
    let mut hits: Vec<(i128, Pt)> = vec![(0, p), (dd, q)];
    for ring in std::iter::once(outer).chain(holes.iter().map(|h| h.as_slice())) {
        let n = ring.len();
        for i in 0..n {
            let (a, b) = (ring[i], ring[(i + 1) % n]);
            if a[0].max(b[0]) < bx0 || a[0].min(b[0]) > bx1 || a[1].max(b[1]) < by0 || a[1].min(b[1]) > by1 {
                continue;
            }
            if proper_cross128(p, q, a, b) {
                return false;
            }
            if bx0 <= a[0] && a[0] <= bx1 && by0 <= a[1] && a[1] <= by1 && cross128(p, q, a) == 0 {
                hits.push(((a[0] as i128 - p[0] as i128) * dx + (a[1] as i128 - p[1] as i128) * dy, a));
            }
        }
    }
    // 3. pinch guard on every ring vertex strictly inside PQ
    for &(t, v) in &hits[2..] {
        if t > 0 && t < dd && !pinch_vertex_traversable(v, p, q, outer, holes) {
            return false;
        }
    }
    // 4. regularized test at the (half-lattice) midpoint of every open sub-segment
    hits.sort_unstable_by_key(|h| h.0);
    hits.dedup_by_key(|h| h.0);
    for w in hits.windows(2) {
        let m2 = [w[0].1[0] + w[1].1[0], w[0].1[1] + w[1].1[1]];
        if !midpoint_ok_half(m2, dx, dy, outer, holes) {
            return false;
        }
    }
    true
}

/// The L0.5 BigRat visibility predicate, kept verbatim as the reference that the exact i128
/// predicate above is differentially tested against (`tests/s3.rs`). Not used by the kernel.
#[doc(hidden)]
pub mod bigrat_reference {
    use crate::num::{on_seg128, proper_cross128, BigInt, BigRat, Pt};
    use crate::slab::PtLoc;
    use std::cmp::Ordering;
    use std::collections::BTreeSet as Set;

    fn point_status_rat(mx: &BigRat, my: &BigRat, ring: &[Pt]) -> PtLoc {
        let n = ring.len();
        for i in 0..n {
            let a = ring[i];
            let b = ring[(i + 1) % n];
            let ax = BigRat::from_i128(a[0] as i128);
            let ay = BigRat::from_i128(a[1] as i128);
            let bx = BigRat::from_i128(b[0] as i128);
            let by = BigRat::from_i128(b[1] as i128);
            let c = &(&(&bx - &ax) * &(my - &ay)) - &(&(&by - &ay) * &(mx - &ax));
            if c.is_zero() {
                let minx = if ax <= bx { &ax } else { &bx };
                let maxx = if ax >= bx { &ax } else { &bx };
                let miny = if ay <= by { &ay } else { &by };
                let maxy = if ay >= by { &ay } else { &by };
                if mx >= minx && mx <= maxx && my >= miny && my <= maxy {
                    return PtLoc::On;
                }
            }
        }
        let mut odd = false;
        for i in 0..n {
            let a = ring[i];
            let b = ring[(i + 1) % n];
            let ay = BigRat::from_i128(a[1] as i128);
            let by = BigRat::from_i128(b[1] as i128);
            if (&ay > my) != (&by > my) {
                let ax = BigRat::from_i128(a[0] as i128);
                let bx = BigRat::from_i128(b[0] as i128);
                let x_int = &ax + &(&(&(my - &ay) * &(&bx - &ax)) / &(&by - &ay));
                if mx < &x_int {
                    odd = !odd;
                }
            }
        }
        if odd { PtLoc::In } else { PtLoc::Out }
    }

    /// Checks whether a ray from point `v` in direction `(dx, dy)` immediately enters `int(F)`.
    /// Uses exact angular sector check around all boundary edges incident to `v` (if `v` is on a
    /// boundary) or exact point-in-interior test if `v` is not on any edge.
    fn ray_enters_interior(v: Pt, dx: i128, dy: i128, outer: &[Pt], holes: &[Vec<Pt>]) -> bool {
        // Choose a tiny exact rational step epsilon strictly smaller than distance to any non-incident edge.
        // Exact safe bound: for integer coords in [-1e6, 1e6], minimum nonzero point-to-line distance is
        // >= 1 / sqrt(2*(2e6)^2) > 1e-7. So eps = 1 / (10^9 * max(|dx|,|dy|,1)) is guaranteed strictly
        // inside the local infinitesimal neighborhood of v!
        let scale = dx.abs().max(dy.abs()).max(1);
        let den = BigInt::from_i128(1_000_000_000i128 * scale);
        let sx = &BigRat::from_i128(v[0] as i128) + &BigRat::new(BigInt::from_i128(dx), den.clone());
        let sy = &BigRat::from_i128(v[1] as i128) + &BigRat::new(BigInt::from_i128(dy), den);
        point_status_rat(&sx, &sy, outer) == PtLoc::In
            && holes.iter().all(|h| point_status_rat(&sx, &sy, h) == PtLoc::Out)
    }

    /// Exact r-set check for a midpoint M on segment PQ:
    /// - Strictly inside int(F) -> true.
    /// - ON a boundary edge -> true iff at least ONE infinitesimal normal side of PQ at M lies in int(F)!
    fn midpoint_in_regularized_f(
        mx: &BigRat,
        my: &BigRat,
        dx: i128,
        dy: i128,
        outer: &[Pt],
        holes: &[Vec<Pt>],
    ) -> bool {
        let so = point_status_rat(mx, my, outer);
        if so == PtLoc::Out {
            return false;
        }
        let mut on_any = so == PtLoc::On;
        for h in holes {
            match point_status_rat(mx, my, h) {
                PtLoc::In => return false,
                PtLoc::On => on_any = true,
                PtLoc::Out => {}
            }
        }
        if !on_any {
            return true; // strictly in int(F)
        }
        // M is ON a boundary edge (collinear run along boundary).
        // Check both normal sides (-dy, dx) and (dy, -dx) at exact infinitesimal step eps.
        let scale = dx.abs().max(dy.abs()).max(1);
        let den = BigInt::from_i128(1_000_000_000i128 * scale);
        for (nx, ny) in [(-dy, dx), (dy, -dx)] {
            let px = mx + &BigRat::new(BigInt::from_i128(nx), den.clone());
            let py = my + &BigRat::new(BigInt::from_i128(ny), den.clone());
            if point_status_rat(&px, &py, outer) == PtLoc::In
                && holes.iter().all(|h| point_status_rat(&px, &py, h) == PtLoc::Out)
            {
                return true;
            }
        }
        false
    }

    /// Exact combinatorial pinch-vertex guard:
    /// When segment PQ passes through a vertex `v` strictly between P and Q, collect all boundary
    /// half-edges incident to `v` across `outer` and all `holes`. If `v` belongs to >= 2 rings (or has
    /// degree > 2 in boundary edges, e.g. hole-hole or hole-outer corner touch), check whether the
    /// incoming direction `in_dir = (p - v)` and outgoing direction `out_dir = (q - v)` lie in the
    /// SAME open free sector of `int(F)` (sweeping CCW or CW around `v` without crossing a solid/exterior sector).
    fn pinch_vertex_traversable(v: Pt, p: Pt, q: Pt, outer: &[Pt], holes: &[Vec<Pt>]) -> bool {
        // Collect all boundary edge rays leaving v
        let mut rays: Vec<(i128, i128)> = Vec::new();
        let collect = |ring: &[Pt], out: &mut Vec<(i128, i128)>| {
            let n = ring.len();
            for i in 0..n {
                if ring[i] == v {
                    let prev = ring[(i + n - 1) % n];
                    let next = ring[(i + 1) % n];
                    out.push((prev[0] as i128 - v[0] as i128, prev[1] as i128 - v[1] as i128));
                    out.push((next[0] as i128 - v[0] as i128, next[1] as i128 - v[1] as i128));
                }
            }
        };
        collect(outer, &mut rays);
        for h in holes {
            collect(h, &mut rays);
        }
        if rays.len() <= 2 {
            return true; // simple manifold vertex of a single ring; midpoint check suffices
        }

        // Sort all boundary rays + incoming + outgoing rays cyclically CCW by exact half-plane + cross product
        let half = |d: (i128, i128)| -> u8 {
            if d.1 > 0 || (d.1 == 0 && d.0 > 0) { 0 } else { 1 }
        };
        let cmp_dir = |a: &(i128, i128), b: &(i128, i128)| -> Ordering {
            let ha = half(*a);
            let hb = half(*b);
            if ha != hb {
                return ha.cmp(&hb);
            }
            let cr = a.0 * b.1 - a.1 * b.0;
            if cr > 0 {
                Ordering::Less
            } else if cr < 0 {
                Ordering::Greater
            } else {
                Ordering::Equal
            }
        };

        // Deduplicate collinear boundary rays
        rays.sort_by(cmp_dir);
        let mut b_rays: Vec<(i128, i128)> = Vec::new();
        for r in rays {
            if b_rays.last().map_or(true, |last| cmp_dir(last, &r) != Ordering::Equal) {
                b_rays.push(r);
            }
        }

        // Classify each angular sector between consecutive boundary rays as FREE (in int(F)) or BLOCKED.
        // A bisector direction between ray a and ray b (strictly CCW) is tested via `ray_enters_interior`.
        let m = b_rays.len();
        let mut sector_free = vec![false; m];
        for i in 0..m {
            let a = b_rays[i];
            let b = b_rays[(i + 1) % m];
            // Construct an exact integer direction strictly between a and b in CCW order.
            // Scale a and b to comparable magnitude via L1 norm to avoid length bias.
            let la = a.0.abs() + a.1.abs();
            let lb = b.0.abs() + b.1.abs();
            let cr = a.0 * b.1 - a.1 * b.0;
            let bis = if cr > 0 {
                (a.0 * lb + b.0 * la, a.1 * lb + b.1 * la)
            } else if cr < 0 {
                // Reflex angle > 180 deg: negate the sum
                (-(a.0 * lb + b.0 * la), -(a.1 * lb + b.1 * la))
            } else {
                // Opposite rays (180 deg): CCW 90-degree rotation of a
                (-a.1, a.0)
            };
            sector_free[i] = ray_enters_interior(v, bis.0, bis.1, outer, holes);
        }

        // Find which free sector(s) contain incoming ray (p - v) and outgoing ray (q - v).
        // If a ray coincides with a boundary ray b_rays[i], it is adjacent to sectors (i-1) and i.
        let dir_sectors = |d: (i128, i128)| -> Vec<usize> {
            for i in 0..m {
                if cmp_dir(&b_rays[i], &d) == Ordering::Equal {
                    let mut s = Vec::new();
                    if sector_free[(i + m - 1) % m] {
                        s.push((i + m - 1) % m);
                    }
                    if sector_free[i] {
                        s.push(i);
                    }
                    return s;
                }
            }
            // Strictly between some b_rays[i] and b_rays[(i+1)%m]
            let pos = b_rays.partition_point(|r| cmp_dir(r, &d) == Ordering::Less);
            let sec = if pos == 0 { m - 1 } else { pos - 1 };
            if sector_free[sec] { vec![sec] } else { vec![] }
        };

        let s_in = dir_sectors((p[0] as i128 - v[0] as i128, p[1] as i128 - v[1] as i128));
        let s_out = dir_sectors((q[0] as i128 - v[0] as i128, q[1] as i128 - v[1] as i128));
        // Must share a common FREE sector! (Adjacent free sectors without a blocked ray between them
        // cannot occur because every ray in b_rays is a boundary edge.)
        s_in.iter().any(|si| s_out.contains(si))
    }

    /// Hardened exact-predicate visibility oracle in `cl(int(outer \ union(holes)))`.
    pub fn segment_visible(outer: &[Pt], holes: &[Vec<Pt>], p: Pt, q: Pt) -> bool {
        if p == q {
            let px = BigRat::from_i128(p[0] as i128);
            let py = BigRat::from_i128(p[1] as i128);
            let so = point_status_rat(&px, &py, outer);
            if so == PtLoc::Out {
                return false;
            }
            return holes.iter().all(|h| point_status_rat(&px, &py, h) != PtLoc::In);
        }

        // 1. Proper crossing check against every boundary edge (exact i128)
        let all_rings = std::iter::once(outer).chain(holes.iter().map(|h| h.as_slice()));
        for ring in all_rings.clone() {
            let n = ring.len();
            for i in 0..n {
                if proper_cross128(p, q, ring[i], ring[(i + 1) % n]) {
                    return false;
                }
            }
        }

        // 2. Collect exact parameter values t in [0, 1] where PQ meets any ring vertex
        let dx = q[0] as i128 - p[0] as i128;
        let dy = q[1] as i128 - p[1] as i128;
        let zero = BigRat::zero();
        let one = BigRat::from_i128(1);
        let mut ts: Set<BigRat> = Set::new();
        let mut interior_hit_verts: Vec<Pt> = Vec::new();
        ts.insert(zero.clone());
        ts.insert(one.clone());

        for ring in all_rings {
            for &v in ring {
                if on_seg128(p, q, v) {
                    let t = if dx != 0 {
                        BigRat::new(BigInt::from_i128(v[0] as i128 - p[0] as i128), BigInt::from_i128(dx))
                    } else {
                        BigRat::new(BigInt::from_i128(v[1] as i128 - p[1] as i128), BigInt::from_i128(dy))
                    };
                    if t > zero && t < one {
                        interior_hit_verts.push(v);
                    }
                    ts.insert(t);
                }
            }
        }

        // 3. Combinatorial pinch-vertex guard on every strictly-interior vertex hit
        for v in interior_hit_verts {
            if !pinch_vertex_traversable(v, p, q, outer, holes) {
                return false;
            }
        }

        // 4. Regularized midpoint test on every open subsegment
        let ts_vec: Vec<BigRat> = ts.into_iter().collect();
        let two = BigRat::from_i128(2);
        let px = BigRat::from_i128(p[0] as i128);
        let py = BigRat::from_i128(p[1] as i128);
        let rdx = BigRat::from_i128(dx);
        let rdy = BigRat::from_i128(dy);
        for w in ts_vec.windows(2) {
            let tm = &(&w[0] + &w[1]) / &two;
            let mx = &px + &(&tm * &rdx);
            let my = &py + &(&tm * &rdy);
            if !midpoint_in_regularized_f(&mx, &my, dx, dy, outer, holes) {
                return false;
            }
        }
        true
    }

}

#[derive(Clone, Debug)]
pub struct EgressResult {
    pub distances_m: Vec<Option<f64>>,
    pub eps_bound_m: f64,
    pub clearance_mm: i64,
    pub nodes_count: usize,
    pub visible_edges: usize,
}

#[derive(Copy, Clone, PartialEq)]
struct State {
    cost: f64,
    node: usize,
}
impl Eq for State {}
impl Ord for State {
    fn cmp(&self, other: &Self) -> Ordering {
        other.cost.partial_cmp(&self.cost).unwrap_or(Ordering::Equal)
    }
}
impl PartialOrd for State {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Computes shortest zero-clearance visibility-graph travel distance (in metres) from each
/// source point to the nearest exit inside a validated room region with holes.
pub fn shortest_egress(
    region: &RoomRegion,
    sources: &[Pt],
    exits: &[Pt],
) -> Res<EgressResult> {
    let (outer, holes) = validate_room_region(region)?;
    if exits.is_empty() {
        return Ok(EgressResult {
            distances_m: vec![None; sources.len()],
            eps_bound_m: 0.0,
            clearance_mm: 0,
            nodes_count: 0,
            visible_edges: 0,
        });
    }

    // Build unique node set: sources U exits U reflex outer vertices U all hole vertices
    let mut node_set: Set<Pt> = Set::new();
    for &p in sources.iter().chain(exits.iter()) {
        node_set.insert(p);
    }
    // Outer is CCW -> reflex vertices have cross(prev, curr, next) < 0
    let on = outer.len();
    for i in 0..on {
        if cross128(outer[(i + on - 1) % on], outer[i], outer[(i + 1) % on]) < 0 {
            node_set.insert(outer[i]);
        }
    }
    // Holes are stored CCW (so in F their convex corners are reflex wrt F -> cross > 0)
    for h in &holes {
        let hn = h.len();
        for i in 0..hn {
            if cross128(h[(i + hn - 1) % hn], h[i], h[(i + 1) % hn]) > 0 {
                node_set.insert(h[i]);
            }
        }
    }
    let nodes: Vec<Pt> = node_set.into_iter().collect();
    let idx_of = |p: Pt| nodes.binary_search(&p).unwrap();

    let m = nodes.len();
    let mut adj = vec![Vec::new(); m];
    let mut visible_edges = 0usize;
    for i in 0..m {
        for j in (i + 1)..m {
            if segment_visible(&outer, &holes, nodes[i], nodes[j]) {
                let d_m = ((nodes[j][0] - nodes[i][0]) as f64).hypot((nodes[j][1] - nodes[i][1]) as f64) / 1000.0;
                adj[i].push((j, d_m));
                adj[j].push((i, d_m));
                visible_edges += 1;
            }
        }
    }

    // Multi-source Dijkstra from all exits
    let mut dist = vec![f64::INFINITY; m];
    let mut heap = BinaryHeap::new();
    for &e in exits {
        let ei = idx_of(e);
        if dist[ei] > 0.0 {
            dist[ei] = 0.0;
            heap.push(State { cost: 0.0, node: ei });
        }
    }
    while let Some(State { cost, node }) = heap.pop() {
        if cost > dist[node] {
            continue;
        }
        for &(nxt, w) in &adj[node] {
            let nd = cost + w;
            if nd < dist[nxt] {
                dist[nxt] = nd;
                heap.push(State { cost: nd, node: nxt });
            }
        }
    }

    let distances_m: Vec<Option<f64>> = sources
        .iter()
        .map(|&s| {
            let d = dist[idx_of(s)];
            if d.is_finite() { Some(d) } else { None }
        })
        .collect();
    let max_d = distances_m.iter().flatten().copied().fold(0.0f64, f64::max);
    // Conservative f64 sum-of-square-roots bound: (m + 1) * f64::EPSILON * max_d
    let eps_bound_m = (m as f64 + 1.0) * f64::EPSILON * max_d.max(1.0);

    Ok(EgressResult {
        distances_m,
        eps_bound_m,
        clearance_mm: 0,
        nodes_count: m,
        visible_edges,
    })
}

// ===========================================================================
// L0.4: polygonal clearance offset (Minkowski configuration space) + building egress
// ===========================================================================
//
// Clearance model. A walker of clearance c is a point x whose closed "body" x + K stays inside the
// room region R, where K is the integer 16-gon CIRCUMSCRIBING the disk of radius c (L0.9; an octagon
// in L0.4-L0.8, see `clearance_octagon`). Free space F_c = R (-) K = R \ U_e int(e (+) K) over
// every boundary edge e of the outer ring AND the holes: the outer ring is eroded inward and the
// holes are expanded outward implicitly, so pinches and topology changes need no offset polygon.
// Corner geometry vs the true disk: at convex room corners (reflex for the walker) the free corner
// is the MITER of two offset lines (exact for the disk too); around expanded hole corners / reflex
// room corners the boundary is a few 16-gon facets instead of a circular arc. Every wall is offset by
// h_K(n) in [c, c / cos(11.25 deg)] ~ [c, 1.0196c] along its normal (= c exactly for axis walls), so
// clearance is never under-estimated; corridors narrower than 2c are always pinched, and corridors in
// [2c, 2 * 1.0196c] may be conservatively pinched for off-axis walls.
// All predicates are exact i128 (bit budget: 2x-scaled coordinates < 2^23 -> crosses < 2^47,
// fraction comparisons < 2^95).

/// Integer 16-gon circumscribing the disk of radius `c` (L0.9, audit CE3; L0.4-L0.8 used an octagon whose
/// off-axis offsets reached 1.0824c and pinched 650 mm corridors at 22.6 degrees for c = 305). Vertices sit at
/// 11.25 + 22.5k degrees, so axis-aligned walls offset by exactly c and every wall offset lies in [c, ~1.0196c].
/// Exact integer construction, mirrored bit for bit by verify/check_certificate.py: ceil'd rational constants,
/// then every edge line is checked to stay >= c from the centre and the ring is bumped outward until it does.
/// (The name is kept for API stability.)
pub fn clearance_octagon(c: i64) -> Vec<Pt> {
    let c128 = c as i128;
    let up = |num: i128| -> i64 { ((c128 * num + 999_999_999) / 1_000_000_000) as i64 };
    let (mut t, mut bx, mut by) = (up(198_912_368), up(847_759_066), up(566_454_498));
    loop {
        let v: Vec<Pt> = vec![
            [c, -t], [c, t], [bx, by], [by, bx], [t, c], [-t, c], [-by, bx], [-bx, by],
            [-c, t], [-c, -t], [-bx, -by], [-by, -bx], [-t, -c], [t, -c], [by, -bx], [bx, -by],
        ];
        let ok = (0..16).all(|i| {
            let (a, b) = (v[i], v[(i + 1) % 16]);
            let cr = a[0] as i128 * b[1] as i128 - a[1] as i128 * b[0] as i128;
            let (dx, dy) = ((b[0] - a[0]) as i128, (b[1] - a[1]) as i128);
            cr * cr >= c128 * c128 * (dx * dx + dy * dy)
        });
        if ok {
            return v;
        }
        t += 1;
        bx += 1;
        by += 1;
    }
}

/// Strictly convex CCW hull (collinear + duplicate points removed), starting at min (y, x).
pub fn convex_hull(pts: &[Pt]) -> Vec<Pt> {
    let mut p: Vec<Pt> = pts.to_vec();
    p.sort_unstable();
    p.dedup();
    if p.len() <= 2 {
        return p;
    }
    let mut lower: Vec<Pt> = Vec::new();
    for &x in &p {
        while lower.len() >= 2 && cross128(lower[lower.len() - 2], lower[lower.len() - 1], x) <= 0 {
            lower.pop();
        }
        lower.push(x);
    }
    let mut upper: Vec<Pt> = Vec::new();
    for &x in p.iter().rev() {
        while upper.len() >= 2 && cross128(upper[upper.len() - 2], upper[upper.len() - 1], x) <= 0 {
            upper.pop();
        }
        upper.push(x);
    }
    lower.pop();
    upper.pop();
    lower.extend(upper);
    let k = (0..lower.len()).min_by_key(|&i| (lower[i][1], lower[i][0])).unwrap();
    lower.rotate_left(k);
    lower
}

/// Minkowski sum of segment [a, b] with the clearance kernel `clearance_octagon(c)` (any convex kernel).
pub fn clearance_obstacle(a: Pt, b: Pt, c: i64) -> Vec<Pt> {
    let k = clearance_octagon(c);
    let mut pts = Vec::with_capacity(16);
    for o in &k {
        pts.push([a[0] + o[0], a[1] + o[1]]);
        pts.push([b[0] + o[0], b[1] + o[1]]);
    }
    convex_hull(&pts)
}

#[inline]
fn cmp_ratio_128(an: i128, ad: i128, bn: i128, bd: i128) -> Ordering {
    if let (Some(lhs), Some(rhs)) = (an.checked_mul(bd), bn.checked_mul(ad)) {
        lhs.cmp(&rhs)
    } else {
        (&BigInt::from_i128(an) * &BigInt::from_i128(bd))
            .cmp(&(&BigInt::from_i128(bn) * &BigInt::from_i128(ad)))
    }
}

/// True iff the CLOSED segment pq meets the OPEN interior of the strictly convex CCW polygon
/// (Nanbeige T1, audited: correct; seeding L = 0, U = 1 as OPEN bounds is only valid because
/// int(poly) is open, so a point of [0,1] inside always has inside neighbours in (0,1)).
pub fn seg_hits_open_convex(p: Pt, q: Pt, poly: &[Pt]) -> bool {
    let n = poly.len();
    let dx = q[0] as i128 - p[0] as i128;
    let dy = q[1] as i128 - p[1] as i128;
    // open bounds L = ln/ld < t < U = un/ud (denominators > 0)
    let (mut ln, mut ld, mut un, mut ud) = (0i128, 1i128, 1i128, 1i128);
    for i in 0..n {
        let a = poly[i];
        let b = poly[(i + 1) % n];
        let ex = b[0] as i128 - a[0] as i128;
        let ey = b[1] as i128 - a[1] as i128;
        let c0 = ex * (p[1] as i128 - a[1] as i128) - ey * (p[0] as i128 - a[0] as i128);
        let c1 = ex * dy - ey * dx;
        if c1 == 0 {
            if c0 <= 0 {
                return false;
            }
        } else if c1 > 0 {
            if cmp_ratio_128(-c0, c1, ln, ld) == Ordering::Greater {
                ln = -c0;
                ld = c1;
            }
        } else if cmp_ratio_128(c0, -c1, un, ud) == Ordering::Less {
            un = c0;
            ud = -c1;
        }
        if cmp_ratio_128(ln, ld, un, ud) != Ordering::Less {
            return false;
        }
    }
    true
}

fn bbox4(poly: &[Pt]) -> [i64; 4] {
    let mut b = [i64::MAX, i64::MAX, i64::MIN, i64::MIN];
    for p in poly {
        b[0] = b[0].min(p[0]);
        b[1] = b[1].min(p[1]);
        b[2] = b[2].max(p[0]);
        b[3] = b[3].max(p[1]);
    }
    b
}

/// Room region with an implicit clearance erosion (see notes above).
pub struct ClearanceRegion {
    pub outer: Vec<Pt>,
    pub holes: Vec<Vec<Pt>>,
    pub clearance: i64,
    obstacles: Vec<(Vec<Pt>, [i64; 4])>,
    kernel: Vec<Pt>,
}

impl ClearanceRegion {
    pub fn new(region: &RoomRegion, clearance: i64) -> Res<Self> {
        if clearance < 0 {
            return Err("NEGATIVE_CLEARANCE".into());
        }
        let (outer, holes) = validate_room_region(region)?;
        let mut obstacles = Vec::new();
        let kernel = if clearance > 0 { clearance_octagon(clearance) } else { Vec::new() };
        if clearance > 0 {
            for ring in std::iter::once(&outer).chain(holes.iter()) {
                for i in 0..ring.len() {
                    let o = clearance_obstacle(ring[i], ring[(i + 1) % ring.len()], clearance);
                    let bb = bbox4(&o);
                    obstacles.push((o, bb));
                }
            }
        }
        Ok(Self { outer, holes, clearance, obstacles, kernel })
    }

    pub fn point_in_region(&self, p: Pt) -> bool {
        point_in_ring_int(p, &self.outer) != PtLoc::Out
            && self.holes.iter().all(|h| point_in_ring_int(p, h) != PtLoc::In)
    }

    /// p in the closed free space R (-) K.
    pub fn point_free(&self, p: Pt) -> bool {
        self.point_in_region(p)
            && self.obstacles.iter().all(|(o, bb)| {
                p[0] <= bb[0] || p[0] >= bb[2] || p[1] <= bb[1] || p[1] >= bb[3] || !seg_hits_open_convex(p, p, o)
            })
    }

    /// Closed segment pq inside the closed free space.
    pub fn visible(&self, p: Pt, q: Pt) -> bool {
        let (x0, x1) = (p[0].min(q[0]), p[0].max(q[0]));
        let (y0, y1) = (p[1].min(q[1]), p[1].max(q[1]));
        for (o, bb) in &self.obstacles {
            if x1 <= bb[0] || x0 >= bb[2] || y1 <= bb[1] || y0 >= bb[3] {
                continue;
            }
            if seg_hits_open_convex(p, q, o) {
                return false;
            }
        }
        segment_visible(&self.outer, &self.holes, p, q)
    }

    /// Shortest-path bend candidates: reflex corners of the free space.
    pub fn candidate_nodes(&self) -> Vec<Pt> {
        let mut out: Set<Pt> = Set::new();
        if self.clearance == 0 {
            let on = self.outer.len();
            for i in 0..on {
                if cross128(self.outer[(i + on - 1) % on], self.outer[i], self.outer[(i + 1) % on]) < 0 {
                    out.insert(self.outer[i]);
                }
            }
            for h in &self.holes {
                let hn = h.len();
                for i in 0..hn {
                    if cross128(h[(i + hn - 1) % hn], h[i], h[(i + 1) % hn]) > 0 {
                        out.insert(h[i]);
                    }
                }
            }
        } else {
            for (o, _) in &self.obstacles {
                for &v in o {
                    if self.point_free(v) {
                        out.insert(v);
                    }
                }
            }
        }
        out.into_iter().collect()
    }

    fn support(&self, n: (i128, i128)) -> i128 {
        self.kernel.iter().map(|k| n.0 * k[0] as i128 + n.1 * k[1] as i128).max().unwrap_or(0)
    }

    /// Default occupant sources: the room's corners (c = 0) or the exact free-space miter corner of
    /// every convex outer corner, rounded to an adjacent lattice point that is still free (c > 0).
    /// Returns (sources, skipped corners whose clear area is pinched away).
    pub fn corner_sources(&self) -> (Vec<Pt>, usize) {
        if self.clearance == 0 {
            return (self.outer.clone(), 0);
        }
        let mut out = Vec::new();
        let mut skipped = 0usize;
        let n = self.outer.len();
        for i in 0..n {
            let (u, v, w) = (self.outer[(i + n - 1) % n], self.outer[i], self.outer[(i + 1) % n]);
            if cross128(u, v, w) <= 0 {
                continue; // reflex or straight: never a farthest corner
            }
            // inward (left) normals of u->v and v->w; free side is n.x >= n.v + h_K(n)
            let n1 = (-(v[1] as i128 - u[1] as i128), v[0] as i128 - u[0] as i128);
            let n2 = (-(w[1] as i128 - v[1] as i128), w[0] as i128 - v[0] as i128);
            let c1 = n1.0 * v[0] as i128 + n1.1 * v[1] as i128 + self.support(n1);
            let c2 = n2.0 * v[0] as i128 + n2.1 * v[1] as i128 + self.support(n2);
            let det = n1.0 * n2.1 - n1.1 * n2.0;
            let fx = floor_div128(c1 * n2.1 - c2 * n1.1, det);
            let fy = floor_div128(n1.0 * c2 - n2.0 * c1, det);
            let mut found = None;
            for (ox, oy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let p = [(fx + ox) as i64, (fy + oy) as i64];
                let ok1 = n1.0 * p[0] as i128 + n1.1 * p[1] as i128 >= c1;
                let ok2 = n2.0 * p[0] as i128 + n2.1 * p[1] as i128 >= c2;
                if ok1 && ok2 && self.point_free(p) {
                    found = Some(p);
                    break;
                }
            }
            match found {
                Some(p) => out.push(p),
                None => skipped += 1,
            }
        }
        (out, skipped)
    }

    /// +1 if the region interior is LEFT of a->b where [a, b] lies on the boundary, -1 if right.
    /// L0.5 fix: [a, b] may straddle collinear boundary vertices (a T-junction inside a door span is
    /// legal in `building/1`); L0.4 required one edge to contain both ends and rejected such doors
    /// with PORTAL_NOT_ON_ROOM_BOUNDARY. Any collinear boundary edge overlapping (a, b) with positive
    /// length decides the side (boundary edges of a valid region never overlap each other).
    pub fn interior_side(&self, a: Pt, b: Pt) -> Option<i64> {
        let d = ((b[0] - a[0]) as i128, (b[1] - a[1]) as i128);
        let dd = d.0 * d.0 + d.1 * d.1;
        let along = |u: Pt, v: Pt| -> Option<bool> {
            if dd == 0 || cross128(u, v, a) != 0 || cross128(u, v, b) != 0 {
                return None;
            }
            let t = |p: Pt| (p[0] - a[0]) as i128 * d.0 + (p[1] - a[1]) as i128 * d.1;
            let (tu, tv) = (t(u), t(v));
            if tu.min(tv).max(0) < tu.max(tv).min(dd) {
                Some(tv > tu)
            } else {
                None
            }
        };
        let n = self.outer.len();
        for i in 0..n {
            if let Some(same) = along(self.outer[i], self.outer[(i + 1) % n]) {
                return Some(if same { 1 } else { -1 });
            }
        }
        for h in &self.holes {
            let hn = h.len();
            for i in 0..hn {
                if let Some(same) = along(h[i], h[(i + 1) % hn]) {
                    return Some(if same { -1 } else { 1 });
                }
            }
        }
        None
    }
}

/// Visibility-graph egress inside one room region with clearance `clearance_mm` (exact predicates,
/// exact-integer squared lengths, correctly-rounded sqrt). Sources/exits not in the free space are
/// reported as unreachable (None).
pub fn shortest_egress_clearance(
    region: &RoomRegion,
    sources: &[Pt],
    exits: &[Pt],
    clearance_mm: i64,
) -> Res<EgressResult> {
    let cr = ClearanceRegion::new(region, clearance_mm)?;
    let mut nodes: Set<Pt> = cr.candidate_nodes().into_iter().collect();
    for p in sources.iter().chain(exits.iter()).filter(|p| cr.point_free(**p)) {
        nodes.insert(*p);
    }
    let nodes: Vec<Pt> = nodes.into_iter().collect();
    let m = nodes.len();
    let mut adj = vec![Vec::new(); m];
    let mut visible_edges = 0usize;
    for i in 0..m {
        for j in (i + 1)..m {
            if cr.visible(nodes[i], nodes[j]) {
                let dx = (nodes[j][0] - nodes[i][0]) as i128;
                let dy = (nodes[j][1] - nodes[i][1]) as i128;
                let w = len_from_sq(dx * dx + dy * dy) / 1000.0;
                adj[i].push((j, w));
                adj[j].push((i, w));
                visible_edges += 1;
            }
        }
    }
    let mut dist = vec![f64::INFINITY; m];
    let mut heap = BinaryHeap::new();
    for e in exits.iter().filter(|p| cr.point_free(**p)) {
        let ei = nodes.binary_search(e).unwrap();
        dist[ei] = 0.0;
        heap.push(State { cost: 0.0, node: ei });
    }
    while let Some(State { cost, node }) = heap.pop() {
        if cost > dist[node] {
            continue;
        }
        for &(nxt, w) in &adj[node] {
            let nd = cost + w;
            if nd < dist[nxt] {
                dist[nxt] = nd;
                heap.push(State { cost: nd, node: nxt });
            }
        }
    }
    let distances_m: Vec<Option<f64>> = sources
        .iter()
        .map(|s| nodes.binary_search(s).ok().map(|i| dist[i]).filter(|d| d.is_finite()))
        .collect();
    let max_d = distances_m.iter().flatten().copied().fold(0.0f64, f64::max);
    Ok(EgressResult {
        distances_m,
        eps_bound_m: (m as f64 + 2.0) * f64::EPSILON * max_d.max(1.0),
        clearance_mm,
        nodes_count: m,
        visible_edges,
    })
}

// ===========================================================================
// L0.5: multi-portal open-plan crossings + dense worst-case source sampling
// ===========================================================================

/// Exact lattice anchors on the portal segment [a, b] for open-plan crossings.
///
/// Lattice points of the segment are P_i = a + i u (u = (b - a) / g, g = gcd). Anchors are the
/// midpoint index m = g / 2 plus every index m + j s (s = lattice steps per `step` mm, at least
/// ceil(g / 64)), restricted to the inset window [i_lo, g - i_lo] where i_lo is the first index at
/// least `inset` from either end. The index grid depends only on (a, b, step), never on `inset`, so
/// the anchors at clearance c are a SUBSET of the anchors at clearance 0 (monotonicity) and always
/// contain the L0.4 midpoint (multi-portal travel <= midpoint-only travel). `step <= 0` returns the
/// midpoint alone (the L0.4 portal model). Empty when the window is pinched.
pub fn portal_anchors(a: Pt, b: Pt, inset: i64, step: i64) -> Vec<Pt> {
    let (dx, dy) = ((b[0] - a[0]) as i128, (b[1] - a[1]) as i128);
    let g = gcd128(dx, dy);
    if g == 0 {
        return Vec::new();
    }
    let u = (dx / g, dy / g);
    let l2 = u.0 * u.0 + u.1 * u.1;
    let inset = inset.max(0) as i128;
    let mut i_lo = isqrt128(inset * inset / l2);
    while i_lo * i_lo * l2 < inset * inset {
        i_lo += 1;
    }
    let i_hi = g - i_lo;
    if i_lo > i_hi {
        return Vec::new();
    }
    let at = |i: i128| -> Pt { [a[0] + (i * u.0) as i64, a[1] + (i * u.1) as i64] };
    let m = g / 2;
    if step <= 0 {
        return if (i_lo..=i_hi).contains(&m) { vec![at(m)] } else { Vec::new() };
    }
    let st = step as i128;
    let mut s = isqrt128(st * st / l2).max(1);
    while (s + 1) * (s + 1) * l2 <= st * st {
        s += 1;
    }
    let s = s.max((g + 63) / 64);
    let first = m - (m - i_lo) / s * s;
    (0..)
        .map(|k| first + k * s)
        .take_while(|&i| i <= i_hi)
        .map(at)
        .collect()
}

/// Octagon support distance samples along the free (left) side of the directed wall edge u -> v:
/// m + 1 evenly spaced exact offset points (m = ceil(|uv| / spacing)) on the line n.p = n.u + h_K(n),
/// each rounded to the admissible lattice corner nearest the line (Nanbeige P1b, audited).
pub fn offset_edge_samples(u: Pt, v: Pt, c: i64, spacing: i64) -> Vec<Pt> {
    let n = (-(v[1] as i128 - u[1] as i128), v[0] as i128 - u[0] as i128);
    let h = if c > 0 {
        clearance_octagon(c).iter().map(|k| n.0 * k[0] as i128 + n.1 * k[1] as i128).max().unwrap()
    } else {
        0
    };
    let rhs = n.0 * u[0] as i128 + n.1 * u[1] as i128 + h;
    let l2 = n.0 * n.0 + n.1 * n.1;
    let sp = spacing.max(1) as i128;
    let mut m = isqrt128(l2 / (sp * sp)).max(1);
    while m * m * sp * sp < l2 {
        m += 1;
    }
    let mut out: Vec<Pt> = Vec::new();
    for j in 0..=m {
        // O_j = u + (v - u) j / m + n h / l2 over the common denominator m * l2 (|.| < 2^110)
        let den = m * l2;
        let ox = u[0] as i128 * den + (v[0] as i128 - u[0] as i128) * j * l2 + n.0 * h * m;
        let oy = u[1] as i128 * den + (v[1] as i128 - u[1] as i128) * j * l2 + n.1 * h * m;
        let (fx, fy) = (floor_div128(ox, den), floor_div128(oy, den));
        let mut best: Option<(i128, Pt)> = None;
        for (ex, ey) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
            let p = [(fx + ex) as i64, (fy + ey) as i64];
            let val = n.0 * p[0] as i128 + n.1 * p[1] as i128;
            if val >= rhs && best.map_or(true, |b| val < b.0) {
                best = Some((val, p));
            }
        }
        let p = best.expect("a unit square through a point of the line has a corner on each side").1;
        if out.last() != Some(&p) {
            out.push(p);
        }
    }
    out
}

impl ClearanceRegion {
    /// L0.5 dense worst-case candidates (exact lattice points in the closed free space): the L0.4
    /// corner sources, every free bend vertex (expanded hole corners), offset samples along every
    /// outer and hole edge at the kernel support distance, and an interior lattice grid. The grid
    /// pitch is `spacing`, widened so the grid stays below ~4096 points.
    pub fn worst_case_candidates(&self, spacing: i64) -> Vec<Pt> {
        let mut out: Set<Pt> = self.corner_sources().0.into_iter().collect();
        out.extend(self.candidate_nodes());
        let bb = bbox4(&self.outer);
        let (w, h) = ((bb[2] - bb[0]) as i128, (bb[3] - bb[1]) as i128);
        let mut sp = spacing.max(1) as i128;
        while (w / sp + 1) * (h / sp + 1) > 4096 {
            sp *= 2;
        }
        let c = self.clearance;
        let n = self.outer.len();
        for i in 0..n {
            out.extend(offset_edge_samples(self.outer[i], self.outer[(i + 1) % n], c, sp as i64));
        }
        for hole in &self.holes {
            let hn = hole.len();
            for i in 0..hn {
                // CCW hole: the free side is on the right of h[i] -> h[i+1], i.e. left of the reverse
                out.extend(offset_edge_samples(hole[(i + 1) % hn], hole[i], c, sp as i64));
            }
        }
        let sp = sp as i64;
        let (x0, y0) = (bb[0].div_euclid(sp) * sp, bb[1].div_euclid(sp) * sp);
        let mut y = y0;
        while y <= bb[3] {
            let mut x = x0;
            while x <= bb[2] {
                out.insert([x, y]);
                x += sp;
            }
            y += sp;
        }
        out.into_iter().filter(|&p| self.point_free(p)).collect()
    }
}

// ---------------------------------------------------------------------------
// Multi-room / multi-storey building egress
// ---------------------------------------------------------------------------

/// Which rooms get the L0.5 dense worst-case source sampler when no explicit sources are given.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Sampler {
    /// L0.4 behaviour: corners only (a weak lower bound in rooms with holes)
    Corners,
    /// dense sampling in rooms with holes, corners elsewhere (default)
    Holes,
    /// dense sampling in every room
    All,
}

#[derive(Clone, Copy, Debug)]
pub struct EgressOptions {
    pub clearance_mm: i64,
    /// open-plan anchor pitch along `virtual` portals (mm); 0 = L0.4 midpoint-only crossing
    pub portal_spacing_mm: i64,
    /// dense worst-case sampling pitch (mm)
    pub sample_mm: i64,
    pub sampler: Sampler,
}

impl EgressOptions {
    pub fn new(clearance_mm: i64) -> Self {
        Self { clearance_mm, portal_spacing_mm: 500, sample_mm: 500, sampler: Sampler::Holes }
    }
}

pub struct EgressRoomInput {
    pub id: String,
    pub storey: String,
    pub region: RoomRegion,
    /// Explicit occupant points (mm); None -> `corner_sources`
    pub sources: Option<Vec<Pt>>,
}

/// An opening on a shared boundary segment [a, b]: a door (`virtual_portal = false`) or an
/// open-plan virtual boundary piece. `room_b = None` means the exterior (an exit).
pub struct PortalInput {
    pub id: String,
    pub a: Pt,
    pub b: Pt,
    pub room_a: usize,
    pub room_b: Option<usize>,
    pub virtual_portal: bool,
}

pub struct StairInput {
    pub id: String,
    pub room_a: usize,
    pub room_b: usize,
    pub entry_a: Pt,
    pub entry_b: Pt,
    pub length_m: f64,
    pub nosing_source: String,
}

#[derive(Clone, Copy)]
enum Hop {
    Vis,
    Throat(Pt),
    Exit(Pt, usize),
    Stair(usize),
}

/// Length in metres between two 2x-scaled lattice points (exact integer square, rounded sqrt).
fn len2_m(a: Pt, b: Pt) -> f64 {
    let dx = (a[0] - b[0]) as i128;
    let dy = (a[1] - b[1]) as i128;
    len_from_sq(dx * dx + dy * dy) / 2000.0
}

/// Extra per-run facts the JSON does not carry (used by the IBC layer and the travel certificate).
pub struct EgressRun {
    pub json: V,
    /// per room: index (into `portals`) of the exit portal that ends its reported worst path
    pub exit_portal: Vec<Option<usize>>,
    /// per room: the exact worst point (2x mm) and the graph node its path starts from
    pub worst: Vec<Option<(Pt, usize)>>,
    /// per room: when a dense worst-case sample beat every listed source, the sample point (2x mm)
    /// and every graph node in the same room visible from it (used by the travel certificate)
    pub dense_vis: Vec<Option<(Pt, Vec<usize>)>>,
    /// the solved graph: nodes (room, 2x point), adjacency (to, f64 weight, edge kind), dist, pred
    pub graph: EgressGraph,
}

/// Edge kinds of the egress graph with the exact data needed to bound their lengths.
#[derive(Clone, Copy, Debug)]
pub enum EdgeKind {
    /// straight visibility leg between two room nodes
    Vis,
    /// door / open-plan throat: node -> anchor -> node (anchor in 2x mm)
    Throat(Pt),
    /// exit link: node -> anchor on an exterior portal (portal index)
    Exit(Pt, usize),
    /// stair link (length from `StairInput::length_m`; stair index)
    Stair(usize),
}

pub struct EgressGraph {
    pub nodes: Vec<(usize, Pt)>,
    pub adj: Vec<Vec<(usize, f64, EdgeKind)>>,
    pub dist: Vec<f64>,
    pub pred: Vec<Option<usize>>,
    /// index of the virtual EXIT node (== nodes.len())
    pub exit: usize,
}

/// Building-wide physical egress: per-room regularized visibility graphs (with clearance) stitched
/// through door / virtual-portal throats and stairs, then multi-source Dijkstra from every exit.
///
/// Every coordinate is doubled internally so portal midpoints are exact lattice points. Throat
/// model (c > 0): a portal of width w >= 2c is crossed along its perpendicular centreline between
/// approach points at depth c on either side (exact for axis-aligned portals; off-axis portals use
/// depth c + 1 mm rounded to the 0.5 mm lattice, never shallower than c). The approach points must
/// themselves be clear, so a door hard against a corner is honestly reported as blocked.
pub fn building_egress(
    rooms: &[EgressRoomInput],
    portals: &[PortalInput],
    stairs: &[StairInput],
    opts: &EgressOptions,
) -> Res<V> {
    Ok(building_egress_full(rooms, portals, stairs, opts)?.json)
}

/// `building_egress` plus the solved graph and per-room exit / worst-point facts.
pub fn building_egress_full(
    rooms: &[EgressRoomInput],
    portals: &[PortalInput],
    stairs: &[StairInput],
    opts: &EgressOptions,
) -> Res<EgressRun> {
    let clearance_mm = opts.clearance_mm;
    if clearance_mm < 0 || clearance_mm > 100_000 {
        return Err("CLEARANCE_RANGE".into());
    }
    let s2 = |p: Pt| -> Pt { [2 * p[0], 2 * p[1]] };
    let c2 = 2 * clearance_mm;
    let kernel = clearance_octagon(c2);
    let mut regs = Vec::with_capacity(rooms.len());
    for r in rooms {
        let reg2 = RoomRegion {
            id: r.id.clone(),
            outer: r.region.outer.iter().map(|&p| s2(p)).collect(),
            holes: r.region.holes.iter().map(|h| h.iter().map(|&p| s2(p)).collect()).collect(),
        };
        regs.push(ClearanceRegion::new(&reg2, c2)?);
    }

    let mut node_pt: Vec<(usize, Pt)> = Vec::new();
    let mut node_of: Vec<Map<Pt, usize>> = vec![Map::new(); rooms.len()];
    fn add_node(node_of: &mut [Map<Pt, usize>], node_pt: &mut Vec<(usize, Pt)>, room: usize, p: Pt) -> usize {
        *node_of[room].entry(p).or_insert_with(|| {
            node_pt.push((room, p));
            node_pt.len() - 1
        })
    }
    let mut links: Vec<(usize, Option<usize>, f64, Hop)> = Vec::new(); // (u, v or EXIT, w, hop)

    // Occupant sources: explicit, or corners (+ the L0.5 dense worst-case sampler, evaluated as
    // Dijkstra queries after the solve rather than as graph nodes)
    let mut room_sources: Vec<Vec<(Pt, Option<usize>)>> = Vec::with_capacity(rooms.len());
    let mut skipped_corners = vec![0usize; rooms.len()];
    let mut room_dense: Vec<Vec<Pt>> = vec![Vec::new(); rooms.len()];
    let mut sampler_of: Vec<&str> = vec!["explicit"; rooms.len()];
    for (ri, r) in rooms.iter().enumerate() {
        let srcs: Vec<Pt> = match &r.sources {
            Some(v) => v.iter().map(|&p| s2(p)).collect(),
            None => {
                let (s, k) = regs[ri].corner_sources();
                skipped_corners[ri] = k;
                let dense = match opts.sampler {
                    Sampler::Corners => false,
                    Sampler::Holes => !r.region.holes.is_empty(),
                    Sampler::All => true,
                };
                sampler_of[ri] = if dense { "dense" } else { "corners" };
                if dense {
                    let corners: Set<Pt> = s.iter().copied().collect();
                    room_dense[ri] = regs[ri]
                        .worst_case_candidates(2 * opts.sample_mm.max(1))
                        .into_iter()
                        .filter(|p| !corners.contains(p))
                        .collect();
                }
                s
            }
        };
        let mut list = Vec::new();
        for p in srcs {
            let id = if regs[ri].point_free(p) { Some(add_node(&mut node_of, &mut node_pt, ri, p)) } else { None };
            list.push((p, id));
        }
        room_sources.push(list);
    }

    // Portals (doors, virtual boundary pieces, exterior exits)
    let mut pinched: Vec<V> = Vec::new();
    let mut blocked_sides: Vec<V> = Vec::new();
    let mut portal_anchor_count = 0usize;
    for (pi, po) in portals.iter().enumerate() {
        let (a2, b2) = (s2(po.a), s2(po.b));
        let d = ((po.b[0] - po.a[0]) as i128, (po.b[1] - po.a[1]) as i128);
        let w_sq = d.0 * d.0 + d.1 * d.1;
        if w_sq == 0 {
            return Err(format!("DEGENERATE_PORTAL {}", po.id));
        }
        if clearance_mm > 0 && w_sq < 4 * (clearance_mm as i128) * (clearance_mm as i128) {
            pinched.push(json!({"portal": po.id, "virtual": po.virtual_portal}));
            continue;
        }
        let mid: Pt = [po.a[0] + po.b[0], po.a[1] + po.b[1]];
        // L0.5: open-plan pieces are crossed at every lattice anchor (always including the midpoint),
        // doors at their midpoint as in L0.4
        let anchors: Vec<Pt> = if po.virtual_portal && opts.portal_spacing_mm > 0 {
            portal_anchors(a2, b2, c2, 2 * opts.portal_spacing_mm)
        } else {
            vec![mid]
        };
        if anchors.is_empty() {
            pinched.push(json!({"portal": po.id, "virtual": po.virtual_portal}));
            continue;
        }
        // approach offset along the LEFT normal of a->b
        let off: Pt = if clearance_mm == 0 {
            [0, 0]
        } else if d.0 == 0 || d.1 == 0 {
            [-(d.1.signum() as i64) * c2, (d.0.signum() as i64) * c2]
        } else {
            // the wall's own obstacle reaches n.x >= n.mid + h_K(n), h_K(n) in [c|n|, 1.0196c|n|]:
            // start just past it and step outward until the rounded lattice point clears it exactly
            let n = (-d.1, d.0);
            let h = kernel.iter().map(|k| n.0 * k[0] as i128 + n.1 * k[1] as i128).max().unwrap();
            let len = (w_sq as f64).sqrt();
            let mut depth = h as f64 / len + 1.0;
            loop {
                let o = [(n.0 as f64 / len * depth).round() as i64, (n.1 as f64 / len * depth).round() as i64];
                if n.0 * o[0] as i128 + n.1 * o[1] as i128 >= h {
                    break o;
                }
                depth += 1.0;
            }
        };
        let mut side_of: Vec<i64> = Vec::new();
        for room in std::iter::once(po.room_a).chain(po.room_b) {
            side_of.push(
                regs[room]
                    .interior_side(a2, b2)
                    .ok_or_else(|| format!("PORTAL_NOT_ON_ROOM_BOUNDARY {} {}", po.id, rooms[room].id))?,
            );
        }
        let mut crossed = false;
        let mut blocked_rooms: Set<usize> = Set::new();
        for &at in &anchors {
            let mut sides: Vec<Option<(usize, Pt)>> = Vec::new();
            for (k, room) in std::iter::once(po.room_a).chain(po.room_b).enumerate() {
                let app = [at[0] + side_of[k] * off[0], at[1] + side_of[k] * off[1]];
                if regs[room].point_free(app) {
                    sides.push(Some((add_node(&mut node_of, &mut node_pt, room, app), app)));
                } else {
                    blocked_rooms.insert(room);
                    sides.push(None);
                }
            }
            match (po.room_b, sides.as_slice()) {
                (None, [Some((u, app))]) => {
                    links.push((*u, None, len2_m(*app, at), Hop::Exit(at, pi)));
                    crossed = true;
                }
                (Some(_), [Some((u, pa)), Some((v, pb))]) => {
                    links.push((*u, Some(*v), len2_m(*pa, at) + len2_m(at, *pb), Hop::Throat(at)));
                    crossed = true;
                }
                _ => {}
            }
        }
        // a side is reported blocked only when no anchor of the portal could be crossed
        if !crossed {
            for room in blocked_rooms {
                blocked_sides.push(json!({"portal": po.id, "room": rooms[room].id}));
            }
        }
        portal_anchor_count += anchors.len();
    }

    // Stairs
    let mut stairs_json = Vec::new();
    for (si, st) in stairs.iter().enumerate() {
        let (ea, eb) = (s2(st.entry_a), s2(st.entry_b));
        if !regs[st.room_a].point_in_region(ea) || !regs[st.room_b].point_in_region(eb) {
            return Err(format!("STAIR_ENTRY_OUTSIDE_ROOM {}", st.id));
        }
        if !(st.length_m.is_finite() && st.length_m > 0.0) {
            return Err(format!("BAD_STAIR_LENGTH {}", st.id));
        }
        let usable = regs[st.room_a].point_free(ea) && regs[st.room_b].point_free(eb);
        if usable {
            let u = add_node(&mut node_of, &mut node_pt, st.room_a, ea);
            let v = add_node(&mut node_of, &mut node_pt, st.room_b, eb);
            links.push((u, Some(v), st.length_m, Hop::Stair(si)));
        }
        stairs_json.push(json!({
            "id": st.id,
            "rooms": [rooms[st.room_a].id, rooms[st.room_b].id],
            "length_m": st.length_m,
            "nosing_source": st.nosing_source,
            "entries_clear": usable,
        }));
    }

    // Bend candidates, then intra-room visibility
    for (ri, cr) in regs.iter().enumerate() {
        for p in cr.candidate_nodes() {
            add_node(&mut node_of, &mut node_pt, ri, p);
        }
    }
    let n = node_pt.len();
    let exit = n;
    let mut adj: Vec<Vec<(usize, f64, Hop)>> = vec![Vec::new(); n + 1];
    let mut vis_edges = 0usize;
    for ri in 0..rooms.len() {
        let ids: Vec<usize> = node_of[ri].values().copied().collect();
        for x in 0..ids.len() {
            for y in (x + 1)..ids.len() {
                let (u, v) = (ids[x], ids[y]);
                if regs[ri].visible(node_pt[u].1, node_pt[v].1) {
                    let w = len2_m(node_pt[u].1, node_pt[v].1);
                    adj[u].push((v, w, Hop::Vis));
                    adj[v].push((u, w, Hop::Vis));
                    vis_edges += 1;
                }
            }
        }
    }
    for &(u, v, w, hop) in &links {
        let v = v.unwrap_or(exit);
        adj[u].push((v, w, hop));
        adj[v].push((u, w, hop));
    }

    // Multi-source Dijkstra from the virtual EXIT node; pred points one hop toward the exit
    let mut dist = vec![f64::INFINITY; n + 1];
    let mut pred: Vec<Option<(usize, Hop)>> = vec![None; n + 1];
    let mut heap = BinaryHeap::new();
    dist[exit] = 0.0;
    heap.push(State { cost: 0.0, node: exit });
    while let Some(State { cost, node }) = heap.pop() {
        if cost > dist[node] {
            continue;
        }
        for &(nxt, w, hop) in &adj[node] {
            let nd = cost + w;
            if nd < dist[nxt] {
                dist[nxt] = nd;
                pred[nxt] = Some((node, hop));
                heap.push(State { cost: nd, node: nxt });
            }
        }
    }

    let half = |p: Pt| -> V { json!([p[0] as f64 / 2.0, p[1] as f64 / 2.0]) };
    let wp = |room: usize, p: Pt| -> V { json!([rooms[room].storey, p[0] as f64 / 2.0, p[1] as f64 / 2.0]) };
    let path_of = |start: usize| -> Vec<V> {
        let mut out = vec![wp(node_pt[start].0, node_pt[start].1)];
        let mut cur = start;
        while let Some((nxt, hop)) = pred[cur] {
            let room = node_pt[cur].0;
            match hop {
                Hop::Vis | Hop::Stair(_) => out.push(wp(node_pt[nxt].0, node_pt[nxt].1)),
                Hop::Throat(m) => {
                    out.push(wp(room, m));
                    out.push(wp(node_pt[nxt].0, node_pt[nxt].1));
                }
                Hop::Exit(m, _) => out.push(wp(room, m)),
            }
            if nxt == exit {
                break;
            }
            cur = nxt;
        }
        out.dedup();
        out
    };

    // Dense worst-case queries: f(s) = min over room nodes v visible from s of dist[v] + |s - v|,
    // tested in increasing order of that cost so the first visible node is the minimiser.
    let mut dense_best: Vec<Option<(f64, Pt, usize)>> = vec![None; rooms.len()];
    let mut dense_unreachable = vec![0usize; rooms.len()];
    for ri in 0..rooms.len() {
        if room_dense[ri].is_empty() {
            continue;
        }
        let ids: Vec<usize> = node_of[ri].values().copied().filter(|&v| dist[v].is_finite()).collect();
        for &s in &room_dense[ri] {
            let mut cand: Vec<(f64, usize)> = ids.iter().map(|&v| (dist[v] + len2_m(s, node_pt[v].1), v)).collect();
            cand.sort_by(|x, y| x.0.partial_cmp(&y.0).unwrap_or(Ordering::Equal).then(x.1.cmp(&y.1)));
            match cand.into_iter().find(|&(_, v)| regs[ri].visible(s, node_pt[v].1)) {
                Some((d, v)) => {
                    if dense_best[ri].map_or(true, |b| d > b.0) {
                        dense_best[ri] = Some((d, s, v));
                    }
                }
                None => dense_unreachable[ri] += 1,
            }
        }
    }

    let exit_of = |start: usize| -> Option<usize> {
        let mut cur = start;
        while let Some((nxt, hop)) = pred[cur] {
            if let Hop::Exit(_, pi) = hop {
                return Some(pi);
            }
            if nxt == exit {
                break;
            }
            cur = nxt;
        }
        None
    };
    let mut exit_portal: Vec<Option<usize>> = vec![None; rooms.len()];
    let mut worst_of: Vec<Option<(Pt, usize)>> = vec![None; rooms.len()];
    let mut dense_vis: Vec<Option<(Pt, Vec<usize>)>> = vec![None; rooms.len()];
    let mut rooms_json = Vec::new();
    let mut unreachable: Vec<String> = Vec::new();
    let mut max_building: Option<f64> = None;
    let mut max_any = 0.0f64;
    for (ri, r) in rooms.iter().enumerate() {
        let mut srcs = Vec::new();
        let mut worst: Option<(f64, usize, Pt)> = None;
        let mut all_ok = !room_sources[ri].is_empty();
        let mut not_clear = 0usize;
        for &(p, id) in &room_sources[ri] {
            if id.is_none() {
                not_clear += 1;
            }
            let d = id.map(|i| dist[i]).filter(|d| d.is_finite());
            match (d, id) {
                (Some(dv), Some(i)) => {
                    max_any = max_any.max(dv);
                    if worst.map_or(true, |w| dv > w.0) {
                        worst = Some((dv, i, p));
                    }
                }
                _ => all_ok = false,
            }
            srcs.push(json!({"at": half(p), "travel_m": d}));
        }
        let listed = worst.map(|w| w.0);
        if dense_unreachable[ri] > 0 {
            all_ok = false;
        }
        if room_sources[ri].is_empty() && dense_best[ri].is_some() && dense_unreachable[ri] == 0 {
            all_ok = true; // every corner was pinched away but the dense samples all reach an exit
        }
        // the dense worst point replaces the listed worst only when strictly farther
        let dense_wins = match (listed, dense_best[ri]) {
            (Some(l), Some(d)) => d.0 > l,
            (None, Some(_)) => true,
            _ => false,
        };
        let start = if dense_wins { dense_best[ri].map(|d| (d.1, d.2)) } else { worst.map(|w| (w.2, w.1)) };
        exit_portal[ri] = start.and_then(|(_, v)| exit_of(v));
        worst_of[ri] = start;
        let (travel_pt, path) = if dense_wins {
            let d = dense_best[ri].unwrap();
            let vis: Vec<usize> = node_of[ri]
                .values()
                .copied()
                .filter(|&u| regs[ri].visible(d.1, node_pt[u].1))
                .collect();
            dense_vis[ri] = Some((d.1, vis));
            max_any = max_any.max(d.0);
            let mut p = vec![wp(ri, d.1)];
            p.extend(path_of(d.2));
            p.dedup();
            (Some((d.0, d.1)), p)
        } else {
            match worst {
                Some(w) => (Some((w.0, w.2)), path_of(w.1)),
                None => (None, Vec::new()),
            }
        };
        let travel = if all_ok { travel_pt.map(|w| w.0) } else { None };
        match travel {
            Some(t) => max_building = Some(max_building.map_or(t, |m| m.max(t))),
            None => unreachable.push(r.id.clone()),
        }
        rooms_json.push(json!({
            "room": r.id,
            "storey": r.storey,
            "travel_m": travel,
            "worst_source": travel_pt.map(|w| half(w.1)),
            "path": path,
            "sources": srcs,
            "sources_not_clear": not_clear,
            "corner_sources_skipped": skipped_corners[ri],
            "sampler": sampler_of[ri],
            "listed_travel_m": listed,
            "dense_samples": room_dense[ri].len(),
            "dense_unreachable": dense_unreachable[ri],
            "sample_mm": if room_dense[ri].is_empty() { V::Null } else { json!(opts.sample_mm) },
        }));
    }

    let json = json!({
        "clearance_mm": clearance_mm,
        "clearance_model": if clearance_mm == 0 {
            "zero clearance: regularized cl(int(F)) visibility"
        } else {
            "free space R (-) K, K = integer 16-gon circumscribing the clearance disk: mitered convex room corners, faceted hole / reflex corners (polygonal, not circular arcs), wall offsets in [c, 1.0196c]"
        },
        "portal_model": if opts.portal_spacing_mm > 0 {
            "doors are crossed at their exact midpoint; open-plan (virtual) pieces at every exact lattice anchor of a midpoint-centred grid (anchors at clearance c are a subset of those at 0 and always include the midpoint), so travel is <= the L0.4 midpoint-only model and converges to the true crossing as the pitch shrinks"
        } else {
            "doors and open-plan (virtual) boundary pieces are crossed through their exact midpoint (L0.4 model; an upper bound for virtual pieces)"
        },
        "portal_spacing_mm": opts.portal_spacing_mm,
        "portal_anchors": portal_anchor_count,
        "sampler": match opts.sampler { Sampler::Corners => "corners", Sampler::Holes => "holes", Sampler::All => "all" },
        "sample_mm": opts.sample_mm,
        "eps_bound_m": (n as f64 + 2.0) * f64::EPSILON * max_any.max(1.0),
        "max_building_travel_m": max_building,
        "unreachable_rooms": unreachable,
        "pinched_portals": pinched,
        "blocked_portal_sides": blocked_sides,
        "stairs": stairs_json,
        "rooms": rooms_json,
        "graph": {"nodes": n + 1, "visibility_edges": vis_edges, "links": links.len()},
    });
    let pred_node: Vec<Option<usize>> = pred.iter().map(|p| p.map(|(n, _)| n)).collect();
    let kinds: Vec<Vec<(usize, f64, EdgeKind)>> = adj
        .iter()
        .map(|row| {
            row.iter()
                .map(|&(v, w, h)| {
                    let k = match h {
                        Hop::Vis => EdgeKind::Vis,
                        Hop::Throat(m) => EdgeKind::Throat(m),
                        Hop::Exit(m, pi) => EdgeKind::Exit(m, pi),
                        Hop::Stair(si) => EdgeKind::Stair(si),
                    };
                    (v, w, k)
                })
                .collect()
        })
        .collect();
    Ok(EgressRun {
        json,
        exit_portal,
        worst: worst_of,
        dense_vis,
        graph: EgressGraph { nodes: node_pt, adj: kinds, dist, pred: pred_node, exit },
    })
}

// ---------------------------------------------------------------------------------------------
// L0.6 proof-carrying travel certificates (strata.travel_certificate/1)
//
// Exact integer scale K = 2_000_000 (1 unit = 0.5 um). Every edge weight is bracketed as exact
// integers [wl, wh] with wl / K <= true_length_m <= wh / K (for 2x-mm points a, b:
// wl^2 <= ((ax-bx)^2 + (ay-by)^2) * 1_000_000 <= wh^2, wh - wl <= 1). Exact u128 Dijkstra over
// wl gives dual potentials p[v] proving lower bounds (p[v] <= p[u] + wl on every edge, p[exit] = 0);
// each room's worst-point witness path sums wh along its edges to prove the upper bound.
// ---------------------------------------------------------------------------------------------

const CERT_SCALE: u128 = 2_000_000;

fn isqrt_u128(n: u128) -> u128 {
    if n < 2 {
        return n;
    }
    let mut x = 1u128 << ((128 - n.leading_zeros() + 1) / 2);
    loop {
        let y = (x + n / x) / 2;
        if y >= x {
            return x;
        }
        x = y;
    }
}

/// Exact integer bracket (wl, wh) at scale K = 2_000_000 for Euclidean distance between 2x-mm points.
/// Satisfies wl / 2_000_000 <= sqrt(dx^2 + dy^2) / 2000 <= wh / 2_000_000 with wh - wl <= 1.
fn seg_bracket(a: Pt, b: Pt) -> (u128, u128) {
    let dx = (a[0] - b[0]).unsigned_abs() as u128;
    let dy = (a[1] - b[1]).unsigned_abs() as u128;
    let d2 = dx * dx + dy * dy;
    let m = d2 * 1_000_000u128;
    let r = isqrt_u128(m);
    let wh = if r * r == m { r } else { r + 1 };
    (r, wh)
}

/// Exact integer bracket (wl, wh) at scale K = 2_000_000 for the exact binary rational value of f64.
fn f64_bracket(len_m: f64) -> Res<(u128, u128)> {
    if !(len_m.is_finite() && len_m >= 0.0 && len_m <= 1e9) {
        return Err("CERT_BAD_STAIR_LENGTH".into());
    }
    let bits = len_m.to_bits();
    let exp_bits = ((bits >> 52) & 0x7ff) as i32;
    let frac = bits & ((1u64 << 52) - 1);
    if exp_bits == 0 {
        return Ok(if frac == 0 { (0, 0) } else { (0, 1) });
    }
    let mant = (1u128 << 52) | (frac as u128);
    let shift = exp_bits - 1023 - 52;
    let num = mant * CERT_SCALE;
    if shift >= 0 {
        let s = shift as u32;
        if s >= 50 {
            return Err("CERT_OVERFLOW".into());
        }
        let v = num << s;
        Ok((v, v))
    } else {
        let k = (-shift) as u32;
        if k >= 128 {
            Ok((0, if num == 0 { 0 } else { 1 }))
        } else {
            let wl = num >> k;
            let rem = num & ((1u128 << k) - 1);
            let wh = if rem == 0 { wl } else { wl + 1 };
            Ok((wl, wh))
        }
    }
}

fn as_u64(v: u128) -> Res<u64> {
    u64::try_from(v).map_err(|_| "CERT_OVERFLOW".to_string())
}

#[derive(Copy, Clone, Eq, PartialEq)]
struct CertState {
    cost: u128,
    node: usize,
}
impl Ord for CertState {
    fn cmp(&self, other: &Self) -> Ordering {
        other.cost.cmp(&self.cost).then_with(|| other.node.cmp(&self.node))
    }
}
impl PartialOrd for CertState {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Emit a self-contained `strata.travel_certificate/1` proof object from a solved `EgressRun`.
pub fn build_travel_certificate(
    run: &EgressRun,
    rooms: &[EgressRoomInput],
    stairs: &[StairInput],
    portals: &[PortalInput],
    clearance_mm: i64,
) -> Res<V> {
    let g = &run.graph;
    let exit = g.exit;
    let mut node_meta: Vec<Option<(usize, Pt)>> = g.nodes.iter().map(|&x| Some(x)).collect();
    node_meta.push(None); // index == exit

    // Append dedicated nodes for any room where a dense worst-case sample beat all listed sources
    let mut room_start_node: Vec<Option<usize>> = vec![None; rooms.len()];
    let mut extra_vis: Vec<(usize, usize)> = Vec::new();
    for ri in 0..rooms.len() {
        if run.json["rooms"][ri]["travel_m"].as_f64().is_none() {
            continue;
        }
        if let Some((pt, ref vis_list)) = run.dense_vis[ri] {
            let s_idx = node_meta.len();
            node_meta.push(Some((ri, pt)));
            for &u in vis_list {
                extra_vis.push((s_idx, u));
            }
            room_start_node[ri] = Some(s_idx);
        } else if let Some((_, v)) = run.worst[ri] {
            room_start_node[ri] = Some(v);
        }
    }

    let n_total = node_meta.len();
    let mut cadj: Vec<Vec<(usize, u128, u128)>> = vec![Vec::new(); n_total];
    let mut edges_json: Vec<V> = Vec::new();

    for u in 0..g.adj.len() {
        for &(v, _, kind) in &g.adj[u] {
            if u >= v {
                continue;
            }
            let (wl, wh, ej) = match kind {
                EdgeKind::Vis => {
                    let a = node_meta[u].ok_or("CERT_BAD_NODE")?.1;
                    let b = node_meta[v].ok_or("CERT_BAD_NODE")?.1;
                    let (wl, wh) = seg_bracket(a, b);
                    (wl, wh, json!({"u": u, "v": v, "kind": "vis", "wl": as_u64(wl)?, "wh": as_u64(wh)?}))
                }
                EdgeKind::Throat(anchor) => {
                    let a = node_meta[u].ok_or("CERT_BAD_NODE")?.1;
                    let b = node_meta[v].ok_or("CERT_BAD_NODE")?.1;
                    let (wl1, wh1) = seg_bracket(a, anchor);
                    let (wl2, wh2) = seg_bracket(anchor, b);
                    let (wl, wh) = (wl1 + wl2, wh1 + wh2);
                    (
                        wl,
                        wh,
                        json!({"u": u, "v": v, "kind": "throat", "anchor_2x_mm": anchor, "wl": as_u64(wl)?, "wh": as_u64(wh)?}),
                    )
                }
                EdgeKind::Exit(anchor, _pi) => {
                    let geom_node = if v == exit { u } else { v };
                    let a = node_meta[geom_node].ok_or("CERT_BAD_NODE")?.1;
                    let (wl, wh) = seg_bracket(a, anchor);
                    (
                        wl,
                        wh,
                        json!({"u": u, "v": v, "kind": "exit", "anchor_2x_mm": anchor, "wl": as_u64(wl)?, "wh": as_u64(wh)?}),
                    )
                }
                EdgeKind::Stair(si) => {
                    let st = stairs.get(si).ok_or("CERT_BAD_STAIR")?;
                    let (wl, wh) = f64_bracket(st.length_m)?;
                    (
                        wl,
                        wh,
                        json!({"u": u, "v": v, "kind": "stair", "stair": st.id, "length_m": st.length_m, "wl": as_u64(wl)?, "wh": as_u64(wh)?}),
                    )
                }
            };
            cadj[u].push((v, wl, wh));
            cadj[v].push((u, wl, wh));
            edges_json.push(ej);
        }
    }
    for (s_idx, u) in extra_vis {
        let a = node_meta[s_idx].ok_or("CERT_BAD_NODE")?.1;
        let b = node_meta[u].ok_or("CERT_BAD_NODE")?.1;
        let (wl, wh) = seg_bracket(a, b);
        cadj[s_idx].push((u, wl, wh));
        cadj[u].push((s_idx, wl, wh));
        edges_json.push(json!({"u": s_idx, "v": u, "kind": "vis", "wl": as_u64(wl)?, "wh": as_u64(wh)?}));
    }

    // Exact u128 Dijkstra on wl from exit -> feasible dual potentials p[v]
    let mut pot = vec![u128::MAX; n_total];
    let mut pred: Vec<Option<(usize, u128)>> = vec![None; n_total];
    let mut heap = BinaryHeap::new();
    pot[exit] = 0;
    heap.push(CertState { cost: 0, node: exit });
    while let Some(CertState { cost, node }) = heap.pop() {
        if cost > pot[node] {
            continue;
        }
        for &(nxt, wl, wh) in &cadj[node] {
            let nd = cost.checked_add(wl).ok_or("CERT_OVERFLOW")?;
            if nd < pot[nxt] {
                pot[nxt] = nd;
                pred[nxt] = Some((node, wh));
                heap.push(CertState { cost: nd, node: nxt });
            }
        }
    }

    // Extract primal upper bounds and next hops for all reachable nodes before zeroing potentials
    let mut node_hi: Vec<Option<u128>> = vec![None; n_total];
    let mut node_next: Vec<Option<usize>> = vec![None; n_total];
    node_hi[exit] = Some(0);
    for u in 0..n_total {
        if u == exit || pot[u] == u128::MAX {
            continue;
        }
        node_next[u] = pred[u].map(|(nxt, _)| nxt);
        let mut chain = Vec::new();
        let mut cur = u;
        while node_hi[cur].is_none() {
            let (nxt, wh) = pred[cur].ok_or("CERT_BROKEN_WITNESS")?;
            chain.push((cur, nxt, wh));
            cur = nxt;
            if chain.len() > n_total {
                return Err("CERT_CYCLE".into());
            }
        }
        let mut acc = node_hi[cur].unwrap();
        for &(c, _, wh) in chain.iter().rev() {
            acc = acc.checked_add(wh).ok_or("CERT_OVERFLOW")?;
            node_hi[c] = Some(acc);
        }
    }

    let mut claims_json: Vec<V> = Vec::new();
    let mut unreachable_rooms: Vec<String> = Vec::new();
    let mut reachable_rooms: Vec<usize> = Vec::new();
    for (ri, r) in rooms.iter().enumerate() {
        let Some(travel_m) = run.json["rooms"][ri]["travel_m"].as_f64() else {
            // Omit dummy traversal-only rooms (empty explicit source list)
            if !r.sources.as_ref().map_or(false, |s| s.is_empty()) {
                unreachable_rooms.push(r.id.clone());
            }
            continue;
        };
        let Some(start) = room_start_node[ri] else {
            unreachable_rooms.push(r.id.clone());
            continue;
        };
        if pot[start] == u128::MAX {
            unreachable_rooms.push(r.id.clone());
            continue;
        }
        reachable_rooms.push(ri);
        let mut witness = vec![start];
        let mut hi: u128 = 0;
        let mut cur = start;
        let mut guard = 0usize;
        while cur != exit {
            let (nxt, wh) = pred[cur].ok_or("CERT_BROKEN_WITNESS")?;
            hi = hi.checked_add(wh).ok_or("CERT_OVERFLOW")?;
            witness.push(nxt);
            cur = nxt;
            guard += 1;
            if guard > n_total {
                return Err("CERT_CYCLE".into());
            }
        }
        let lo = pot[start];
        claims_json.push(json!({
            "room": r.id,
            "storey": r.storey,
            "node": start,
            "lo": as_u64(lo)?,
            "hi": as_u64(hi)?,
            "lo_m": lo as f64 / CERT_SCALE as f64,
            "hi_m": hi as f64 / CERT_SCALE as f64,
            "travel_m": travel_m,
            "witness": witness,
        }));
    }

    // L0.8: whole-room exact F_c continuous travel claims for ALL clearance_mm >= 0
    let mut continuous_claims: Vec<V> = Vec::new();
    let mut pinched_unreachable: Vec<V> = Vec::new();
    let mut empty_fc_rooms: Vec<String> = Vec::new();
    for &ri in &reachable_rooms {
        build_continuous_claims_fc(
            ri,
            &rooms[ri],
            clearance_mm,
            g,
            &node_meta,
            &pot,
            &node_hi,
            &mut continuous_claims,
            &mut pinched_unreachable,
            &mut empty_fc_rooms,
        )?;
    }

    // L0.9: sound lower bound on TRUE travel (the claims above bound the anchored model)
    let rlb = relaxed_lower_bounds(rooms, portals, stairs, LB_PITCH_MM)?;
    let mut lb_claims: Vec<V> = Vec::new();
    for &ri in &reachable_rooms {
        let mut best: Option<(u128, Pt)> = None;
        for pt in run.worst[ri].map(|w| w.0).into_iter().chain(run.dense_vis[ri].as_ref().map(|d| d.0)) {
            if let Some(v) = rlb.at(ri, pt) {
                if best.map_or(true, |b| v > b.0) {
                    best = Some((v, pt));
                }
            }
        }
        if let Some((v, pt)) = best {
            lb_claims.push(json!({"room": rooms[ri].id, "storey": rooms[ri].storey, "pt_2x_mm": pt, "lo": as_u64(v)?, "lo_m": v as f64 / CERT_SCALE as f64}));
        }
    }
    let sound_lb = rlb.to_json(rooms, portals, stairs, lb_claims)?;

    // L0.8: include validated 2x-mm room polygons for every room in the run so any
    // standalone zero-trust verifier can check every discrete `vis` edge against F_c.
    let mut room_regions_json: Vec<V> = Vec::with_capacity(rooms.len());
    for r in rooms {
        let reg2 = RoomRegion {
            id: r.id.clone(),
            outer: r.region.outer.iter().map(|&p| [2 * p[0], 2 * p[1]]).collect(),
            holes: r.region.holes.iter().map(|h| h.iter().map(|&p| [2 * p[0], 2 * p[1]]).collect()).collect(),
        };
        let (outer_2x, holes_2x) = validate_room_region(&reg2)?;
        room_regions_json.push(json!({
            "room": r.id,
            "storey": r.storey,
            "outer_2x_mm": outer_2x,
            "holes_2x_mm": holes_2x,
        }));
    }

    // Disconnected components have no edge to any reachable node, so potential 0 satisfies
    // |p[u] - p[v]| <= wl globally without affecting any claimed node.
    let mut potentials_json: Vec<u64> = Vec::with_capacity(n_total);
    for p in pot {
        potentials_json.push(as_u64(if p == u128::MAX { 0 } else { p })?);
    }
    let node_hi_json: Vec<V> = node_hi
        .iter()
        .map(|o| match o {
            Some(v) => Ok(json!(as_u64(*v)?)),
            None => Ok(V::Null),
        })
        .collect::<Res<Vec<_>>>()?;
    let node_next_json: Vec<V> = node_next.iter().map(|o| json!(o)).collect();
    let nodes_json: Vec<V> = node_meta
        .iter()
        .enumerate()
        .map(|(id, m)| match m {
            Some((ri, pt)) => json!({"id": id, "room": rooms[*ri].id, "storey": rooms[*ri].storey, "pt_2x_mm": pt}),
            None => json!({"id": id, "room": V::Null, "storey": V::Null, "pt_2x_mm": V::Null}),
        })
        .collect();

    Ok(json!({
        "schema": "strata.travel_certificate/1",
        "scale": CERT_SCALE as u64,
        "clearance_mm": clearance_mm,
        "node_count": n_total,
        "exits": [exit],
        "nodes": nodes_json,
        "edges": edges_json,
        "potentials": potentials_json,
        "node_hi": node_hi_json,
        "node_next": node_next_json,
        "room_regions": room_regions_json,
        "claims": claims_json,
        "continuous_scope": "whole_room_exact_fc",
        "continuous_semantics": "continuous_claims bracket the sup over F_c of the ANCHORED model (doors crossed at midpoints, open-plan boundaries at lattice anchors); hi is a sound upper bound on true travel, lo is not a lower bound on true travel -- use sound_lb",
        "sound_lb": sound_lb,
        "continuous_claims": continuous_claims,
        "pinched_unreachable_components": pinched_unreachable,
        "empty_fc_rooms": empty_fc_rooms,
        "unreachable_rooms": unreachable_rooms,
    }))
}

/// Exact integer bracket (wl, wh) at scale K = 2_000_000 for points in `sub_scale` units
/// (where 1 sub_unit = 1 / (2000 * sub_scale) metres).
#[inline]
fn seg_bracket_sub(a: Pt, b: Pt, sub_scale: u128) -> (u128, u128) {
    let dx = (a[0] as i128 - b[0] as i128).unsigned_abs();
    let dy = (a[1] as i128 - b[1] as i128).unsigned_abs();
    let d2 = dx * dx + dy * dy;
    let m = d2 * 1_000_000u128;
    let r = isqrt_u128(m);
    let q = r / sub_scale;
    let qs = q * sub_scale;
    let wh = if qs * qs == m { q } else { q + 1 };
    (q, wh)
}

fn cross_rat(a: &RPt, b: &RPt, c: &RPt) -> BigRat {
    &(&(&b.0 - &a.0) * &(&c.1 - &a.1)) - &(&(&b.1 - &a.1) * &(&c.0 - &a.0))
}

fn seg_bracket_rat(a: &RPt, b: &RPt) -> Res<(u128, u128)> {
    let dx = &a.0 - &b.0;
    let dy = &a.1 - &b.1;
    let d2 = &(&dx * &dx) + &(&dy * &dy);
    let m = &d2 * &BigRat::from_i128(1_000_000);
    let (q, rem) = m.num.div_rem_nonneg(&m.den);
    let r = q.isqrt();
    let r_u = r.to_u128().ok_or("CERT_OVERFLOW")?;
    let exact = rem.is_zero() && (&r * &r) == q;
    Ok((r_u, if exact { r_u } else { r_u + 1 }))
}

fn point_in_convex_ccw_rat(x: &BigRat, y: &BigRat, poly: &[RPt]) -> bool {
    let n = poly.len();
    for i in 0..n {
        let a = &poly[i];
        let b = &poly[(i + 1) % n];
        let cr = &(&(&b.0 - &a.0) * &(y - &a.1)) - &(&(&b.1 - &a.1) * &(x - &a.0));
        if cr.signum() < 0 {
            return false;
        }
    }
    true
}

/// Strip collinear boundary points on a convex CCW BigRat polygon and fan-triangulate into strictly CCW triangles.
fn triangulate_convex_rat(poly: &[RPt]) -> Vec<[RPt; 3]> {
    let n = poly.len();
    let mut clean: Vec<RPt> = Vec::with_capacity(n);
    for i in 0..n {
        let a = &poly[(i + n - 1) % n];
        let b = &poly[i];
        let c = &poly[(i + 1) % n];
        if !cross_rat(a, b, c).is_zero() {
            clean.push(b.clone());
        }
    }
    let mut out = Vec::new();
    for k in 1..clean.len().saturating_sub(1) {
        let cr = cross_rat(&clean[0], &clean[k], &clean[k + 1]);
        if cr.is_pos() {
            out.push([clean[0].clone(), clean[k].clone(), clean[k + 1].clone()]);
        }
    }
    out
}

/// Exact regularized visibility in `F_c = cl(int(R \ union(obs)))` on scaled integer coordinates.
fn fc_visible_sub(
    outer: &[Pt],
    holes: &[Vec<Pt>],
    obs: &[Vec<Pt>],
    p: Pt,
    q: Pt,
) -> bool {
    if obs.is_empty() {
        return segment_visible(outer, holes, p, q);
    }
    for o in obs {
        if seg_hits_open_convex(p, q, o) {
            return false;
        }
    }
    if !segment_visible(outer, holes, p, q) {
        return false;
    }
    if p == q {
        return true;
    }
    let (bx0, bx1) = (p[0].min(q[0]), p[0].max(q[0]));
    let (by0, by1) = (p[1].min(q[1]), p[1].max(q[1]));
    let dx = q[0] as i128 - p[0] as i128;
    let dy = q[1] as i128 - p[1] as i128;
    let dd = dx * dx + dy * dy;
    let mut hits: Vec<(i128, Pt)> = vec![(0, p), (dd, q)];
    for ring in std::iter::once(outer).chain(holes.iter().chain(obs.iter()).map(|h| h.as_slice())) {
        for &a in ring {
            if bx0 <= a[0] && a[0] <= bx1 && by0 <= a[1] && a[1] <= by1 && cross128(p, q, a) == 0 {
                hits.push(((a[0] as i128 - p[0] as i128) * dx + (a[1] as i128 - p[1] as i128) * dy, a));
            }
        }
    }
    let co = ring_is_ccw(outer);
    let hc: Vec<bool> = holes.iter().map(|h| ring_is_ccw(h)).collect();
    let half = |d: (i128, i128)| -> u8 {
        if d.1 > 0 || (d.1 == 0 && d.0 > 0) { 0 } else { 1 }
    };
    let cmp_dir = |a: &(i128, i128), b: &(i128, i128)| -> Ordering {
        let (ha, hb) = (half(*a), half(*b));
        if ha != hb {
            return ha.cmp(&hb);
        }
        0.cmp(&xcross(*a, *b))
    };

    // Obstacle pinch-vertex guard on strictly interior hits
    for &(t, v) in &hits[2..] {
        if t <= 0 || t >= dd {
            continue;
        }
        let mut rays: Vec<(i128, i128)> = Vec::new();
        for ring in std::iter::once(outer).chain(holes.iter().chain(obs.iter()).map(|h| h.as_slice())) {
            let rn = ring.len();
            for i in 0..rn {
                if ring[i] == v {
                    rays.push(vsub(ring[(i + rn - 1) % rn], v));
                    rays.push(vsub(ring[(i + 1) % rn], v));
                }
            }
        }
        if rays.len() <= 2 {
            continue;
        }
        rays.sort_by(cmp_dir);
        let mut b_rays: Vec<(i128, i128)> = Vec::new();
        for r in rays {
            if b_rays.last().map_or(true, |last| cmp_dir(last, &r) != Ordering::Equal) {
                b_rays.push(r);
            }
        }
        let m = b_rays.len();
        let v2 = dbl(v);
        let mut sector_free = vec![false; m];
        for i in 0..m {
            let a = b_rays[i];
            let b = b_rays[(i + 1) % m];
            let la = a.0.abs() + a.1.abs();
            let lb = b.0.abs() + b.1.abs();
            let cr = xcross(a, b);
            let bis_raw = if cr > 0 {
                (a.0 * lb + b.0 * la, a.1 * lb + b.1 * la)
            } else if cr < 0 {
                (-(a.0 * lb + b.0 * la), -(a.1 * lb + b.1 * la))
            } else {
                (-a.1, a.0)
            };
            let bg = gcd128(bis_raw.0, bis_raw.1).max(1);
            let bis = (bis_raw.0 / bg, bis_raw.1 / bg);
            sector_free[i] = local_status_half(v2, bis, outer, co) == PtLoc::In
                && holes.iter().zip(&hc).all(|(h, &c)| local_status_half(v2, bis, h, c) == PtLoc::Out)
                && obs.iter().all(|o| local_status_half(v2, bis, o, true) == PtLoc::Out);
        }
        let dir_sectors = |d: (i128, i128)| -> Vec<usize> {
            for i in 0..m {
                if cmp_dir(&b_rays[i], &d) == Ordering::Equal {
                    let mut s = Vec::new();
                    if sector_free[(i + m - 1) % m] {
                        s.push((i + m - 1) % m);
                    }
                    if sector_free[i] {
                        s.push(i);
                    }
                    return s;
                }
            }
            let pos = b_rays.partition_point(|r| cmp_dir(r, &d) == Ordering::Less);
            let sec = if pos == 0 { m - 1 } else { pos - 1 };
            if sector_free[sec] { vec![sec] } else { vec![] }
        };
        let s_in = dir_sectors(vsub(p, v));
        let s_out = dir_sectors(vsub(q, v));
        if !s_in.iter().any(|si| s_out.contains(si)) {
            return false;
        }
    }

    // Regularized midpoint check against obstacles too (rejects 1-D corridors along obstacle seams)
    hits.sort_unstable_by_key(|h| h.0);
    hits.dedup_by_key(|h| h.0);
    for w in hits.windows(2) {
        let m2 = [w[0].1[0] + w[1].1[0], w[0].1[1] + w[1].1[1]];
        let on_obs = obs.iter().any(|o| point_in_ring_half(m2, o) == PtLoc::On);
        if on_obs {
            let mut ok_n = false;
            for nrm in [(-dy, dx), (dy, -dx)] {
                if local_status_half(m2, nrm, outer, co) == PtLoc::In
                    && holes.iter().zip(&hc).all(|(h, &c)| local_status_half(m2, nrm, h, c) == PtLoc::Out)
                    && obs.iter().all(|o| local_status_half(m2, nrm, o, true) == PtLoc::Out)
                {
                    ok_n = true;
                    break;
                }
            }
            if !ok_n {
                return false;
            }
        }
    }
    true
}

#[derive(Clone, Eq, PartialEq)]
struct TriState {
    u: u128,
    uid: usize,
    tri: [Pt; 3],
    /// L0.9 (CE5): graph node that sees all of the triangle; its bound is then exact at a vertex
    cone: Option<usize>,
}
impl Ord for TriState {
    fn cmp(&self, other: &Self) -> Ordering {
        self.u.cmp(&other.u).then_with(|| other.uid.cmp(&self.uid))
    }
}
impl PartialOrd for TriState {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Clone, Eq, PartialEq)]
struct RatTriState {
    u: u128,
    uid: usize,
    tri: [RPt; 3],
}
impl Ord for RatTriState {
    fn cmp(&self, other: &Self) -> Ordering {
        self.u.cmp(&other.u).then_with(|| other.uid.cmp(&self.uid))
    }
}
impl PartialOrd for RatTriState {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Materialize exact `F_c = cl(int(R \ union(O_e)))` for room `ri` and compute whole-room
/// continuous branch-and-bound certificates on each reachable connected component of `F_c`.
#[allow(clippy::too_many_arguments)]
fn build_continuous_claims_fc(
    ri: usize,
    room: &EgressRoomInput,
    clearance_mm: i64,
    g: &EgressGraph,
    node_meta: &[Option<(usize, Pt)>],
    pot: &[u128],
    node_hi: &[Option<u128>],
    out_claims: &mut Vec<V>,
    pinched_unreachable: &mut Vec<V>,
    empty_fc_rooms: &mut Vec<String>,
) -> Res<()> {
    let reg2 = RoomRegion {
        id: room.id.clone(),
        outer: room.region.outer.iter().map(|&p| [2 * p[0], 2 * p[1]]).collect(),
        holes: room.region.holes.iter().map(|h| h.iter().map(|&p| [2 * p[0], 2 * p[1]]).collect()).collect(),
    };
    let (outer_2x, holes_2x) = validate_room_region(&reg2)?;
    let mut area2_2x = signed_area2(&outer_2x);
    for h in &holes_2x {
        area2_2x -= signed_area2(h);
    }
    if area2_2x <= 0 {
        return Err("CONTINUOUS_NONPOSITIVE_AREA".into());
    }

    let mut room_nodes_2x: Vec<(usize, Pt, u128, u128)> = Vec::new();
    for uid in 0..g.nodes.len() {
        if let Some((r_idx, pt_2x)) = node_meta[uid] {
            if r_idx == ri {
                if let Some(nhi) = node_hi[uid] {
                    if pot[uid] < u128::MAX {
                        room_nodes_2x.push((uid, pt_2x, pot[uid], nhi));
                    }
                }
            }
        }
    }
    if room_nodes_2x.is_empty() {
        return Err(format!("CONTINUOUS_NO_ROOM_NODES {}", room.id));
    }

    let c2 = 2 * clearance_mm;
    let mut obstacles_2x: Vec<Vec<Pt>> = Vec::new();
    if c2 > 0 {
        for ring in std::iter::once(&outer_2x).chain(holes_2x.iter()) {
            for i in 0..ring.len() {
                obstacles_2x.push(clearance_obstacle(ring[i], ring[(i + 1) % ring.len()], c2));
            }
        }
    }

    struct CompData {
        base_tris: Vec<[RPt; 3]>,
        loops: Vec<Vec<RPt>>,
        area2_2x: BigRat,
        nodes: Vec<(usize, Pt, u128, u128)>,
    }

    let comps: Vec<CompData> = if clearance_mm == 0 {
        let base_tris_i = if holes_2x.is_empty() {
            triangulate_simple_ccw(&outer_2x)?
        } else {
            crate::building::triangulate_polygon_with_holes(&outer_2x, &holes_2x)?
        };
        let to_rpt = |p: Pt| -> RPt { (BigRat::from_i128(p[0] as i128), BigRat::from_i128(p[1] as i128)) };
        let base_tris: Vec<[RPt; 3]> = base_tris_i.iter().map(|t| [to_rpt(t[0]), to_rpt(t[1]), to_rpt(t[2])]).collect();
        let mut loops: Vec<Vec<RPt>> = vec![outer_2x.iter().copied().map(to_rpt).collect()];
        for h in &holes_2x {
            loops.push(h.iter().rev().copied().map(to_rpt).collect());
        }
        vec![CompData {
            base_tris,
            loops,
            area2_2x: BigRat::from_i128(area2_2x),
            nodes: room_nodes_2x,
        }]
    } else {
        // Explicit exact F_c = cl(int(R \ union(O_e))) via LevelOverlay
        // L0.9 (CE5): an edge strictly inside some clearance obstacle (both endpoints strictly inside a convex
        // obstacle) is never on the boundary of F_c, so it only subdivides faces; drop it. Every wall edge lies inside
        // its own obstacle, and most obstacle edges inside a neighbour's, so this removes most of the arrangement.
        let obs_bb: Vec<[i64; 4]> = obstacles_2x.iter().map(|o| bbox4(o)).collect();
        let strictly_in = |pt: Pt, k: usize| -> bool {
            let bb = obs_bb[k];
            if pt[0] <= bb[0] || pt[0] >= bb[2] || pt[1] <= bb[1] || pt[1] >= bb[3] {
                return false;
            }
            let o = &obstacles_2x[k];
            (0..o.len()).all(|i| cross128(o[i], o[(i + 1) % o.len()], pt) > 0)
        };
        let mut segs: Vec<(Pt, Pt)> = Vec::new();
        let rings: Vec<(&Vec<Pt>, Option<usize>)> = std::iter::once((&outer_2x, None))
            .chain(holes_2x.iter().map(|h| (h, None)))
            .chain(obstacles_2x.iter().enumerate().map(|(k, o)| (o, Some(k))))
            .collect();
        for (ring, src) in rings {
            for i in 0..ring.len() {
                let (pa, pb) = (ring[i], ring[(i + 1) % ring.len()]);
                let inside = (0..obstacles_2x.len()).any(|k| Some(k) != src && strictly_in(pa, k) && strictly_in(pb, k));
                if !inside {
                    segs.push((pa, pb));
                }
            }
        }
        let t_ov = std::time::Instant::now();
        let ov = LevelOverlay::build(&segs, |sx, sy| {
            let in_r = point_in_ring_rat(sx, sy, &outer_2x) == Some(true)
                && holes_2x.iter().all(|h| point_in_ring_rat(sx, sy, h) == Some(false));
            if !in_r {
                return Ok((None, None));
            }
            // bbox reject in f64 with a 1-unit margin (exact test only for nearby obstacles; L0.9, CE5)
            let (fx, fy) = (sx.to_f64(), sy.to_f64());
            let free = obstacles_2x.iter().zip(obs_bb.iter()).all(|(o, bb)| {
                fx < bb[0] as f64 - 1.0
                    || fx > bb[2] as f64 + 1.0
                    || fy < bb[1] as f64 - 1.0
                    || fy > bb[3] as f64 + 1.0
                    || point_in_ring_rat(sx, sy, o) == Some(false)
            });
            Ok((if free { Some(0) } else { None }, None))
        })?;
        if std::env::var_os("STRATA_PROFILE").is_some() {
            eprintln!("[profile] {} F_c overlay: {} segs, {} faces, {:?}", room.id, segs.len(), ov.faces.len(), t_ov.elapsed());
        }
        if ov.faces.is_empty() {
            empty_fc_rooms.push(room.id.clone());
            return Ok(());
        }
        // Edge-connected components of F_c trapezoids
        let nf = ov.faces.len();
        let mut edge_owners: Map<(usize, usize), Vec<usize>> = Map::new();
        for (fi, f) in ov.faces.iter().enumerate() {
            let m = f.verts.len();
            for k in 0..m {
                let (u, v) = (f.verts[k], f.verts[(k + 1) % m]);
                edge_owners.entry((u.min(v), u.max(v))).or_default().push(fi);
            }
        }
        let mut fadj: Vec<Vec<usize>> = vec![Vec::new(); nf];
        for owners in edge_owners.values() {
            if owners.len() >= 2 {
                for a in 0..owners.len() {
                    for b in (a + 1)..owners.len() {
                        fadj[owners[a]].push(owners[b]);
                        fadj[owners[b]].push(owners[a]);
                    }
                }
            }
        }
        let mut seen = vec![false; nf];
        let mut out_comps = Vec::new();
        for fi in 0..nf {
            if seen[fi] {
                continue;
            }
            seen[fi] = true;
            let mut q = vec![fi];
            let mut comp_fis = Vec::new();
            let mut head = 0usize;
            while head < q.len() {
                let u = q[head];
                head += 1;
                comp_fis.push(u);
                for &v in &fadj[u] {
                    if !seen[v] {
                        seen[v] = true;
                        q.push(v);
                    }
                }
            }
            comp_fis.sort_unstable();
            let comp_faces: Vec<Vec<usize>> = comp_fis.iter().map(|&idx| ov.faces[idx].verts.clone()).collect();
            let loops_idx = boundary_loops(&ov.verts, &comp_faces)?;
            let loops: Vec<Vec<RPt>> = loops_idx
                .iter()
                .map(|lp| lp.iter().map(|&vid| ov.verts[vid].clone()).collect())
                .collect();
            let mut comp_area2 = BigRat::zero();
            let mut comp_tris: Vec<[RPt; 3]> = Vec::new();
            let mut face_polys: Vec<Vec<RPt>> = Vec::with_capacity(comp_fis.len());
            for &idx in &comp_fis {
                comp_area2 = &comp_area2 + &ov.faces[idx].area2;
                let poly: Vec<RPt> = ov.faces[idx].verts.iter().map(|&vid| ov.verts[vid].clone()).collect();
                comp_tris.extend(triangulate_convex_rat(&poly));
                face_polys.push(poly);
            }
            let comp_nodes: Vec<(usize, Pt, u128, u128)> = room_nodes_2x
                .iter()
                .filter(|&&(_, pt, _, _)| {
                    let rx = BigRat::from_i128(pt[0] as i128);
                    let ry = BigRat::from_i128(pt[1] as i128);
                    face_polys.iter().any(|fp| point_in_convex_ccw_rat(&rx, &ry, fp))
                })
                .copied()
                .collect();
            out_comps.push(CompData {
                base_tris: comp_tris,
                loops,
                area2_2x: comp_area2,
                nodes: comp_nodes,
            });
        }
        out_comps
    };

    let n_comps = comps.len();
    for (ci, comp) in comps.into_iter().enumerate() {
        if comp.nodes.is_empty() {
            let loops_json: Vec<Vec<[[String; 2]; 2]>> = comp
                .loops
                .iter()
                .map(|lp| lp.iter().map(|p| [p.0.as_dec_pair(), p.1.as_dec_pair()]).collect())
                .collect();
            pinched_unreachable.push(json!({
                "room": room.id,
                "storey": room.storey,
                "component": ci,
                "fc_area2_2x_rat": comp.area2_2x.as_dec_pair(),
                "fc_boundary_loops_2x_rat": loops_json,
            }));
            continue;
        }

        // Compute LCM of all vertex denominators in this F_c component
        let mut lcm_den = BigInt::one();
        for p in comp
            .base_tris
            .iter()
            .flatten()
            .chain(comp.loops.iter().flatten())
        {
            lcm_den = BigInt::lcm(&lcm_den, &p.0.den);
            lcm_den = BigInt::lcm(&lcm_den, &p.1.den);
        }
        // Also consider outer/hole/obstacle bounding box
        let max_abs_2x: u128 = outer_2x
            .iter()
            .chain(holes_2x.iter().flatten())
            .chain(obstacles_2x.iter().flatten())
            .map(|p| p[0].abs().max(p[1].abs()) as u128)
            .max()
            .unwrap_or(1)
            .max(1);

        let mut chosen_sub_scale: Option<u64> = None;
        if let Some(d_u128) = lcm_den.to_u128() {
            for pow2 in [16384u128, 8192, 4096, 2048, 1024, 512, 256, 128, 64, 32, 16, 8, 4, 2, 1] {
                if let Some(s128) = d_u128.checked_mul(pow2) {
                    if let Ok(s64) = u64::try_from(s128) {
                        let coord_ok = max_abs_2x.checked_mul(s128).map_or(false, |v| v <= 100_000_000_000u128);
                        let area2_scaled = &comp.area2_2x * &BigRat::from_i128((s128 * s128) as i128);
                        let area_ok = area2_scaled.den == BigInt::one()
                            && area2_scaled.num.to_u128().map_or(false, |v| v <= u64::MAX as u128);
                        if coord_ok && area_ok {
                            chosen_sub_scale = Some(s64);
                            break;
                        }
                    }
                }
            }
        }

        let t_cov = std::time::Instant::now();
        let claim = if let Some(sub_scale) = chosen_sub_scale {
            build_fc_cover_sub(
                room,
                clearance_mm,
                ci,
                n_comps,
                sub_scale,
                &outer_2x,
                &holes_2x,
                &obstacles_2x,
                &comp.base_tris,
                &comp.loops,
                &comp.area2_2x,
                &comp.nodes,
            )?
        } else {
            build_fc_cover_rat(
                room,
                clearance_mm,
                ci,
                n_comps,
                &outer_2x,
                &holes_2x,
                &obstacles_2x,
                &comp.base_tris,
                &comp.loops,
                &comp.area2_2x,
                &comp.nodes,
            )?
        };
        if std::env::var_os("STRATA_PROFILE").is_some() {
            eprintln!("[profile] {} cover: {} leaves, {:?}", room.id, claim["leaf_count"], t_cov.elapsed());
        }
        out_claims.push(claim);
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn build_fc_cover_sub(
    room: &EgressRoomInput,
    clearance_mm: i64,
    comp_idx: usize,
    comp_count: usize,
    sub_scale: u64,
    outer_2x: &[Pt],
    holes_2x: &[Vec<Pt>],
    obstacles_2x: &[Vec<Pt>],
    base_tris_rat: &[[RPt; 3]],
    loops_rat: &[Vec<RPt>],
    fc_area2_2x: &BigRat,
    comp_nodes_2x: &[(usize, Pt, u128, u128)],
) -> Res<V> {
    const TOL_UNITS: u128 = 1500;
    const MAX_LEAVES: usize = 8192;

    let s64 = sub_scale as i64;
    let s128 = sub_scale as u128;
    let s_rat = BigRat::from_i128(s128 as i128);
    let to_sub = |p: &RPt| -> Res<Pt> {
        let xr = &p.0 * &s_rat;
        let yr = &p.1 * &s_rat;
        if xr.den != BigInt::one() || yr.den != BigInt::one() {
            return Err("FC_NON_INTEGER_SUB_COORD".into());
        }
        let xi = xr.num.to_i128().and_then(|v| i64::try_from(v).ok()).ok_or("FC_COORD_OVERFLOW")?;
        let yi = yr.num.to_i128().and_then(|v| i64::try_from(v).ok()).ok_or("FC_COORD_OVERFLOW")?;
        Ok([xi, yi])
    };
    let scale_pt = |p: Pt| -> Pt { [p[0] * s64, p[1] * s64] };

    let outer_sub: Vec<Pt> = outer_2x.iter().copied().map(scale_pt).collect();
    let holes_sub: Vec<Vec<Pt>> = holes_2x.iter().map(|h| h.iter().copied().map(scale_pt).collect()).collect();
    let obs_sub: Vec<Vec<Pt>> = obstacles_2x.iter().map(|o| o.iter().copied().map(scale_pt).collect()).collect();
    let room_nodes: Vec<(usize, Pt, u128, u128)> = comp_nodes_2x
        .iter()
        .map(|&(uid, pt, p_u, h_u)| (uid, scale_pt(pt), p_u, h_u))
        .collect();

    let fc_loops_sub: Vec<Vec<Pt>> = loops_rat
        .iter()
        .map(|lp| lp.iter().map(to_sub).collect::<Res<Vec<_>>>())
        .collect::<Res<Vec<_>>>()?;

    let area2_scaled = fc_area2_2x * &BigRat::from_i128((s128 * s128) as i128);
    let fc_area2_sub = as_u64(area2_scaled.num.to_u128().ok_or("FC_AREA_OVERFLOW")?)?;

    #[derive(Clone, Copy)]
    struct VertInfo {
        lo: u128,
        hi: u128,
        witness_node: usize,
        witness_wh: u128,
    }
    let mut vcache: Map<Pt, VertInfo> = Map::new();
    let mut eval_pt = |pt: Pt| -> Res<VertInfo> {
        if let Some(&v) = vcache.get(&pt) {
            return Ok(v);
        }
        let mut cands: Vec<(u128, u128, u128, usize, Pt)> = Vec::with_capacity(room_nodes.len());
        for &(uid, u_sub, u_pot, u_hi) in &room_nodes {
            let (sl, sh) = seg_bracket_sub(pt, u_sub, s128);
            cands.push((u_pot + sl, u_hi + sh, sh, uid, u_sub));
        }
        cands.sort_unstable_by_key(|c| (c.0, c.1, c.3));
        let mut best_lo = u128::MAX;
        let mut best_hi = u128::MAX;
        let mut best_node = 0usize;
        let mut best_wh = 0u128;
        for (clo, chi, sh, uid, u_sub) in cands {
            // sorted by clo and chi >= clo: nothing later can improve either bound (L0.9, CE5)
            if best_hi != u128::MAX && clo >= best_hi {
                break;
            }
            if clo >= best_lo && chi >= best_hi {
                continue;
            }
            if fc_visible_sub(&outer_sub, &holes_sub, &obs_sub, pt, u_sub) {
                if clo < best_lo {
                    best_lo = clo;
                }
                if chi < best_hi {
                    best_hi = chi;
                    best_node = uid;
                    best_wh = sh;
                }
            }
        }
        if best_lo == u128::MAX || best_hi == u128::MAX {
            return Err(format!("CONTINUOUS_VERTEX_UNREACHABLE {} {:?}", room.id, pt));
        }
        let info = VertInfo { lo: best_lo, hi: best_hi, witness_node: best_node, witness_wh: best_wh };
        vcache.insert(pt, info);
        Ok(info)
    };

    // L0.9 (CE5) cone bound: if a graph node w sees every vertex of T in F_c and no boundary / obstacle vertex lies
    // strictly inside a fan triangle (w, t_i, t_j), then conv(w, T) lies in F_c, every x in T reaches w straight, and
    // |x - w| is convex, so sup over T of hi(w) + |x - w| is attained at a vertex. Re-checked by the verifier.
    let ring_pts: Vec<Pt> = outer_sub.iter().chain(holes_sub.iter().flatten()).chain(obs_sub.iter().flatten()).copied().collect();
    let node_at: Map<usize, (Pt, u128)> = room_nodes.iter().map(|&(uid, p, _, h)| (uid, (p, h))).collect();
    let fan_clear = |w: Pt, t: &[Pt; 3]| -> bool {
        let (mut x0, mut x1, mut y0, mut y1) = (w[0], w[0], w[1], w[1]);
        for p in t {
            x0 = x0.min(p[0]);
            x1 = x1.max(p[0]);
            y0 = y0.min(p[1]);
            y1 = y1.max(p[1]);
        }
        for &v in &ring_pts {
            if v[0] <= x0 || v[0] >= x1 || v[1] <= y0 || v[1] >= y1 {
                continue;
            }
            for i in 0..3 {
                let (a, b) = (t[i], t[(i + 1) % 3]);
                let (d1, d2, d3) = (cross128(w, a, v), cross128(a, b, v), cross128(b, w, v));
                if (d1 > 0 && d2 > 0 && d3 > 0) || (d1 < 0 && d2 < 0 && d3 < 0) {
                    return false;
                }
            }
        }
        true
    };
    let mut tri_bounds = |t: [Pt; 3]| -> Res<(u128, u128, Option<usize>)> {
        let vs = [eval_pt(t[0])?, eval_pt(t[1])?, eval_pt(t[2])?];
        let mut u_min = u128::MAX;
        let mut l_max = 0u128;
        for i in 0..3 {
            l_max = l_max.max(vs[i].lo);
            let mut max_seg = 0u128;
            for j in 0..3 {
                if i != j {
                    max_seg = max_seg.max(seg_bracket_sub(t[i], t[j], s128).1);
                }
            }
            u_min = u_min.min(vs[i].hi + max_seg);
        }
        let mut cone = None;
        let mut ws: Vec<usize> = vs.iter().map(|v| v.witness_node).collect();
        ws.sort_unstable();
        ws.dedup();
        for w in ws {
            let (wp, wh) = node_at[&w];
            let uc = wh + t.iter().map(|&q| seg_bracket_sub(q, wp, s128).1).max().unwrap();
            if uc < u_min
                && t.iter().all(|&q| q == wp || fc_visible_sub(&outer_sub, &holes_sub, &obs_sub, q, wp))
                && fan_clear(wp, &t)
            {
                u_min = uc;
                cone = Some(w);
            }
        }
        Ok((u_min, l_max, cone))
    };

    let mut pq: BinaryHeap<TriState> = BinaryHeap::new();
    let mut frozen: Vec<(u128, [Pt; 3], Option<usize>)> = Vec::new();
    let mut max_lo = 0u128;
    let mut uid_seq = 0usize;

    for tr in base_tris_rat {
        let t = [to_sub(&tr[0])?, to_sub(&tr[1])?, to_sub(&tr[2])?];
        let (u, l, cone) = tri_bounds(t)?;
        max_lo = max_lo.max(l);
        pq.push(TriState { u, uid: uid_seq, tri: t, cone });
        uid_seq += 1;
    }

    while let Some(top) = pq.peek() {
        // MAX_LEAVES is a refinement budget on top of the base triangulation (L0.9, CE5: a 64-column F_c starts above 2048)
        if pq.len() + frozen.len() >= base_tris_rat.len() + MAX_LEAVES {
            break;
        }
        let frozen_max = frozen.iter().map(|x| x.0).max().unwrap_or(0);
        let cur_max_u = top.u.max(frozen_max);
        if cur_max_u.saturating_sub(max_lo) <= TOL_UNITS {
            break;
        }
        let ts = pq.pop().unwrap();
        let t = ts.tri;
        let mut best_edge = (0usize, 1usize, 2usize, 0i128);
        for i in 0..3 {
            let j = (i + 1) % 3;
            let k = 3 - i - j;
            let dx = t[i][0] as i128 - t[j][0] as i128;
            let dy = t[i][1] as i128 - t[j][1] as i128;
            let l2 = dx * dx + dy * dy;
            if i == 0 || l2 > best_edge.3 {
                best_edge = (i, j, k, l2);
            }
        }
        let (i, j, k, _) = best_edge;
        let sx = t[i][0] as i128 + t[j][0] as i128;
        let sy = t[i][1] as i128 + t[j][1] as i128;
        if sx % 2 != 0 || sy % 2 != 0 {
            frozen.push((ts.u, t, ts.cone));
            continue;
        }
        let m: Pt = [(sx / 2) as i64, (sy / 2) as i64];
        for c in [[t[i], m, t[k]], [m, t[j], t[k]]] {
            let (cu, cl, cone) = tri_bounds(c)?;
            max_lo = max_lo.max(cl);
            pq.push(TriState { u: cu, uid: uid_seq, tri: c, cone });
            uid_seq += 1;
        }
    }

    let hi_cont = pq
        .iter()
        .map(|x| x.u)
        .chain(frozen.iter().map(|x| x.0))
        .max()
        .unwrap_or(0);
    let converged = hi_cont.saturating_sub(max_lo) <= TOL_UNITS;

    let mut all_leaves_c: Vec<([Pt; 3], Option<usize>)> =
        pq.into_iter().map(|x| (x.tri, x.cone)).chain(frozen.into_iter().map(|x| (x.1, x.2))).collect();
    all_leaves_c.sort();
    let leaf_cones: Vec<Option<usize>> = all_leaves_c.iter().map(|x| x.1).collect();
    let all_leaves: Vec<[Pt; 3]> = all_leaves_c.into_iter().map(|x| x.0).collect();

    let mut pt_index: Map<Pt, usize> = Map::new();
    for t in &all_leaves {
        for &p in t {
            pt_index.insert(p, 0);
        }
    }
    let mut vertices_json: Vec<V> = Vec::with_capacity(pt_index.len());
    let mut worst_pt_sub: Pt = [0, 0];
    let mut worst_lo = 0u128;
    let mut has_worst = false;
    for (idx, (pt, slot)) in pt_index.iter_mut().enumerate() {
        *slot = idx;
        let info = vcache[pt];
        if !has_worst || info.lo > worst_lo {
            worst_lo = info.lo;
            worst_pt_sub = *pt;
            has_worst = true;
        }
        vertices_json.push(json!({
            "pt_sub": [pt[0], pt[1]],
            "lo": as_u64(info.lo)?,
            "hi": as_u64(info.hi)?,
            "witness_node": info.witness_node,
            "witness_wh": as_u64(info.witness_wh)?,
        }));
    }

    let mut sum_area2 = 0i128;
    let mut leaves_json: Vec<[usize; 3]> = Vec::with_capacity(all_leaves.len());
    for t in &all_leaves {
        let a2 = cross128(t[0], t[1], t[2]);
        if a2 <= 0 {
            return Err("CONTINUOUS_NON_CCW_LEAF".into());
        }
        sum_area2 += a2;
        leaves_json.push([pt_index[&t[0]], pt_index[&t[1]], pt_index[&t[2]]]);
    }
    if sum_area2 != (fc_area2_sub as i128) {
        return Err(format!("CONTINUOUS_AREA_MISMATCH got={sum_area2} expected={fc_area2_sub}"));
    }

    Ok(json!({
        "room": room.id,
        "storey": room.storey,
        "clearance_mm": clearance_mm,
        "component": comp_idx,
        "component_count": comp_count,
        "coord_mode": "sub_scale",
        "scale": CERT_SCALE as u64,
        "sub_scale": sub_scale,
        "outer_2x_mm": outer_2x,
        "holes_2x_mm": holes_2x,
        "fc_boundary_loops": fc_loops_sub,
        "fc_area2": fc_area2_sub,
        "fc_area2_2x_rat": fc_area2_2x.as_dec_pair(),
        "room_area2_sub": fc_area2_sub,
        "lo": as_u64(max_lo)?,
        "hi": as_u64(hi_cont)?,
        "lo_m": max_lo as f64 / CERT_SCALE as f64,
        "hi_m": hi_cont as f64 / CERT_SCALE as f64,
        "converged": converged,
        "leaf_count": leaves_json.len(),
        "worst_pt_sub": worst_pt_sub,
        "leaves": leaves_json,
        "leaf_cones": leaf_cones,
        "vertices": vertices_json,
    }))
}

/// Exact BigRat fallback when LCM of `F_c` vertex denominators exceeds safe i64 sub-grid bounds.
#[allow(clippy::too_many_arguments)]
fn build_fc_cover_rat(
    room: &EgressRoomInput,
    clearance_mm: i64,
    comp_idx: usize,
    comp_count: usize,
    outer_2x: &[Pt],
    holes_2x: &[Vec<Pt>],
    obstacles_2x: &[Vec<Pt>],
    base_tris_rat: &[[RPt; 3]],
    loops_rat: &[Vec<RPt>],
    fc_area2_2x: &BigRat,
    comp_nodes_2x: &[(usize, Pt, u128, u128)],
) -> Res<V> {
    const TOL_UNITS: u128 = 1500;
    const MAX_LEAVES: usize = 8192;

    let to_rpt_ring = |ring: &[Pt]| -> Vec<RPt> {
        ring.iter()
            .map(|&p| (BigRat::from_i128(p[0] as i128), BigRat::from_i128(p[1] as i128)))
            .collect()
    };
    let obs_rat: Vec<Vec<RPt>> = obstacles_2x.iter().map(|o| to_rpt_ring(o)).collect();
    let room_nodes: Vec<(usize, RPt, u128, u128)> = comp_nodes_2x
        .iter()
        .map(|&(uid, pt, p_u, h_u)| (uid, (BigRat::from_i128(pt[0] as i128), BigRat::from_i128(pt[1] as i128)), p_u, h_u))
        .collect();

    let seg_hits_open_convex_rat = |p: &RPt, q: &RPt, poly: &[RPt]| -> bool {
        let dx = &q.0 - &p.0;
        let dy = &q.1 - &p.1;
        let mut lo = BigRat::zero();
        let mut hi = BigRat::from_i128(1);
        let n = poly.len();
        for i in 0..n {
            let a = &poly[i];
            let b = &poly[(i + 1) % n];
            let ex = &b.0 - &a.0;
            let ey = &b.1 - &a.1;
            let c0 = &(&ex * &(&p.1 - &a.1)) - &(&ey * &(&p.0 - &a.0));
            let c1 = &(&ex * &dy) - &(&ey * &dx);
            match c1.signum() {
                0 => {
                    if !c0.is_pos() {
                        return false;
                    }
                }
                1 => {
                    let t = &(-&c0) / &c1;
                    if t > lo {
                        lo = t;
                    }
                }
                _ => {
                    let t = &c0 / &(-&c1);
                    if t < hi {
                        hi = t;
                    }
                }
            }
            if lo >= hi {
                return false;
            }
        }
        true
    };

    let fc_visible_rat = |p: &RPt, q: &RPt| -> bool {
        for o in &obs_rat {
            if seg_hits_open_convex_rat(p, q, o) {
                return false;
            }
        }
        if p == q {
            return point_in_ring_rat(&p.0, &p.1, outer_2x) != Some(false)
                && holes_2x.iter().all(|h| point_in_ring_rat(&p.0, &p.1, h) != Some(true));
        }
        // Check proper crossing against outer_2x / holes_2x and sub-segment midpoints
        let dx = &q.0 - &p.0;
        let dy = &q.1 - &p.1;
        let mut ts: Set<BigRat> = Set::new();
        ts.insert(BigRat::zero());
        ts.insert(BigRat::from_i128(1));
        for ring in std::iter::once(outer_2x).chain(holes_2x.iter().map(|h| h.as_slice())) {
            let rn = ring.len();
            for i in 0..rn {
                let a = (BigRat::from_i128(ring[i][0] as i128), BigRat::from_i128(ring[i][1] as i128));
                let b = (BigRat::from_i128(ring[(i + 1) % rn][0] as i128), BigRat::from_i128(ring[(i + 1) % rn][1] as i128));
                let c1 = cross_rat(p, q, &a).signum();
                let c2 = cross_rat(p, q, &b).signum();
                let c3 = cross_rat(&a, &b, p).signum();
                let c4 = cross_rat(&a, &b, q).signum();
                if c1 * c2 < 0 && c3 * c4 < 0 {
                    return false;
                }
                if cross_rat(p, q, &a).is_zero() {
                    let t = if !dx.is_zero() { &(&a.0 - &p.0) / &dx } else { &(&a.1 - &p.1) / &dy };
                    if t >= BigRat::zero() && t <= BigRat::from_i128(1) {
                        ts.insert(t);
                    }
                }
            }
        }
        let two = BigRat::from_i128(2);
        let tvec: Vec<BigRat> = ts.into_iter().collect();
        for w in tvec.windows(2) {
            let tm = &(&w[0] + &w[1]) / &two;
            let mx = &p.0 + &(&tm * &dx);
            let my = &p.1 + &(&tm * &dy);
            if point_in_ring_rat(&mx, &my, outer_2x) == Some(false)
                || holes_2x.iter().any(|h| point_in_ring_rat(&mx, &my, h) == Some(true))
            {
                return false;
            }
        }
        true
    };

    #[derive(Clone, Copy)]
    struct VertInfo {
        lo: u128,
        hi: u128,
        witness_node: usize,
        witness_wh: u128,
    }
    let mut vcache: Map<RPt, VertInfo> = Map::new();
    let mut eval_pt = |pt: &RPt| -> Res<VertInfo> {
        if let Some(&v) = vcache.get(pt) {
            return Ok(v);
        }
        let mut cands: Vec<(u128, u128, u128, usize, usize)> = Vec::with_capacity(room_nodes.len());
        for (idx, &(uid, ref u_pt, u_pot, u_hi)) in room_nodes.iter().enumerate() {
            let (sl, sh) = seg_bracket_rat(pt, u_pt)?;
            cands.push((u_pot + sl, u_hi + sh, sh, uid, idx));
        }
        cands.sort_unstable_by_key(|c| (c.0, c.1, c.3));
        let mut best_lo = u128::MAX;
        let mut best_hi = u128::MAX;
        let mut best_node = 0usize;
        let mut best_wh = 0u128;
        for (clo, chi, sh, uid, idx) in cands {
            if clo >= best_lo && chi >= best_hi {
                continue;
            }
            if fc_visible_rat(pt, &room_nodes[idx].1) {
                if clo < best_lo {
                    best_lo = clo;
                }
                if chi < best_hi {
                    best_hi = chi;
                    best_node = uid;
                    best_wh = sh;
                }
            }
        }
        if best_lo == u128::MAX || best_hi == u128::MAX {
            return Err(format!("CONTINUOUS_VERTEX_UNREACHABLE_RAT {}", room.id));
        }
        let info = VertInfo { lo: best_lo, hi: best_hi, witness_node: best_node, witness_wh: best_wh };
        vcache.insert(pt.clone(), info);
        Ok(info)
    };

    let mut tri_bounds = |t: &[RPt; 3]| -> Res<(u128, u128)> {
        let vs = [eval_pt(&t[0])?, eval_pt(&t[1])?, eval_pt(&t[2])?];
        let mut u_min = u128::MAX;
        let mut l_max = 0u128;
        for i in 0..3 {
            l_max = l_max.max(vs[i].lo);
            let mut max_seg = 0u128;
            for j in 0..3 {
                if i != j {
                    max_seg = max_seg.max(seg_bracket_rat(&t[i], &t[j])?.1);
                }
            }
            u_min = u_min.min(vs[i].hi + max_seg);
        }
        Ok((u_min, l_max))
    };

    let mut pq: BinaryHeap<RatTriState> = BinaryHeap::new();
    let mut max_lo = 0u128;
    let mut uid_seq = 0usize;
    for t in base_tris_rat {
        let (u, l) = tri_bounds(t)?;
        max_lo = max_lo.max(l);
        pq.push(RatTriState { u, uid: uid_seq, tri: t.clone() });
        uid_seq += 1;
    }

    let two = BigRat::from_i128(2);
    while let Some(top) = pq.peek() {
        if pq.len() >= MAX_LEAVES || top.u.saturating_sub(max_lo) <= TOL_UNITS {
            break;
        }
        let ts = pq.pop().unwrap();
        let t = ts.tri;
        let mut best = (0usize, 1usize, 2usize, BigRat::zero());
        for i in 0..3 {
            let j = (i + 1) % 3;
            let k = 3 - i - j;
            let dx = &t[i].0 - &t[j].0;
            let dy = &t[i].1 - &t[j].1;
            let l2 = &(&dx * &dx) + &(&dy * &dy);
            if i == 0 || l2 > best.3 {
                best = (i, j, k, l2);
            }
        }
        let (i, j, k, _) = best;
        let m = (&(&t[i].0 + &t[j].0) / &two, &(&t[i].1 + &t[j].1) / &two);
        for c in [[t[i].clone(), m.clone(), t[k].clone()], [m, t[j].clone(), t[k].clone()]] {
            let (cu, cl) = tri_bounds(&c)?;
            max_lo = max_lo.max(cl);
            pq.push(RatTriState { u: cu, uid: uid_seq, tri: c });
            uid_seq += 1;
        }
    }

    let hi_cont = pq.iter().map(|x| x.u).max().unwrap_or(0);
    let converged = hi_cont.saturating_sub(max_lo) <= TOL_UNITS;
    let all_leaves: Vec<[RPt; 3]> = pq.into_iter().map(|x| x.tri).collect();
    let mut pt_index: Map<RPt, usize> = Map::new();
    for t in &all_leaves {
        for p in t {
            pt_index.insert(p.clone(), 0);
        }
    }
    let mut vertices_json: Vec<V> = Vec::with_capacity(pt_index.len());
    let mut worst_pt_rat: V = V::Null;
    let mut worst_lo = 0u128;
    let mut has_worst = false;
    for (idx, (pt, slot)) in pt_index.iter_mut().enumerate() {
        *slot = idx;
        let info = vcache[pt];
        let pt_j = json!([pt.0.as_dec_pair(), pt.1.as_dec_pair()]);
        if !has_worst || info.lo > worst_lo {
            worst_lo = info.lo;
            worst_pt_rat = pt_j.clone();
            has_worst = true;
        }
        vertices_json.push(json!({
            "pt_rat": pt_j,
            "lo": as_u64(info.lo)?,
            "hi": as_u64(info.hi)?,
            "witness_node": info.witness_node,
            "witness_wh": as_u64(info.witness_wh)?,
        }));
    }
    let mut sum_area2 = BigRat::zero();
    let mut leaves_json: Vec<[usize; 3]> = Vec::with_capacity(all_leaves.len());
    for t in &all_leaves {
        let a2 = cross_rat(&t[0], &t[1], &t[2]);
        if !a2.is_pos() {
            return Err("CONTINUOUS_NON_CCW_LEAF".into());
        }
        sum_area2 = &sum_area2 + &a2;
        leaves_json.push([pt_index[&t[0]], pt_index[&t[1]], pt_index[&t[2]]]);
    }
    if sum_area2 != *fc_area2_2x {
        return Err("CONTINUOUS_AREA_MISMATCH_RAT".into());
    }
    let loops_json: Vec<Vec<[[String; 2]; 2]>> = loops_rat
        .iter()
        .map(|lp| lp.iter().map(|p| [p.0.as_dec_pair(), p.1.as_dec_pair()]).collect())
        .collect();

    Ok(json!({
        "room": room.id,
        "storey": room.storey,
        "clearance_mm": clearance_mm,
        "component": comp_idx,
        "component_count": comp_count,
        "coord_mode": "rational",
        "scale": CERT_SCALE as u64,
        "sub_scale": 1,
        "outer_2x_mm": outer_2x,
        "holes_2x_mm": holes_2x,
        "fc_boundary_loops": loops_json,
        "fc_area2_2x_rat": fc_area2_2x.as_dec_pair(),
        "lo": as_u64(max_lo)?,
        "hi": as_u64(hi_cont)?,
        "lo_m": max_lo as f64 / CERT_SCALE as f64,
        "hi_m": hi_cont as f64 / CERT_SCALE as f64,
        "converged": converged,
        "leaf_count": leaves_json.len(),
        "worst_pt_rat": worst_pt_rat,
        "leaves": leaves_json,
        "vertices": vertices_json,
    }))
}

// ---------------------------------------------------------------------------------------------
// L0.9 sound lower bound (external audit CE1)
// ---------------------------------------------------------------------------------------------
// The graph metric above crosses doors at their midpoint and open-plan boundaries at lattice
// anchors, so it -- and every bound derived from it, including the continuous `lo` -- describes the
// anchored model and is an UPPER bound on true travel. A sound LOWER bound comes from a relaxation
// that can only shorten paths: each portal is cut into k equal pieces of at most `pitch_mm`; any
// path out of a room crosses one of its pieces (or takes a stair), and the leg inside a room is at
// least the straight-line distance between the pieces it joins. Dijkstra over pieces + stair
// entries from the exit pieces gives lb(Q) <= inf over Q of true travel, and for a point x in room R
// lb(x) = min over elements E of R of |x - E| + lb(E) <= true travel from x, for every clearance
// (paths in F_c are paths in R). Tight for convex rooms up to the pitch; conservative (straight
// lines through walls) for non-convex rooms and clearance > 0. The verifier re-checks every
// inequality exactly.

pub const LB_PITCH_MM: i64 = 50;

pub struct RelaxedLb {
    pub pitch_mm: i64,
    /// (portal index, i, k): piece i of k equal pieces of the portal segment
    pub pieces: Vec<(usize, usize, usize)>,
    /// stair entries: (stair index, side 0 = room_a / 1 = room_b, room, point in mm)
    pub entries: Vec<(usize, usize, usize, [f64; 2])>,
    /// lower bound per element (pieces first, then entries), CERT units; u128::MAX = no route
    pub lb: Vec<u128>,
    elem_seg: Vec<([f64; 2], [f64; 2])>,
    room_elems: Vec<Vec<usize>>,
}

/// floor(d * 2000) - 2 CERT units: f64 error on |coords| <= 1e8 mm is far below 1e-3 mm
fn lb_units(d_mm: f64) -> u128 {
    let u = (d_mm * 2000.0).floor() - 2.0;
    if u > 0.0 {
        u as u128
    } else {
        0
    }
}

fn pt_seg_mm(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let l2 = dx * dx + dy * dy;
    let t = if l2 == 0.0 { 0.0 } else { (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / l2).clamp(0.0, 1.0) };
    ((p[0] - a[0] - t * dx).powi(2) + (p[1] - a[1] - t * dy).powi(2)).sqrt()
}

fn seg_seg_mm(a: ([f64; 2], [f64; 2]), b: ([f64; 2], [f64; 2])) -> f64 {
    let o = |p: [f64; 2], q: [f64; 2], r: [f64; 2]| (q[0] - p[0]) * (r[1] - p[1]) - (q[1] - p[1]) * (r[0] - p[0]);
    let (d1, d2) = (o(a.0, a.1, b.0), o(a.0, a.1, b.1));
    let (d3, d4) = (o(b.0, b.1, a.0), o(b.0, b.1, a.1));
    if d1 * d2 < 0.0 && d3 * d4 < 0.0 {
        return 0.0;
    }
    pt_seg_mm(a.0, b.0, b.1).min(pt_seg_mm(a.1, b.0, b.1)).min(pt_seg_mm(b.0, a.0, a.1)).min(pt_seg_mm(b.1, a.0, a.1))
}

/// Piece endpoints in mm: a + (b - a) * i / k
pub fn lb_piece_mm(po: &PortalInput, i: usize, k: usize) -> ([f64; 2], [f64; 2]) {
    let at = |j: usize| -> [f64; 2] {
        let t = j as f64 / k as f64;
        [po.a[0] as f64 + (po.b[0] - po.a[0]) as f64 * t, po.a[1] as f64 + (po.b[1] - po.a[1]) as f64 * t]
    };
    (at(i), at(i + 1))
}

pub fn relaxed_lower_bounds(rooms: &[EgressRoomInput], portals: &[PortalInput], stairs: &[StairInput], pitch_mm: i64) -> Res<RelaxedLb> {
    let pitch = pitch_mm.max(1) as f64;
    let mut pieces = Vec::new();
    let mut elem_seg = Vec::new();
    let mut room_elems: Vec<Vec<usize>> = vec![Vec::new(); rooms.len()];
    let mut is_exit = Vec::new();
    // unordered room pair per piece; stair entries get None. Pieces with the SAME pair share no edge:
    // touching pieces would otherwise chain at distance 0 and let travel slide along a portal for free,
    // and every element adjacent to one such piece is adjacent to the other (triangle inequality).
    let mut pair: Vec<Option<(usize, usize)>> = Vec::new();
    for (pi, po) in portals.iter().enumerate() {
        let len = (((po.b[0] - po.a[0]) as f64).powi(2) + ((po.b[1] - po.a[1]) as f64).powi(2)).sqrt();
        let k = ((len / pitch).ceil() as usize).max(1);
        for i in 0..k {
            let e = elem_seg.len();
            pieces.push((pi, i, k));
            elem_seg.push(lb_piece_mm(po, i, k));
            is_exit.push(po.room_b.is_none());
            let rb = po.room_b.map_or(usize::MAX, |r| r);
            pair.push(Some((po.room_a.min(rb), po.room_a.max(rb))));
            room_elems[po.room_a].push(e);
            if let Some(rb) = po.room_b {
                room_elems[rb].push(e);
            }
        }
    }
    let mut entries = Vec::new();
    let mut stair_link: Vec<(usize, usize, u128)> = Vec::new();
    for (si, st) in stairs.iter().enumerate() {
        let (wl, _) = f64_bracket(st.length_m)?;
        let mut ids = [0usize; 2];
        for (side, (room, p)) in [(st.room_a, st.entry_a), (st.room_b, st.entry_b)].into_iter().enumerate() {
            let e = elem_seg.len();
            let pm = [p[0] as f64, p[1] as f64];
            entries.push((si, side, room, pm));
            elem_seg.push((pm, pm));
            is_exit.push(false);
            pair.push(None);
            room_elems[room].push(e);
            ids[side] = e;
        }
        stair_link.push((ids[0], ids[1], wl));
    }
    let n = elem_seg.len();
    let mut elem_rooms: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (r, es) in room_elems.iter().enumerate() {
        for &e in es {
            elem_rooms[e].push(r);
        }
    }
    let mut stair_adj: Vec<Vec<(usize, u128)>> = vec![Vec::new(); n];
    for &(a, b, w) in &stair_link {
        stair_adj[a].push((b, w));
        stair_adj[b].push((a, w));
    }
    let mut lb = vec![u128::MAX; n];
    let mut heap = BinaryHeap::new();
    for e in 0..n {
        if is_exit[e] {
            lb[e] = 0;
            heap.push(CertState { cost: 0, node: e });
        }
    }
    while let Some(CertState { cost, node }) = heap.pop() {
        if cost > lb[node] {
            continue;
        }
        let mut nbrs: Vec<(usize, u128)> = Vec::new();
        for &r in &elem_rooms[node] {
            for &f in &room_elems[r] {
                if f != node && (pair[f].is_none() || pair[f] != pair[node]) {
                    nbrs.push((f, lb_units(seg_seg_mm(elem_seg[node], elem_seg[f]))));
                }
            }
        }
        nbrs.extend(stair_adj[node].iter().copied());
        for (f, w) in nbrs {
            let nd = cost + w;
            if nd < lb[f] {
                lb[f] = nd;
                heap.push(CertState { cost: nd, node: f });
            }
        }
    }
    Ok(RelaxedLb { pitch_mm, pieces, entries, lb, elem_seg, room_elems })
}

impl RelaxedLb {
    /// Sound lower bound (CERT units) on true travel from the point `x_2x` (2x mm) in `room`.
    pub fn at(&self, room: usize, x_2x: Pt) -> Option<u128> {
        let x = [x_2x[0] as f64 / 2.0, x_2x[1] as f64 / 2.0];
        self.room_elems[room]
            .iter()
            .filter(|&&e| self.lb[e] < u128::MAX)
            .map(|&e| lb_units(pt_seg_mm(x, self.elem_seg[e].0, self.elem_seg[e].1)) + self.lb[e])
            .min()
    }

    /// Certificate section: the relaxation's elements with their potentials, plus per-room claims.
    pub fn to_json(&self, rooms: &[EgressRoomInput], portals: &[PortalInput], stairs: &[StairInput], claims: Vec<V>) -> Res<V> {
        let u = |v: u128| -> Res<V> { Ok(if v == u128::MAX { V::Null } else { json!(as_u64(v)?) }) };
        let np = self.pieces.len();
        let portals_json: Vec<V> = portals
            .iter()
            .map(|p| {
                json!({
                    "id": p.id, "a_2x_mm": [2 * p.a[0], 2 * p.a[1]], "b_2x_mm": [2 * p.b[0], 2 * p.b[1]],
                    "room_a": rooms[p.room_a].id, "room_b": p.room_b.map(|r| rooms[r].id.clone()),
                })
            })
            .collect();
        let mut pieces_json = Vec::with_capacity(np);
        for (e, &(pi, i, k)) in self.pieces.iter().enumerate() {
            pieces_json.push(json!({"portal": pi, "i": i, "k": k, "lb": u(self.lb[e])?}));
        }
        let mut entries_json = Vec::with_capacity(self.entries.len());
        for (j, &(si, side, room, p)) in self.entries.iter().enumerate() {
            entries_json.push(json!({
                "stair": stairs[si].id, "length_m": stairs[si].length_m, "side": side, "room": rooms[room].id,
                "pt_mm": [p[0] as i64, p[1] as i64], "lb": u(self.lb[np + j])?,
            }));
        }
        Ok(json!({
            "method": "straight-line relaxation over portal pieces: a sound lower bound on true travel for any clearance",
            "pitch_mm": self.pitch_mm,
            "portals": portals_json,
            "pieces": pieces_json,
            "stair_entries": entries_json,
            "claims": claims,
        }))
    }
}
