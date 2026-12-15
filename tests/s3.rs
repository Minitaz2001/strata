//! S3 (L0.6) tests: exact i128 visibility == the L0.5 BigRat predicate, IBC exit semantics and
//! Chapter 10 metrics, the exit-aware issue gate, and travel certificates.

use serde_json::{json, Value as V};
use strata_kernel::egress::{bigrat_reference, segment_visible};
use strata_kernel::ibc::{decimal_rational, occupants, remoteness, two_way_nodes};
use strata_kernel::num::Pt;
use strata_kernel::slab::{validate_room_region, RoomRegion};
use strata_kernel::{compile, diff};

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

// ---------------------------------------------------------------------------------------------
// IBC exit semantics (ibc/1)
// ---------------------------------------------------------------------------------------------

/// Small building/1 builder: vertices named from their coordinates.
struct B {
    v: serde_json::Map<String, V>,
}
impl B {
    fn new() -> Self {
        B { v: serde_json::Map::new() }
    }
    fn p(&mut self, x: i64, y: i64) -> V {
        let k = format!("v{x}_{y}");
        self.v.insert(k.clone(), json!([x, y]));
        json!(k)
    }
    fn rect(&mut self, x0: i64, y0: i64, x1: i64, y1: i64) -> V {
        json!([self.p(x0, y0), self.p(x1, y0), self.p(x1, y1), self.p(x0, y1)])
    }
    fn door(&mut self, id: &str, a: (i64, i64), b: (i64, i64), r1: &str, r2: &str) -> V {
        json!({"id": id, "a": self.p(a.0, a.1), "b": self.p(b.0, b.1), "height": 2100, "rooms": [r1, r2]})
    }
}

fn room_of<'a>(out: &'a V, id: &str) -> &'a V {
    out["ibc"]["rooms"].as_array().unwrap().iter().find(|r| r["room"] == id).unwrap_or_else(|| panic!("no ibc room {id}"))
}

fn storey_of<'a>(out: &'a V, id: &str) -> &'a V {
    out["ibc"]["storeys"].as_array().unwrap().iter().find(|r| r["storey"] == id).unwrap()
}

fn close(a: f64, b: f64) {
    assert!((a - b).abs() <= 1e-9 * b.abs().max(1.0), "{a} vs {b}");
}

/// Two storeys: L1 lobby with a street door and an exit-enclosure stair; L2 office into the stair.
fn stair_doc() -> V {
    let mut b = B::new();
    let street = json!({"id": "L1_Street", "a": b.p(1000, 0), "b": b.p(2000, 0), "height": 2100, "rooms": ["L1_Lobby", "OUT"], "exit": {"kind": "public_way"}});
    let l1 = json!({"id": "L1", "z_mm": 0, "height_mm": 3000, "rooms": [
        {"id": "L1_Lobby", "loop": b.rect(0, 0, 8000, 6000)},
        {"id": "L1_Stair", "loop": b.rect(8000, 0, 10_000, 6000), "exit_enclosure": true}],
        "doors": [street, b.door("L1_DS", (8000, 2500), (8000, 3500), "L1_Lobby", "L1_Stair")]});
    let l2 = json!({"id": "L2", "z_mm": 3000, "height_mm": 3000, "rooms": [
        {"id": "L2_Office", "loop": b.rect(0, 0, 8000, 6000)},
        {"id": "L2_Stair", "loop": b.rect(8000, 0, 10_000, 6000), "exit_enclosure": true}],
        "doors": [b.door("L2_DS", (8000, 2500), (8000, 3500), "L2_Office", "L2_Stair")]});
    json!({"schema": "building/1", "vertices": b.v, "storeys": [l1, l2],
           "stairs": [{"id": "S1", "rooms": ["L1_Stair", "L2_Stair"], "entries": [[9000, 3000], [9000, 3000]]}],
           "code": {"standard": "IBC2021", "sprinklered": false, "limits": {"min_exits_per_storey": 1}}})
}

#[test]
fn ibc_exit_access_stops_at_the_enclosure_door_and_the_ground_stair_is_not_an_l1_exit() {
    let out = compile(&stair_doc(), false).unwrap();
    let ib = &out["ibc"];
    assert_eq!(ib["schema"], "ibc/1");
    assert_eq!(ib["exit_enclosures"], json!(["L1_Stair", "L2_Stair"]));
    assert_eq!(ib["enclosure_stacks"][0]["discharges_to_public_way"], true);
    // L2: one exit, the stair stack; exit-access travel ends at the door throat (8000, 3000)
    let l2 = storey_of(&out, "L2");
    assert_eq!(l2["exit_count"], 1);
    assert_eq!(l2["exits"][0]["kind"], "exit_enclosure");
    let off = room_of(&out, "L2_Office");
    close(off["exit_access_travel_m"].as_f64().unwrap(), (73_000_000f64).sqrt() / 1000.0);
    assert_eq!(off["nearest_exit"], "ENC:L1_Stair");
    // single exit: the whole exit-access travel is common path
    assert_eq!(off["common_path_m"], off["exit_access_travel_m"]);
    assert_eq!(off["two_way"], false);
    // building egress still runs to the public way through the stair
    let be = out["building_egress"]["rooms"].as_array().unwrap().iter().find(|r| r["room"] == "L2_Office").unwrap()["travel_m"].as_f64().unwrap();
    assert!(be > off["exit_access_travel_m"].as_f64().unwrap() + 5.0);
    // L1: the stair discharges back through the lobby, so it is not an exit for L1
    let l1 = storey_of(&out, "L1");
    assert_eq!(l1["exit_count"], 1);
    assert_eq!(l1["exits"][0]["id"], "PW:L1_Street");
    assert_eq!(l1["enclosure_doors_not_exits"][0]["door"], "L1_DS");
    close(room_of(&out, "L1_Lobby")["exit_access_travel_m"].as_f64().unwrap(), (78_250_000f64).sqrt() / 1000.0);
    // L0.9 (audit e2e #1): the stair reaches the street only through the L1 lobby (exit access), which IBC 2021 1028.2
    // allows for at most 50 % of the required exits: with one required exit that is ambiguous, so L2 is undecided
    assert_eq!(ib["enclosure_stacks"][0]["discharge"], "exception");
    assert_eq!(l2["predicates"]["exits"], "undecided");
    assert!(ib["warnings"].as_array().unwrap().iter().any(|w| w.as_str().unwrap().starts_with("DISCHARGE_THROUGH_EXIT_ACCESS")));
    // give the stair its own street door and it is a direct exit: everything passes
    let mut d = stair_doc();
    d["vertices"]["sd0"] = json!([8500, 0]);
    d["vertices"]["sd1"] = json!([9500, 0]);
    d["storeys"][0]["doors"].as_array_mut().unwrap().push(json!({"id": "L1_StairStreet", "a": "sd0", "b": "sd1", "height": 2100, "rooms": ["L1_Stair", "OUT"], "exit": {"kind": "public_way"}}));
    let out2 = compile(&d, false).unwrap();
    assert_eq!(out2["ibc"]["enclosure_stacks"][0]["discharge"], "direct");
    assert_eq!(out2["ibc"]["pass"], true, "{}", out2["ibc"]["failing_codes"]);
}

/// One storey: corridor 20 x 2 m with public-way doors at both ends and an office off it.
fn corridor_doc(east_exit: bool, limits: V) -> V {
    let mut b = B::new();
    let west = json!({"id": "W", "a": b.p(0, 500), "b": b.p(0, 1500), "height": 2100, "rooms": ["C", "OUT"], "exit": {"kind": "public_way"}});
    let mut doors = vec![west, b.door("DO", (9500, 2000), (10_500, 2000), "O", "C")];
    if east_exit {
        doors.push(json!({"id": "E", "a": b.p(20_000, 500), "b": b.p(20_000, 1500), "height": 2100, "rooms": ["C", "OUT"],
                          "exit": {"kind": "public_way"}, "clear_width_mm": 700}));
    }
    let rooms = json!([
        {"id": "C", "loop": b.rect(0, 0, 20_000, 2000), "load_factor_ft2": 200},
        {"id": "O", "loop": b.rect(8000, 2000, 12_000, 6000), "load_factor": 0.3}]);
    json!({"schema": "building/1", "vertices": b.v,
           "storeys": [{"id": "L1", "z_mm": 0, "height_mm": 3000, "rooms": rooms, "doors": doors}],
           "code": {"standard": "IBC2021", "sprinklered": false, "limits": limits}})
}

#[test]
fn ibc_common_path_two_way_block_remoteness_load_and_capacity() {
    let out = compile(&corridor_doc(true, json!({})), false).unwrap();
    let (c, o) = (room_of(&out, "C"), room_of(&out, "O"));
    assert_eq!(c["two_way"], true);
    assert_eq!(c["common_path_m"], 0.0);
    assert_eq!(c["exits_accessible"], 2);
    assert_eq!(o["two_way"], false);
    assert_eq!(o["exits_accessible"], 2);
    // the office's common path ends at the throat into the two-way corridor (10000, 2000)
    close(o["common_path_m"].as_f64().unwrap(), (20_000_000f64).sqrt() / 1000.0);
    assert!(o["exit_access_travel_m"].as_f64().unwrap() > o["common_path_m"].as_f64().unwrap());
    // exact load: 16 m2 office at 0.3 m2 (the typed decimal, not the binary float) = 54;
    // corridor 40 m2 at 200 ft2 = 18.58061 m2 exactly -> 3
    assert_eq!(o["occupant_load"], 54);
    assert_eq!(c["occupant_load"], 3);
    // remoteness: S^2 = 20000^2 + 1000^2, D^2 = 20000^2 + 2000^2, k = 2
    let l1 = storey_of(&out, "L1");
    assert_eq!(l1["remoteness"]["separation_sq_mm2"], "401000000");
    assert_eq!(l1["remoteness"]["diagonal_sq_mm2"], "404000000");
    assert_eq!(l1["remoteness"]["ok"], true);
    assert_eq!(l1["required_exits"], 2); // IBC 2021 Table 1006.3.3 by load (57 occupants)
    assert_eq!(l1["predicates"]["exits"], "pass");
    // capacity: door widths from an explicit clear width (700 mm) or the span (1000 mm)
    let srcs: Vec<&V> = l1["exits"].as_array().unwrap().iter().map(|e| &e["doors"][0]["width_source"]).collect();
    assert!(srcs.contains(&&json!("clear_width_mm")) && srcs.contains(&&json!("door_span_upper_bound")));
    // CE4: a door span only upper-bounds the IBC 1010.1.1 clear width, so capacity cannot PASS on it
    assert_eq!(l1["predicates"]["capacity"], "undecided");
    assert!(out["ibc"]["warnings"].as_array().unwrap().iter().any(|w| w.as_str().unwrap().starts_with("CLEAR_WIDTH_UNKNOWN")));
    let narrow = compile(&corridor_doc(true, json!({"min_exit_door_clear_width_mm": 813})), false).unwrap();
    let n1 = storey_of(&narrow, "L1");
    assert_eq!(n1["predicates"]["capacity"], "fail");
    assert_eq!(n1["capacity"]["doors_below_min_width"][0]["door"], "E");
    // one exit: the corridor loses its two-way status and its common path is its whole travel
    let one = compile(&corridor_doc(false, json!({})), false).unwrap();
    close(room_of(&one, "C")["common_path_m"].as_f64().unwrap(), (401_000_000f64).sqrt() / 1000.0);
    assert_eq!(room_of(&one, "C")["two_way"], false);
}

#[test]
fn gate_blocks_ibc_flips_and_not_preexisting_failures() {
    let lim = json!({"common_path_m": 15, "min_exits_per_storey": 2});
    let a = compile(&corridor_doc(true, lim.clone()), false).unwrap();
    let b = compile(&corridor_doc(false, lim.clone()), false).unwrap();
    let g = diff(&a, &b).unwrap();
    assert_eq!(g["issue_gate_blocked"], true);
    let codes: Vec<&str> = g["blocked_codes"].as_array().unwrap().iter().map(|c| c.as_str().unwrap()).collect();
    for c in ["LOST_EXIT", "COMMON_PATH_OVER_LIMIT", "REMOTENESS"] {
        assert!(codes.contains(&c), "{codes:?}");
    }
    // the same failure present in both revisions is pre-existing, not a block
    let g2 = diff(&b, &b).unwrap();
    assert_eq!(g2["issue_gate_blocked"], false);
    assert!(!g2["ibc"]["preexisting_failures"].as_array().unwrap().is_empty());
    assert!(g2["advisory_codes"].as_array().unwrap().contains(&json!("IBC_PREEXISTING_FAILURE")));
    // the reverse edit (adding the exit back) never blocks
    assert_eq!(diff(&b, &a).unwrap()["issue_gate_blocked"], false);
}

#[test]
fn ibc_through_tenancy_and_unreachable_rooms_are_reported() {
    let mut b = B::new();
    let rooms = json!([
        {"id": "C", "loop": b.rect(0, 0, 10_000, 2000)},
        {"id": "A", "loop": b.rect(0, 2000, 5000, 6000), "tenancy": "UA"},
        {"id": "Bx", "loop": b.rect(5000, 2000, 10_000, 6000), "tenancy": "UB"},
        {"id": "Lost", "loop": b.rect(10_000, 0, 12_000, 6000)}]);
    let w = json!({"id": "W", "a": b.p(0, 500), "b": b.p(0, 1500), "height": 2100, "rooms": ["C", "OUT"], "exit": {"kind": "public_way"}});
    let court = json!({"id": "Court", "a": b.p(500, 6000), "b": b.p(1500, 6000), "height": 2100, "rooms": ["A", "OUT"], "exit": {"kind": "court"}});
    let doors = json!([w, court, b.door("DA", (2000, 2000), (3000, 2000), "A", "C"), b.door("DAB", (5000, 3000), (5000, 4000), "A", "Bx")]);
    let doc = json!({"schema": "building/1", "vertices": b.v,
        "storeys": [{"id": "L1", "z_mm": 0, "height_mm": 3000, "rooms": rooms, "doors": doors}],
        "code": {"limits": {"travel_m": 100}}});
    let out = compile(&doc, false).unwrap();
    let l1 = storey_of(&out, "L1");
    assert_eq!(l1["through_tenancy"], json!(["Bx"]));
    assert_eq!(l1["predicates"]["tenancy"], "fail");
    let bx = room_of(&out, "Bx");
    assert_eq!(bx["exit_access_travel_m"], V::Null);
    assert!(bx["unrestricted_travel_m"].as_f64().is_some());
    // an occupiable room with no door is reported and makes the storey maximum unbounded
    assert!(l1["unreachable"].as_array().unwrap().contains(&json!("Lost")));
    assert_eq!(l1["max_exit_access_travel_m"], V::Null);
    assert_eq!(l1["predicates"]["travel"], "fail");
    // the court door is not an exit, in ibc/1 and in building_egress alike
    assert_eq!(l1["non_exit_exterior_doors"][0]["door"], "Court");
    assert_eq!(l1["exit_count"], 1);
    let be_a = out["building_egress"]["rooms"].as_array().unwrap().iter().find(|r| r["room"] == "A").unwrap();
    assert!(be_a["travel_m"].as_f64().unwrap() > 2.0, "the 1 m court door must not be A's exit");
}

#[test]
fn ibc_validation_errors_name_the_element() {
    let mut d = stair_doc();
    d["code"]["limits"]["travle_m"] = json!(60);
    assert!(compile(&d, false).unwrap_err().starts_with("UNKNOWN_LIMIT travle_m"));
    let mut d = stair_doc();
    d["storeys"][1]["doors"][0]["exit"] = json!({"kind": "public_way"});
    assert!(compile(&d, false).unwrap_err().starts_with("EXIT_TAG_ON_INTERIOR_DOOR L2_DS"));
    let mut d = stair_doc();
    d["storeys"][1]["rooms"][0]["load_factor"] = json!(-3);
    assert!(compile(&d, false).unwrap_err().starts_with("BAD_LOAD_FACTOR L2_Office"));
    let mut d = stair_doc();
    d["storeys"][0]["doors"][0]["exit"] = json!({"kind": "street"});
    assert!(compile(&d, false).unwrap_err().starts_with("BAD_EXIT_KIND L1_Street"));
    let mut d = stair_doc();
    d["code"]["standard"] = json!("NYCBC2022");
    assert!(compile(&d, false).unwrap_err().starts_with("UNSUPPORTED_CODE_STANDARD"));
}

#[test]
fn ibc_is_opt_in_and_untagged_documents_are_unchanged() {
    let doc: V = serde_json::from_str(include_str!("../fixtures/courtyard_tower.json")).unwrap();
    let out = compile(&doc, false).unwrap();
    assert!(out.get("ibc").is_none());
    // a bare code block switches the analysis on; untyped exterior doors keep the L0.5 meaning
    let mut d2 = doc.clone();
    d2["code"] = json!({"standard": "IBC2021"});
    let out2 = compile(&d2, false).unwrap();
    assert_eq!(out2["ibc"]["schema"], "ibc/1");
    assert!(out2["ibc"]["warnings"].as_array().unwrap().iter().any(|w| w.as_str().unwrap().contains("no `exit` tag")));
    assert_eq!(out2["building_egress"], out["building_egress"]);
}

#[test]
fn exact_kernels_match_the_audited_python_vectors() {
    // S3K6b two_way_rooms, every public and hidden vector, through the iterative port
    let tw = |n: usize, e: &[(usize, usize)], ex: &[usize]| -> Vec<usize> {
        let mut edges = e.to_vec();
        edges.extend(ex.iter().map(|&x| (x, n)));
        let r = two_way_nodes(n + 1, &edges, n);
        (0..n).filter(|&v| r[v]).collect()
    };
    assert_eq!(tw(3, &[(0, 1), (1, 2)], &[2]), Vec::<usize>::new());
    assert_eq!(tw(3, &[(0, 1), (1, 2), (2, 0)], &[0, 2]), vec![0, 1, 2]);
    assert_eq!(tw(2, &[(0, 1)], &[1, 1]), vec![1]);
    assert_eq!(tw(2, &[(0, 1)], &[]), Vec::<usize>::new());
    assert_eq!(tw(4, &[(0, 1), (1, 2), (2, 0), (2, 3)], &[0, 1]), vec![0, 1, 2]);
    assert_eq!(tw(2, &[(0, 1), (0, 1)], &[1]), Vec::<usize>::new());
    assert_eq!(tw(4, &[(0, 1), (1, 2), (1, 3)], &[2, 3]), vec![1, 2, 3]);
    assert_eq!(tw(5, &[(0, 1), (1, 0), (2, 3), (3, 4), (4, 2)], &[0, 0]), vec![0]);
    // the Python drafts die at ~2,500 rooms of DFS depth on CPython 3.10; the port is iterative
    let n = 200_000;
    let chain: Vec<(usize, usize)> = (0..n - 1).map(|i| (i, i + 1)).collect();
    assert!(tw(n, &chain, &[n - 1]).is_empty());
    assert_eq!(tw(n, &chain, &[0, n - 1]).len(), n);
    // S3K5 remoteness, exact boundary: separation exactly half the diagonal passes, 1 mm less fails
    let area = [[0, 0], [30_000, 0], [30_000, 40_000], [0, 40_000]];
    assert_eq!(remoteness(&area, &[vec![[0, 0]], vec![[15_000, 20_000]]], 2), (true, 625_000_000, 2_500_000_000));
    assert!(!remoteness(&area, &[vec![[0, 0]], vec![[14_999, 20_000]]], 2).0);
    // the two ends of ONE door never count as a separation
    assert!(!remoteness(&area, &[vec![[0, 0], [30_000, 40_000]]], 2).0);
    // S3K10 occupant load with typed decimals: 30 m2 at 0.3 m2 is 100 (the binary float gives 101)
    assert_eq!(decimal_rational(0.3), Some((3, 10)));
    assert_eq!(decimal_rational(18.58), Some((929, 50)));
    assert_eq!(decimal_rational(-1.0), None);
    assert_eq!(occupants(60_000_000, decimal_rational(0.3).unwrap()), 100);
    assert_eq!(occupants(60_000_000, (30, 1)), 1);
}

#[test]
fn host_changed_blocks_only_on_exit_enclosure_walls() {
    let ring: V = serde_json::from_str(include_str!("../fixtures/three_storey_ring.json")).unwrap();
    let split = |d: &mut V| {
        d["vertices"]["m0"] = json!([6000, 6000]);
        d["vertices"]["m1"] = json!([6000, 12000]);
        d["vertices"]["gw0"] = json!([6000, 8000]);
        d["vertices"]["gw1"] = json!([6000, 9000]);
        d["storeys"][1]["rooms"][3]["loop"] = json!(["s3", "m0", "m1", "n0"]);
        d["storeys"][1]["rooms"].as_array_mut().unwrap().push(json!({"id": "L2_Gallery", "loop": ["m0", "c0", "c3", "m1"]}));
        d["storeys"][1]["doors"].as_array_mut().unwrap().push(json!({"id": "L2_GW", "a": "gw0", "b": "gw1", "height": 2100, "rooms": ["L2_West", "L2_Gallery"]}));
    };
    // untagged: the re-hosted wall is advisory
    let mut moved = ring.clone();
    split(&mut moved);
    let g = diff(&compile(&ring, false).unwrap(), &compile(&moved, false).unwrap()).unwrap();
    assert_eq!(g["issue_gate_blocked"], false);
    assert_eq!(g["advisory_codes"], json!(["HOST_CHANGED"]));
    // the same edit when L2_West is an exit enclosure: the enclosure wall changed host -> blocks
    let mut ring_t = ring.clone();
    assert_eq!(ring_t["storeys"][1]["rooms"][3]["id"], "L2_West");
    ring_t["storeys"][1]["rooms"][3]["exit_enclosure"] = json!(true);
    let mut moved_t = ring_t.clone();
    split(&mut moved_t);
    let g = diff(&compile(&ring_t, false).unwrap(), &compile(&moved_t, false).unwrap()).unwrap();
    assert_eq!(g["issue_gate_blocked"], true);
    assert!(g["blocked_codes"].as_array().unwrap().contains(&json!("HOST_CHANGED")), "{}", g["blocked_codes"]);
}

// ---------------------------------------------------------------------------------------------
// Proof-carrying travel certificates (strata.travel_certificate/1)
// ---------------------------------------------------------------------------------------------

fn verify_cert_in_rust(cert: &V, eps_m: f64) {
    assert_eq!(cert["schema"], "strata.travel_certificate/1");
    let scale = cert["scale"].as_u64().unwrap() as f64;
    assert_eq!(scale, 2_000_000.0);
    let n = cert["node_count"].as_u64().unwrap() as usize;
    let pot: Vec<u64> = cert["potentials"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap()).collect();
    assert_eq!(pot.len(), n);
    let exits: Vec<usize> = cert["exits"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap() as usize).collect();
    assert!(!exits.is_empty());
    for &x in &exits {
        assert_eq!(pot[x], 0);
    }
    let mut best_wh: std::collections::BTreeMap<(usize, usize), u64> = std::collections::BTreeMap::new();
    for e in cert["edges"].as_array().unwrap() {
        let u = e["u"].as_u64().unwrap() as usize;
        let v = e["v"].as_u64().unwrap() as usize;
        let wl = e["wl"].as_u64().unwrap();
        let wh = e["wh"].as_u64().unwrap();
        assert!(u < n && v < n && wl <= wh);
        assert!(pot[v] <= pot[u].saturating_add(wl), "dual violation {u}->{v}");
        assert!(pot[u] <= pot[v].saturating_add(wl), "dual violation {v}->{u}");
        for k in [(u, v), (v, u)] {
            best_wh.entry(k).and_modify(|cur| *cur = (*cur).min(wh)).or_insert(wh);
        }
    }
    let claims = cert["claims"].as_array().unwrap();
    assert!(!claims.is_empty());
    for c in claims {
        let node = c["node"].as_u64().unwrap() as usize;
        let lo = c["lo"].as_u64().unwrap();
        let hi = c["hi"].as_u64().unwrap();
        let travel = c["travel_m"].as_f64().unwrap();
        assert!(node < n && lo <= hi && lo <= pot[node]);
        let lo_m = lo as f64 / scale;
        let hi_m = hi as f64 / scale;
        // Exact bracket width is at most a few micrometres; travel_m lies inside within eps + 1e-6
        assert!(travel >= lo_m - eps_m - 1e-6 && travel <= hi_m + eps_m + 1e-6, "lo={lo_m} hi={hi_m} travel={travel}");
        let w: Vec<usize> = c["witness"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap() as usize).collect();
        assert_eq!(w.first().copied(), Some(node));
        assert!(exits.contains(w.last().unwrap()));
        let mut tot: u64 = 0;
        for pair in w.windows(2) {
            tot += *best_wh.get(&(pair[0], pair[1])).expect("witness edge missing");
        }
        assert!(tot <= hi, "witness sum {tot} > hi {hi}");
    }
}

#[test]
fn travel_certificates_are_opt_in_and_bracket_every_room() {
    for (name, raw) in [
        ("courtyard_tower", include_str!("../fixtures/courtyard_tower.json")),
        ("three_storey_ring", include_str!("../fixtures/three_storey_ring.json")),
    ] {
        let base: V = serde_json::from_str(raw).unwrap();
        let out_base = compile(&base, false).unwrap();
        assert!(out_base.get("certificates").is_none(), "{name} default must omit certificates");

        for c in [0i64, 305] {
            let mut doc = base.clone();
            doc["egress"] = json!({"clearance_mm": c});
            let plain = compile(&doc, false).unwrap();
            doc["certificates"] = json!(true);
            let mut cert_out = compile(&doc, false).unwrap();
            let certs = cert_out.as_object_mut().unwrap().remove("certificates").expect("missing certificates");
            assert_eq!(cert_out, plain, "{name} c={c} other keys changed");
            assert_eq!(certs["schema"], "strata.certificates/1");
            let eps = plain["building_egress"]["eps_bound_m"].as_f64().unwrap();
            verify_cert_in_rust(&certs["building_egress"], eps);
            assert_eq!(
                certs["building_egress"]["claims"].as_array().unwrap().len(),
                plain["building_egress"]["rooms"].as_array().unwrap().len()
            );
        }
    }

    // IBC document emits both building_egress and per-storey ibc_exit_access certificates
    let mut ibc_doc = stair_doc();
    ibc_doc["certificates"] = json!(true);
    let out = compile(&ibc_doc, false).unwrap();
    verify_cert_in_rust(&out["certificates"]["building_egress"], out["building_egress"]["eps_bound_m"].as_f64().unwrap());
    let ibc_certs = out["certificates"]["ibc_exit_access"].as_array().unwrap();
    assert_eq!(ibc_certs.len(), 2);
    for entry in ibc_certs {
        verify_cert_in_rust(&entry["certificate"], 1e-9);
    }

    // Wide-hole room where dense sampling beats corners: certificate must certify the dense worst point too
    let mut hole_doc = json!({
        "schema": "building/1",
        "vertices": {
            "a": [0, 0], "b": [10000, 0], "c": [10000, 10000], "d": [0, 10000],
            "h0": [1000, 4000], "h1": [9000, 4000], "h2": [9000, 6000], "h3": [1000, 6000],
            "x0": [4500, 0], "x1": [5500, 0]
        },
        "storeys": [{
            "id": "L1", "z_mm": 0, "height_mm": 3000,
            "rooms": [{"id": "R", "loop": ["a", "b", "c", "d"], "holes": [{"kind": "courtyard", "loop": ["h0", "h1", "h2", "h3"]}]}],
            "doors": [{"id": "X", "a": "x0", "b": "x1", "height": 2100, "rooms": ["R", "OUT"]}]
        }],
        "certificates": true
    });
    let hout = compile(&hole_doc, false).unwrap();
    verify_cert_in_rust(&hout["certificates"]["building_egress"], hout["building_egress"]["eps_bound_m"].as_f64().unwrap());
    let claim = &hout["certificates"]["building_egress"]["claims"][0];
    assert!((claim["lo_m"].as_f64().unwrap() - 13.3137085).abs() < 1e-5, "{claim}");
    hole_doc["egress"] = json!({"clearance_mm": 305});
    let hout305 = compile(&hole_doc, false).unwrap();
    verify_cert_in_rust(&hout305["certificates"]["building_egress"], hout305["building_egress"]["eps_bound_m"].as_f64().unwrap());
}
