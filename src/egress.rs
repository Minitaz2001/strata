//! Hardened exact-predicate 2D visibility graph & certified f64 egress distance (Strata L0.3).
//!
//! Incorporates all Opus 5.5 audit fixes for K4 & §d:
//! - Validates polygon-with-holes via `slab::validate_room_region` (rejects edge-sharing holes,
//!   holes outside outer, and nested holes -> eliminates the K4.1 seam walk-through bug!).
//! - Enforces r-set regularization cl(int(F)): a segment running ON a boundary must have at least
//!   one infinitesimal normal side inside int(F) (eliminates the K4.2 dangling 1-D piece bug!).
//! - Enforces a combinatorial pinch-vertex guard: if segment PQ passes through a vertex shared by
//!   >=2 loops (or touching hole-hole / hole-outer corner), verifies that incoming and outgoing
//!   rays belong to the SAME connected angular sector of int(F) at that vertex (eliminates K4.3!).
//! - Honest metric reporting: visibility edges are exact-predicate verified; path lengths are
//!   f64 sums of square roots with an explicit rounding bound `eps_bound_m` and `clearance_mm: 0`.

use crate::num::{cross128, on_seg128, proper_cross128, BigInt, BigRat, Pt};
use crate::slab::{validate_room_region, PtLoc, RoomRegion};
use std::cmp::Ordering;
use std::collections::{BTreeSet as Set, BinaryHeap};

type Res<T> = Result<T, String>;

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
