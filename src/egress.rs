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

use crate::num::{cross128, floor_div128, isqrt128, len_from_sq, on_seg128, proper_cross128, BigInt, BigRat, Pt};
use crate::slab::{point_in_ring_int, validate_room_region, PtLoc, RoomRegion};
use serde_json::{json, Value as V};
use std::cmp::Ordering;
use std::collections::{BTreeMap as Map, BTreeSet as Set, BinaryHeap};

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

// ===========================================================================
// L0.4: polygonal clearance offset (Minkowski configuration space) + building egress
// ===========================================================================
//
// Clearance model. A walker of clearance c is a point x whose closed "body" x + K stays inside the
// room region R, where K is the integer octagon CIRCUMSCRIBING the disk of radius c (vertices
// (+-c,+-s),(+-s,+-c), s = ceil(c(sqrt2 - 1))). Free space F_c = R (-) K = R \ U_e int(e (+) K) over
// every boundary edge e of the outer ring AND the holes: the outer ring is eroded inward and the
// holes are expanded outward implicitly, so pinches and topology changes need no offset polygon.
// Corner geometry vs the true disk: at convex room corners (reflex for the walker) the free corner
// is the MITER of two offset lines (exact for the disk too); around expanded hole corners / reflex
// room corners the boundary is the octagon's 3-facet BEVEL instead of a circular arc. Every wall is
// offset by h_K(n) in [c, c / cos(22.5 deg)] = [c, 1.0824c] along its normal (= c exactly for axis
// and 45-degree walls), so clearance is never under-estimated; corridors narrower than 2c are always
// pinched, and corridors in [2c, 2 * 1.0824c] may be conservatively pinched for off-axis walls.
// All predicates are exact i128 (bit budget: 2x-scaled coordinates < 2^23 -> crosses < 2^47,
// fraction comparisons < 2^95).

/// Integer octagon circumscribing the disk of radius `c` (degenerates to a square when s == c).
pub fn clearance_octagon(c: i64) -> Vec<Pt> {
    let c128 = c as i128;
    let two_c2 = 2 * c128 * c128;
    let mut n = isqrt128(two_c2);
    if n * n < two_c2 {
        n += 1;
    }
    let s = (n - c128) as i64;
    vec![[c, -s], [c, s], [s, c], [-s, c], [-c, s], [-c, -s], [-s, -c], [s, -c]]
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

/// Minkowski sum of segment [a, b] with `clearance_octagon(c)` (Nanbeige T2, audited: correct).
pub fn clearance_obstacle(a: Pt, b: Pt, c: i64) -> Vec<Pt> {
    let k = clearance_octagon(c);
    let mut pts = Vec::with_capacity(16);
    for o in &k {
        pts.push([a[0] + o[0], a[1] + o[1]]);
        pts.push([b[0] + o[0], b[1] + o[1]]);
    }
    convex_hull(&pts)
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
            if -c0 * ld > ln * c1 {
                ln = -c0;
                ld = c1;
            }
        } else if c0 * ud < un * (-c1) {
            un = c0;
            ud = -c1;
        }
        if ln * ud >= un * ld {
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

    /// +1 if the region interior is LEFT of a->b where [a, b] lies on one boundary edge, -1 if right.
    pub fn interior_side(&self, a: Pt, b: Pt) -> Option<i64> {
        let along = |u: Pt, v: Pt| -> Option<bool> {
            if on_seg128(u, v, a) && on_seg128(u, v, b) {
                let dot = (v[0] - u[0]) as i128 * (b[0] - a[0]) as i128
                    + (v[1] - u[1]) as i128 * (b[1] - a[1]) as i128;
                Some(dot > 0)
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

// ---------------------------------------------------------------------------
// Multi-room / multi-storey building egress
// ---------------------------------------------------------------------------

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
    Exit(Pt),
    Stair,
}

/// Length in metres between two 2x-scaled lattice points (exact integer square, rounded sqrt).
fn len2_m(a: Pt, b: Pt) -> f64 {
    let dx = (a[0] - b[0]) as i128;
    let dy = (a[1] - b[1]) as i128;
    len_from_sq(dx * dx + dy * dy) / 2000.0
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
    clearance_mm: i64,
) -> Res<V> {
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

    // Occupant sources
    let mut room_sources: Vec<Vec<(Pt, Option<usize>)>> = Vec::with_capacity(rooms.len());
    let mut skipped_corners = vec![0usize; rooms.len()];
    for (ri, r) in rooms.iter().enumerate() {
        let srcs: Vec<Pt> = match &r.sources {
            Some(v) => v.iter().map(|&p| s2(p)).collect(),
            None => {
                let (s, k) = regs[ri].corner_sources();
                skipped_corners[ri] = k;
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
    for po in portals {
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
        // approach offset along the LEFT normal of a->b
        let off: Pt = if clearance_mm == 0 {
            [0, 0]
        } else if d.0 == 0 || d.1 == 0 {
            [-(d.1.signum() as i64) * c2, (d.0.signum() as i64) * c2]
        } else {
            // the wall's own obstacle reaches n.x >= n.mid + h_K(n), h_K(n) in [c|n|, 1.0824c|n|]:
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
        let mut sides: Vec<Option<(usize, Pt)>> = Vec::new();
        for room in std::iter::once(po.room_a).chain(po.room_b) {
            let side = regs[room]
                .interior_side(a2, b2)
                .ok_or_else(|| format!("PORTAL_NOT_ON_ROOM_BOUNDARY {} {}", po.id, rooms[room].id))?;
            let app = [mid[0] + side * off[0], mid[1] + side * off[1]];
            if regs[room].point_free(app) {
                sides.push(Some((add_node(&mut node_of, &mut node_pt, room, app), app)));
            } else {
                blocked_sides.push(json!({"portal": po.id, "room": rooms[room].id}));
                sides.push(None);
            }
        }
        match (po.room_b, sides.as_slice()) {
            (None, [Some((u, app))]) => links.push((*u, None, len2_m(*app, mid), Hop::Exit(mid))),
            (Some(_), [Some((u, pa)), Some((v, pb))]) => {
                links.push((*u, Some(*v), len2_m(*pa, mid) + len2_m(mid, *pb), Hop::Throat(mid)))
            }
            _ => {}
        }
    }

    // Stairs
    let mut stairs_json = Vec::new();
    for st in stairs {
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
            links.push((u, Some(v), st.length_m, Hop::Stair));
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
                Hop::Vis | Hop::Stair => out.push(wp(node_pt[nxt].0, node_pt[nxt].1)),
                Hop::Throat(m) => {
                    out.push(wp(room, m));
                    out.push(wp(node_pt[nxt].0, node_pt[nxt].1));
                }
                Hop::Exit(m) => out.push(wp(room, m)),
            }
            if nxt == exit {
                break;
            }
            cur = nxt;
        }
        out.dedup();
        out
    };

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
        let travel = if all_ok { worst.map(|w| w.0) } else { None };
        match travel {
            Some(t) => max_building = Some(max_building.map_or(t, |m| m.max(t))),
            None => unreachable.push(r.id.clone()),
        }
        rooms_json.push(json!({
            "room": r.id,
            "storey": r.storey,
            "travel_m": travel,
            "worst_source": worst.map(|w| half(w.2)),
            "path": worst.map(|w| path_of(w.1)).unwrap_or_default(),
            "sources": srcs,
            "sources_not_clear": not_clear,
            "corner_sources_skipped": skipped_corners[ri],
        }));
    }

    Ok(json!({
        "clearance_mm": clearance_mm,
        "clearance_model": if clearance_mm == 0 {
            "zero clearance: regularized cl(int(F)) visibility"
        } else {
            "free space R (-) K, K = integer octagon circumscribing the clearance disk: mitered convex room corners, 3-facet beveled hole / reflex corners (polygonal, not circular arcs), wall offsets in [c, 1.0824c]"
        },
        "portal_model": "doors and open-plan (virtual) boundary pieces are crossed through their exact midpoint; for virtual pieces this is a conservative upper bound",
        "eps_bound_m": (n as f64 + 2.0) * f64::EPSILON * max_any.max(1.0),
        "max_building_travel_m": max_building,
        "unreachable_rooms": unreachable,
        "pinched_portals": pinched,
        "blocked_portal_sides": blocked_sides,
        "stairs": stairs_json,
        "rooms": rooms_json,
        "graph": {"nodes": n + 1, "visibility_edges": vis_edges, "links": links.len()},
    }))
}
