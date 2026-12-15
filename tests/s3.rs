//! S3 (L0.6) tests: exact i128 visibility == the L0.5 BigRat predicate, IBC exit semantics and
//! Chapter 10 metrics, the exit-aware issue gate, and travel certificates.

use strata_kernel::egress::{bigrat_reference, segment_visible};
use strata_kernel::num::Pt;
use strata_kernel::slab::{validate_room_region, RoomRegion};

/// Tiny deterministic LCG (no dependencies).
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        self.0 >> 33
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n.max(1)
    }
    fn range(&mut self, lo: i64, hi: i64) -> i64 {
        lo + self.below((hi - lo + 1) as u64) as i64
    }
}

/// Random polygon-with-holes: a square or an L/U outer ring, square holes on a cell grid that may
/// touch each other (and the outer notch) at single corners, optional collinear vertices on every
/// ring, then an integer shear and scale.
fn random_region(r: &mut Rng) -> Option<(Vec<Pt>, Vec<Vec<Pt>>)> {
    let g = 8i64;
    let shape = r.below(3);
    let mut outer: Vec<Pt> = match shape {
        0 => vec![[0, 0], [g, 0], [g, g], [0, g]],
        1 => vec![[0, 0], [g, 0], [g, g / 2], [g / 2, g / 2], [g / 2, g], [0, g]],
        _ => vec![[0, 0], [g, 0], [g, g], [g - 2, g], [g - 2, 2], [2, 2], [2, g], [0, g]],
    };
    let inside = |x: i64, y: i64| -> bool {
        match shape {
            0 => true,
            1 => !(x >= g / 2 && y >= g / 2),
            _ => !(x >= 2 && x < g - 2 && y >= 2),
        }
    };
    let mut cells: Vec<(i64, i64)> = Vec::new();
    for _ in 0..r.below(5) {
        let (x, y) = (r.range(1, g - 2), r.range(1, g - 2));
        // a hole cell must sit inside the outer ring with a one-cell margin, and never share an edge
        // with another hole cell (corner contact = a pinch vertex, which is allowed)
        let ok = (0..2).all(|dx| (0..2).all(|dy| inside(x + dx - 1, y + dy - 1) && inside(x + dx, y + dy) && inside(x - 1 + 2 * dx, y - 1 + 2 * dy)))
            && cells.iter().all(|&(a, b)| (a - x).abs() + (b - y).abs() > 1 && !(a == x && b == y));
        if ok {
            cells.push((x, y));
        }
    }
    let mut holes: Vec<Vec<Pt>> = cells.iter().map(|&(x, y)| vec![[x, y], [x + 1, y], [x + 1, y + 1], [x, y + 1]]).collect();
    // scale by 2 and insert straight-through (T-junction) vertices at random edge midpoints
    let refine = |ring: &Vec<Pt>, r: &mut Rng| -> Vec<Pt> {
        let mut out = Vec::new();
        for i in 0..ring.len() {
            let (a, b) = (ring[i], ring[(i + 1) % ring.len()]);
            out.push([2 * a[0], 2 * a[1]]);
            if r.below(2) == 0 {
                out.push([a[0] + b[0], a[1] + b[1]]);
            }
        }
        out
    };
    outer = refine(&outer, r);
    holes = holes.iter().map(|h| refine(h, r)).collect();
    let k = r.range(-1, 2);
    let s = [1i64, 3, 250, 40_000][r.below(4) as usize];
    let tf = |p: Pt| -> Pt { [(p[0] + k * p[1]) * s, p[1] * s] };
    outer = outer.into_iter().map(tf).collect();
    holes = holes.into_iter().map(|h| h.into_iter().map(tf).collect()).collect();
    let reg = RoomRegion { id: "R".into(), outer, holes };
    validate_room_region(&reg).ok()
}

#[test]
fn visibility_i128_matches_bigrat_reference() {
    let mut r = Rng(0x5eed_2026_1214);
    let (mut cases, mut visible, mut regions) = (0usize, 0usize, 0usize);
    while regions < 400 {
        let Some((outer, holes)) = random_region(&mut r) else { continue };
        regions += 1;
        let mut pts: Vec<Pt> = outer.iter().chain(holes.iter().flatten()).copied().collect();
        let (mut x0, mut y0, mut x1, mut y1) = (i64::MAX, i64::MAX, i64::MIN, i64::MIN);
        for p in &pts {
            x0 = x0.min(p[0]);
            y0 = y0.min(p[1]);
            x1 = x1.max(p[0]);
            y1 = y1.max(p[1]);
        }
        let ring_pts = pts.len();
        for i in 0..ring_pts {
            let (a, b) = (pts[i], pts[(i + 1) % ring_pts]);
            if (a[0] + b[0]) % 2 == 0 && (a[1] + b[1]) % 2 == 0 {
                pts.push([(a[0] + b[0]) / 2, (a[1] + b[1]) / 2]);
            }
        }
        for _ in 0..8 {
            pts.push([r.range(x0 - 1, x1 + 1), r.range(y0 - 1, y1 + 1)]);
        }
        for _ in 0..60 {
            let p = pts[r.below(pts.len() as u64) as usize];
            let q = pts[r.below(pts.len() as u64) as usize];
            let a = segment_visible(&outer, &holes, p, q);
            let b = bigrat_reference::segment_visible(&outer, &holes, p, q);
            assert_eq!(a, b, "i128 vs BigRat visibility differ: p={p:?} q={q:?} outer={outer:?} holes={holes:?}");
            cases += 1;
            visible += a as usize;
        }
    }
    // the fuzz must exercise both outcomes heavily
    assert!(visible > cases / 5 && visible < cases * 4 / 5, "{visible}/{cases}");
}

#[test]
fn visibility_pinch_and_wall_cases_match_reference() {
    // two holes touching at one corner: the pinch guard must stop a walk through the touch point,
    // and running along a wall through straight-through vertices stays visible
    let outer: Vec<Pt> = vec![[0, 0], [5000, 0], [10_000, 0], [10_000, 10_000], [0, 10_000]];
    let h1: Vec<Pt> = vec![[2000, 2000], [5000, 2000], [5000, 5000], [2000, 5000]];
    let h2: Vec<Pt> = vec![[5000, 5000], [8000, 5000], [8000, 8000], [5000, 8000]];
    let holes = vec![h1, h2];
    for (p, q) in [
        ([3000, 6000], [6000, 4000]),
        ([4000, 6000], [6000, 4000]),
        ([0, 0], [10_000, 0]),
        ([2000, 5000], [8000, 5000]),
        ([5000, 2000], [5000, 8000]),
        ([1000, 1000], [9000, 9000]),
        ([2000, 2000], [5000, 2000]),
    ] {
        assert_eq!(segment_visible(&outer, &holes, p, q), bigrat_reference::segment_visible(&outer, &holes, p, q), "{p:?} {q:?}");
    }
    assert!(!segment_visible(&outer, &holes, [4000, 6000], [6000, 4000]));
    assert!(segment_visible(&outer, &holes, [0, 0], [10_000, 0]));
}
