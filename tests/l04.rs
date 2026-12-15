//! Strata L0.4 adversarial suite: L0.3 bug regressions, exact clearance predicates, multi-room /
//! multi-storey building egress, and the globally glued multi-storey cellular complex.

use serde_json::{json, Value as V};
use strata_kernel::building::lattice_mid;
use strata_kernel::compile;
use strata_kernel::egress::{
    clearance_obstacle, clearance_octagon, convex_hull, seg_hits_open_convex, segment_visible, shortest_egress,
    shortest_egress_clearance,
};
use strata_kernel::arrangement::node_segments;
use strata_kernel::num::{on_seg128, BigInt, BigRat};
use strata_kernel::slab::{validate_room_region, RoomRegion};

fn close(a: f64, b: f64, tol: f64) {
    assert!((a - b).abs() <= tol, "got {a} vs expected {b} (diff {})", (a - b).abs());
}

fn region(outer: &[[i64; 2]], holes: &[&[[i64; 2]]]) -> RoomRegion {
    RoomRegion { id: "R".into(), outer: outer.to_vec(), holes: holes.iter().map(|h| h.to_vec()).collect() }
}

// =========================================================================
// 1. L0.3 bug regressions
// =========================================================================

#[test]
fn bigrat_to_f64_survives_parts_beyond_f64_range() {
    // L0.3: num.to_f64() / den.to_f64() = inf / inf = NaN once both parts exceed 2^1024
    let big = BigInt::one().shl(1100);
    let three = BigInt::from_i128(3);
    let two = BigInt::from_i128(2);
    let r = BigRat::new(&(&big * &three) + &BigInt::one(), &(&big * &two) + &BigInt::one());
    let v = r.to_f64();
    assert!(v.is_finite(), "v={v}");
    close(v, 1.5, 1e-15);
    // tiny but representable ratio 2^-500 with both parts ~2^1100 / 2^1600
    let tiny = BigRat::new(&big + &BigInt::one(), &BigInt::one().shl(1600) + &BigInt::one());
    close(tiny.to_f64() / 2f64.powi(-500), 1.0, 1e-15);
    assert_eq!((-&tiny).to_f64(), -tiny.to_f64());
    // below the subnormal range -> 0, not NaN
    let under = BigRat::new(BigInt::one(), BigInt::one().shl(2000));
    assert_eq!(under.to_f64(), 0.0);
}

#[test]
fn hole_leaving_outer_through_two_outer_vertices_is_rejected() {
    // Outer has a V-bottomed notch; the hole's top edge y=12 runs through notch vertices (20,12) and
    // (10,12), so its middle piece lies OUTSIDE the room while the edge midpoint (-30.5,12) is inside.
    let outer = [[-100, 0], [30, 0], [30, 30], [20, 30], [20, 12], [15, 8], [10, 12], [10, 30], [-100, 30]];
    let hole: &[[i64; 2]] = &[[-90, 5], [29, 5], [29, 12], [-90, 12]];
    let err = validate_room_region(&region(&outer, &[hole])).unwrap_err();
    assert!(err.contains("HOLE_NOT_STRICTLY_INSIDE_OUTER"), "{err}");
    // same hole inside a plain rectangle is fine
    let rect = [[-100, 0], [30, 0], [30, 30], [-100, 30]];
    assert!(validate_room_region(&region(&rect, &[hole])).is_ok());
}

#[test]
fn hole_partially_overlapping_outer_edge_past_reflex_corner_is_rejected() {
    // L-shaped outer; hole edge (12,10)->(2,10) runs ON outer edge (20,10)-(10,10) for x in [10,12]
    let outer = [[0, 0], [20, 0], [20, 10], [10, 10], [10, 20], [0, 20]];
    let hole: &[[i64; 2]] = &[[2, 5], [12, 5], [12, 10], [2, 10]];
    assert!(validate_room_region(&region(&outer, &[hole])).is_err());
}

#[test]
fn holes_interpenetrating_through_vertices_are_rejected() {
    // Hole A's top edge passes through hole B's vertices (20,10),(10,10); B's lower half lies in A.
    // L0.3 only checked A-edge midpoints vs B and B's FIRST edge midpoint vs A, so this passed.
    let outer = [[-50, -50], [50, -50], [50, 50], [-50, 50]];
    let a: &[[i64; 2]] = &[[-30, 2], [22, 2], [22, 10], [-30, 10]];
    let b: &[[i64; 2]] = &[[20, 10], [15, 15], [10, 10], [15, 5]];
    let err = validate_room_region(&region(&outer, &[a, b])).unwrap_err();
    assert!(err.contains("HOLES"), "{err}");
}

fn one_storey(rooms: V, doors: V, verts: V) -> V {
    json!({
        "schema": "building/1",
        "vertices": verts,
        "storeys": [{"id": "L1", "z_mm": 0, "height_mm": 3000, "rooms": rooms, "doors": doors}]
    })
}

#[test]
fn nested_room_is_rejected_as_overlap() {
    let verts = json!({"a": [0, 0], "b": [10000, 0], "c": [10000, 10000], "d": [0, 10000],
                       "e": [2000, 2000], "f": [4000, 2000], "g": [4000, 4000], "h": [2000, 4000]});
    let doc = one_storey(
        json!([{"id": "Big", "loop": ["a", "b", "c", "d"]}, {"id": "Inner", "loop": ["e", "f", "g", "h"]}]),
        json!([]),
        verts,
    );
    let err = compile(&doc, false).unwrap_err();
    assert!(err.contains("ROOM_OVERLAP"), "{err}");
}

#[test]
fn kiosk_in_courtyard_is_t_junction_noded_on_the_hole_ring() {
    // Room A has a courtyard [3..7]^2 m; kiosk K sits inside it on the courtyard's south edge, so its
    // corners are T-junctions on A's (unrefined in L0.3) hole edge.
    let verts = json!({
        "a0": [0, 0], "a1": [10000, 0], "a2": [10000, 10000], "a3": [0, 10000],
        "h0": [3000, 3000], "h1": [7000, 3000], "h2": [7000, 7000], "h3": [3000, 7000],
        "k0": [4000, 3000], "k1": [6000, 3000], "k2": [6000, 5000], "k3": [4000, 5000],
        "d0": [4500, 3000], "d1": [5500, 3000], "x0": [1000, 0], "x1": [2000, 0]
    });
    let doc = one_storey(
        json!([
            {"id": "A", "loop": ["a0", "a1", "a2", "a3"], "holes": [{"kind": "courtyard", "loop": ["h0", "h1", "h2", "h3"]}]},
            {"id": "K", "loop": ["k0", "k1", "k2", "k3"], "egress_sources": [[5000, 4500]]}
        ]),
        json!([
            {"id": "DX", "a": "x0", "b": "x1", "height": 2100, "rooms": ["A", "OUT"]},
            {"id": "DK", "a": "d0", "b": "d1", "height": 2100, "rooms": ["A", "K"]}
        ]),
        verts,
    );
    let out = compile(&doc, false).unwrap();
    let st = &out["storeys"][0];
    // courtyard loop survives (K only fills part of it), K glued to A along a shared face
    assert_eq!(st["homology"]["closed_complex"]["betti"], json!([1, 1, 0, 0]), "{}", st["homology"]);
    assert_eq!(st["homology"]["interior_solid_components"], 1);
    assert_eq!(out["global_homology"]["closed_complex"]["betti"], json!([1, 1, 0, 0]));
    let shared: f64 = st["walls"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|w| w["rooms"] == json!(["K", "A"]) || w["rooms"] == json!(["A", "K"]))
        .map(|w| w["area"].as_f64().unwrap())
        .sum();
    close(shared, 2.0 * 3.0, 1e-12); // 2 m of shared wall x 3 m storey
    // egress: K -> door DK -> around courtyard inside A -> DX
    let eg = &out["building_egress"];
    assert_eq!(eg["unreachable_rooms"], json!([]));
    assert!(eg["rooms"][1]["travel_m"].as_f64().unwrap() > 3.0);
}

#[test]
fn lattice_mid_stays_on_the_door_segment() {
    // L0.3 integer (p+q)/2 left the segment, e.g. (0,0)-(1,3) -> (0,1)
    let cases = [([0, 0], [1, 3]), ([0, 0], [3, 1]), ([-3, 0], [0, 0]), ([-1001, -7], [2001, 993]), ([0, 0], [1000, 600])];
    for (p, q) in cases {
        let m = lattice_mid(p, q);
        assert!(on_seg128(p, q, m), "{p:?} {q:?} -> {m:?}");
    }
    assert_eq!(lattice_mid([0, 0], [1000, 600]), [500, 300]);
    assert_eq!(lattice_mid([1500, 0], [2700, 0]), [2100, 0]);
}

// =========================================================================
// 2. Exact clearance predicates (ported from audited Nanbeige T1/T2) + noding (T3, re-derived)
// =========================================================================

#[test]
fn seg_hits_open_convex_matches_reference_vectors() {
    for (p, q, poly, want) in SEG_CASES {
        assert_eq!(seg_hits_open_convex(*p, *q, poly), *want, "{p:?} {q:?} {poly:?}");
    }
}

#[test]
fn clearance_obstacle_matches_reference_and_circumscribes_disk() {
    // L0.9 (audit CE3): K is a 16-gon, so the L0.4 octagon reference vectors no longer apply; the obstacle
    // must be the exact hull of a + K and b + K, and contain the old (octagon) reference only where it must.
    for (a, b, c, _want) in OBSTACLE_CASES {
        let pts: Vec<_> = clearance_octagon(*c).iter().flat_map(|k| [[a[0] + k[0], a[1] + k[1]], [b[0] + k[0], b[1] + k[1]]]).collect();
        assert_eq!(clearance_obstacle(*a, *b, *c), convex_hull(&pts), "{a:?} {b:?} {c}");
    }
    // tightness: every wall offset h_K(n) lies in [c|n|, 1.0197 c|n| + 2|n|] (octagon: up to 1.0824 c|n|)
    for c in [305i64, 610, 914] {
        let k = clearance_octagon(c);
        for (nx, ny) in [(1i64, 0i64), (12, 5), (5, 12), (1, 1), (3, 1), (7, 2), (-4, 9), (2, -11)] {
            let h = k.iter().map(|p| nx * p[0] + ny * p[1]).max().unwrap() as f64;
            let n = ((nx * nx + ny * ny) as f64).sqrt();
            assert!(h >= c as f64 * n - 1e-9 && h <= 1.0197 * c as f64 * n + 2.0 * n, "c={c} n=({nx},{ny}) h/n={}", h / n);
        }
    }
    // K contains the disk: every facet's distance from the origin >= c (exact squared test)
    for c in [1i64, 2, 7, 305, 914, 1_000_000] {
        let k = clearance_octagon(c);
        let mut kk = k.clone();
        kk.dedup();
        for i in 0..kk.len() {
            let (a, b) = (kk[i], kk[(i + 1) % kk.len()]);
            if a == b {
                continue;
            }
            let cr = (a[0] as i128) * (b[1] as i128) - (a[1] as i128) * (b[0] as i128);
            let len2 = ((b[0] - a[0]) as i128).pow(2) + ((b[1] - a[1]) as i128).pow(2);
            assert!(cr * cr >= (c as i128) * (c as i128) * len2, "facet too close for c={c}");
        }
    }
}

#[test]
fn node_segments_handles_shared_endpoints_and_collinear_gaps() {
    // Nanbeige T3 draft failed both: shared endpoint misread as collinear, and the gap between
    // collinear-but-disjoint segments was filled with a bogus edge.
    let tri = node_segments(&[([0, 0], [5, 5]), ([5, 5], [10, 0]), ([0, 0], [10, 0]), ([5, 0], [5, 5])]);
    assert_eq!(tri.len(), 5);
    let gap = node_segments(&[([0, 0], [1, 0]), ([5, 0], [6, 0])]);
    assert_eq!(gap.len(), 2);
    let x = node_segments(&[([0, 0], [1, 1]), ([0, 1], [1, 0])]);
    assert_eq!(x.len(), 4);
    let half = BigRat::new(BigInt::from_i128(1), BigInt::from_i128(2));
    assert!(x.iter().any(|(u, v)| (u.0 == half && u.1 == half) || (v.0 == half && v.1 == half)));
}

// =========================================================================
// 3. Polygonal clearance egress: monotonicity, pinch detection, c = 0 equivalence
// =========================================================================

/// Two 4 m rooms joined by a corridor of width `w` (mm) centred on y = 2000.
fn dumbbell(w: i64) -> RoomRegion {
    let (lo, hi) = (2000 - w / 2, 2000 - w / 2 + w);
    region(
        &[[0, 0], [4000, 0], [4000, lo], [8000, lo], [8000, 0], [12000, 0], [12000, 4000], [8000, 4000],
          [8000, hi], [4000, hi], [4000, 4000], [0, 4000]],
        &[],
    )
}

#[test]
fn corridor_pinch_narrower_than_two_clearances_is_unreachable() {
    let src = [[11000, 3000]];
    let exit = [[1000, 1000]];
    assert!(shortest_egress_clearance(&dumbbell(500), &src, &exit, 305).unwrap().distances_m[0].is_none());
    assert!(shortest_egress_clearance(&dumbbell(609), &src, &exit, 305).unwrap().distances_m[0].is_none());
    // exactly 2c: closed free space keeps the centreline
    assert!(shortest_egress_clearance(&dumbbell(610), &src, &exit, 305).unwrap().distances_m[0].is_some());
    assert!(shortest_egress_clearance(&dumbbell(700), &src, &exit, 305).unwrap().distances_m[0].is_some());
    // at zero clearance even the 500 mm corridor is open
    assert!(shortest_egress_clearance(&dumbbell(500), &src, &exit, 0).unwrap().distances_m[0].is_some());
}

#[test]
fn clearance_distances_are_monotone_and_zero_case_matches_l03() {
    let hole: &[[i64; 2]] = &[[4000, 3000], [6000, 3000], [6000, 7000], [4000, 7000]];
    let reg = region(&[[0, 0], [10000, 0], [10000, 10000], [0, 10000]], &[hole]);
    let sources = [[1000, 5000], [9000, 9000], [5000, 9000], [7000, 1500], [3000, 2000]];
    let exits = [[9000, 5000]];
    let d0 = shortest_egress_clearance(&reg, &sources, &exits, 0).unwrap();
    let l03 = shortest_egress(&reg, &sources, &exits).unwrap();
    for (a, b) in d0.distances_m.iter().zip(l03.distances_m.iter()) {
        close(a.unwrap(), b.unwrap(), 1e-12);
    }
    let mut prev = d0.distances_m.clone();
    for c in [100, 305, 600, 900] {
        let dc = shortest_egress_clearance(&reg, &sources, &exits, c).unwrap();
        for (i, (a, b)) in dc.distances_m.iter().zip(prev.iter()).enumerate() {
            if let (Some(a), Some(b)) = (a, b) {
                assert!(*a >= *b - dc.eps_bound_m, "c={c} source {i}: {a} < {b}");
            }
        }
        prev = dc.distances_m;
    }
    // the 305 mm path around the 2 m-wide hole is strictly longer than the 0 mm one
    let d305 = shortest_egress_clearance(&reg, &sources, &exits, 305).unwrap();
    assert!(d305.distances_m[0].unwrap() > d0.distances_m[0].unwrap() + 0.1);
}

// =========================================================================
// 4. Building egress: doors, virtual portals, stairs, waypoints, pinched doors
// =========================================================================

fn path_len_and_check(out: &V, eg: &V) -> Vec<(String, f64, f64)> {
    // returns (room, travel_m, recomputed path length) and checks every same-storey leg is visible
    // (at zero clearance) inside some room of that storey
    let mut res = Vec::new();
    let stairs = eg["stairs"].as_array().unwrap();
    for r in eg["rooms"].as_array().unwrap() {
        let path = r["path"].as_array().unwrap();
        if path.is_empty() {
            continue;
        }
        let mut len = 0.0;
        for w in path.windows(2) {
            let (s0, s1) = (w[0][0].as_str().unwrap(), w[1][0].as_str().unwrap());
            let p = [(w[0][1].as_f64().unwrap() * 2.0) as i64, (w[0][2].as_f64().unwrap() * 2.0) as i64];
            let q = [(w[1][1].as_f64().unwrap() * 2.0) as i64, (w[1][2].as_f64().unwrap() * 2.0) as i64];
            if s0 != s1 {
                // storey change == one stair; add its declared nosing length
                let st = stairs
                    .iter()
                    .find(|st| {
                        let rooms: Vec<&str> = st["rooms"].as_array().unwrap().iter().map(|x| x.as_str().unwrap()).collect();
                        let storeys: Vec<String> = rooms
                            .iter()
                            .map(|rid| eg["rooms"].as_array().unwrap().iter().find(|x| x["room"] == *rid).unwrap()["storey"].as_str().unwrap().to_string())
                            .collect();
                        storeys.contains(&s0.to_string()) && storeys.contains(&s1.to_string())
                    })
                    .expect("stair for storey change");
                len += st["length_m"].as_f64().unwrap();
                continue;
            }
            len += (((q[0] - p[0]) as f64).powi(2) + ((q[1] - p[1]) as f64).powi(2)).sqrt() / 2000.0;
            let storey = out["storeys"].as_array().unwrap().iter().find(|s| s["id"] == s0).unwrap();
            let _ = storey;
            let ok = out["__regions"][s0].as_array().unwrap().iter().any(|reg| {
                let outer: Vec<[i64; 2]> = reg[0].as_array().unwrap().iter().map(|v| [v[0].as_i64().unwrap() * 2, v[1].as_i64().unwrap() * 2]).collect();
                let holes: Vec<Vec<[i64; 2]>> = reg[1]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|h| h.as_array().unwrap().iter().map(|v| [v[0].as_i64().unwrap() * 2, v[1].as_i64().unwrap() * 2]).collect())
                    .collect();
                segment_visible(&outer, &holes, p, q)
            });
            assert!(ok, "leg {p:?}->{q:?} on {s0} not inside any room");
        }
        res.push((r["room"].as_str().unwrap().to_string(), r["travel_m"].as_f64().unwrap_or(f64::NAN), len));
    }
    res
}

/// Attach storey room geometry (resolved vertex coordinates) for the path checker.
fn with_regions(doc: &V, mut out: V) -> V {
    let mut m = serde_json::Map::new();
    for s in doc["storeys"].as_array().unwrap() {
        let regs: Vec<V> = s["rooms"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| {
                let res = |k: &V| doc["vertices"][k.as_str().unwrap()].clone();
                let outer: Vec<V> = r["loop"].as_array().unwrap().iter().map(res).collect();
                let holes: Vec<V> = r["holes"]
                    .as_array()
                    .map(|hs| hs.iter().map(|h| V::Array(h["loop"].as_array().unwrap().iter().map(res).collect())).collect())
                    .unwrap_or_default();
                json!([outer, holes])
            })
            .collect();
        m.insert(s["id"].as_str().unwrap().to_string(), V::Array(regs));
    }
    out["__regions"] = V::Object(m);
    out
}

#[test]
fn building_egress_paths_are_valid_on_tower_and_atrium() {
    for fx in [include_str!("../fixtures/courtyard_tower.json"), include_str!("../fixtures/atrium_ring.json")] {
        let doc: V = serde_json::from_str(fx).unwrap();
        for c in [0, 305] {
            let mut d = doc.clone();
            d["egress"] = json!({"clearance_mm": c});
            let out = with_regions(&d, compile(&d, false).unwrap());
            let eg = out["building_egress"].clone();
            assert_eq!(eg["unreachable_rooms"], json!([]), "c={c} {eg}");
            let eps = eg["eps_bound_m"].as_f64().unwrap();
            for (room, travel, len) in path_len_and_check(&out, &eg) {
                assert!((travel - len).abs() <= eps + 1e-9, "{room} c={c}: travel {travel} vs path {len}");
            }
            let max = eg["max_building_travel_m"].as_f64().unwrap();
            let max_rooms = eg["rooms"].as_array().unwrap().iter().filter_map(|r| r["travel_m"].as_f64()).fold(0.0, f64::max);
            assert_eq!(max, max_rooms);
        }
    }
}

#[test]
fn building_egress_explicit_sources_are_monotone_in_clearance() {
    let doc: V = serde_json::from_str(include_str!("../fixtures/atrium_ring.json")).unwrap();
    let run = |c: i64| {
        let mut d = doc.clone();
        d["egress"] = json!({"clearance_mm": c});
        compile(&d, false).unwrap()["building_egress"].clone()
    };
    let (e0, e305) = (run(0), run(305));
    let eps = e305["eps_bound_m"].as_f64().unwrap();
    let mut compared = 0;
    for (r0, r1) in e0["rooms"].as_array().unwrap().iter().zip(e305["rooms"].as_array().unwrap()) {
        assert_eq!(r0["room"], r1["room"]);
        if doc["storeys"].as_array().unwrap().iter().flat_map(|s| s["rooms"].as_array().unwrap()).any(|r| r["id"] == r0["room"] && r["egress_sources"].is_array()) {
            for (s0, s1) in r0["sources"].as_array().unwrap().iter().zip(r1["sources"].as_array().unwrap()) {
                assert_eq!(s0["at"], s1["at"]);
                let (a, b) = (s0["travel_m"].as_f64().unwrap(), s1["travel_m"].as_f64().unwrap());
                assert!(b >= a - eps, "{} {}: 305mm {b} < 0mm {a}", r0["room"], s0["at"]);
                compared += 1;
            }
        }
    }
    assert!(compared >= 4);
}

#[test]
fn stair_nosing_default_is_labeled_and_never_the_chord() {
    let doc: V = serde_json::from_str(include_str!("../fixtures/atrium_ring.json")).unwrap();
    let eg = compile(&doc, false).unwrap()["building_egress"].clone();
    let st = eg["stairs"].as_array().unwrap();
    let explicit = st.iter().find(|s| s["id"] == "S_12").unwrap();
    assert_eq!(explicit["nosing_source"], "explicit");
    assert_eq!(explicit["length_m"], 6.1);
    let dflt = st.iter().find(|s| s["id"] == "S_23").unwrap();
    assert!(dflt["nosing_source"].as_str().unwrap().starts_with("default_"));
    // rise 3000 mm -> 17 risers of <=178 mm, 16 treads of 279 mm -> hypot(4464, 3000)
    close(dflt["length_m"].as_f64().unwrap(), (4464.0f64).hypot(3000.0) / 1000.0, 1e-12);
    // entries coincide in plan, so the 3-D chord would be the bare 3.0 m rise
    assert!(dflt["length_m"].as_f64().unwrap() > 3.0 + 1.0);
    // stairs without entries are reported, never silently routed
    let mut d = doc.clone();
    d["stairs"][1].as_object_mut().unwrap().remove("entries");
    let eg2 = compile(&d, false).unwrap()["building_egress"].clone();
    assert_eq!(eg2["stairs_without_entries"], json!(["S_23"]));
    assert_eq!(eg2["unreachable_rooms"], json!(["L3_Roof"]));
}

#[test]
fn narrow_door_is_pinched_at_305_but_open_at_zero() {
    let verts = json!({"a": [0, 0], "b": [5000, 0], "c": [10000, 0], "d": [10000, 4000], "e": [5000, 4000], "f": [0, 4000],
                       "d0": [5000, 1700], "d1": [5000, 2300], "x0": [1000, 0], "x1": [2000, 0]});
    let mk = |c: i64| {
        let mut d = one_storey(
            json!([{"id": "W", "loop": ["a", "b", "e", "f"]}, {"id": "E", "loop": ["b", "c", "d", "e"], "egress_sources": [[9000, 3000]]}]),
            json!([{"id": "DX", "a": "x0", "b": "x1", "height": 2100, "rooms": ["W", "OUT"]},
                   {"id": "DN", "a": "d0", "b": "d1", "height": 2100, "rooms": ["W", "E"]}]),
            verts.clone(),
        );
        d["egress"] = json!({"clearance_mm": c});
        compile(&d, false).unwrap()["building_egress"].clone()
    };
    let e305 = mk(305);
    assert_eq!(e305["pinched_portals"], json!([{"portal": "DN", "virtual": false}]));
    assert_eq!(e305["unreachable_rooms"], json!(["E"]));
    let e0 = mk(0);
    assert_eq!(e0["unreachable_rooms"], json!([]));
    // E -> door midpoint (5000,2000) -> exit midpoint (1500,0)
    let want = ((4000.0f64).hypot(1000.0) + (3500.0f64).hypot(2000.0)) / 1000.0;
    close(e0["rooms"][1]["travel_m"].as_f64().unwrap(), want, 1e-12);
}

// =========================================================================
// 5. Global glued multi-storey complex
// =========================================================================

fn gh(doc: &V) -> V {
    compile(doc, false).unwrap()["global_homology"].clone()
}

#[test]
fn global_complex_on_courtyard_tower_and_atrium_ring() {
    let tower: V = serde_json::from_str(include_str!("../fixtures/courtyard_tower.json")).unwrap();
    let t = gh(&tower);
    // L1 is a solid torus per storey, but the L2 slab caps the courtyard: globally contractible
    assert_eq!(t["closed_complex"]["betti"], json!([1, 0, 0, 0]), "{t}");
    assert_eq!(t["closed_complex"]["torsion_free_f2_eq_fp"], true);
    assert_eq!(t["overlay_matches_2lsb_exact"], true);
    assert_eq!(t["interior_solid_components"], 1);
    let c: Vec<i64> = t["cells"].as_array().unwrap().iter().map(|x| x.as_i64().unwrap()).collect();
    assert_eq!(c[0] - c[1] + c[2] - c[3], t["closed_complex"]["euler"].as_i64().unwrap());
    assert!(t["shared_slab_faces"].as_u64().unwrap() > 10);

    let atr: V = serde_json::from_str(include_str!("../fixtures/atrium_ring.json")).unwrap();
    let a = gh(&atr);
    // enclosed atrium void: beta_2 = 1 (a per-storey verifier can never see this)
    assert_eq!(a["closed_complex"]["betti"], json!([1, 0, 1, 0]), "{a}");
    assert_eq!(a["closed_complex"]["euler"], 2);
}

fn stack(storeys: Vec<V>, verts: V) -> V {
    json!({"schema": "building/1", "vertices": verts, "storeys": storeys})
}

fn ring_storey(id: &str, z: i64) -> V {
    json!({"id": id, "z_mm": z, "height_mm": 3000,
           "rooms": [{"id": format!("{id}_R"), "loop": ["a0", "a1", "a2", "a3"], "holes": [{"kind": "courtyard", "loop": ["h0", "h1", "h2", "h3"]}]}]})
}

fn sq_verts() -> V {
    json!({"a0": [0, 0], "a1": [10000, 0], "a2": [10000, 10000], "a3": [0, 10000],
           "h0": [3000, 3000], "h1": [7000, 3000], "h2": [7000, 7000], "h3": [3000, 7000],
           "r0": [5000, -2000], "r1": [13000, 5000], "r2": [5000, 12000], "r3": [-2000, 5000],
           "f0": [20000, 0], "f1": [24000, 0], "f2": [24000, 4000], "f3": [20000, 4000]})
}

#[test]
fn global_complex_multi_storey_ring_keeps_its_loop() {
    let doc = stack(vec![ring_storey("L1", 0), ring_storey("L2", 3000), ring_storey("L3", 6000)], sq_verts());
    let g = gh(&doc);
    assert_eq!(g["closed_complex"]["betti"], json!([1, 1, 0, 0]), "{g}");
    assert_eq!(g["closed_complex"]["euler"], 0);
    assert_eq!(g["interior_solid_components"], 1);
}

#[test]
fn global_complex_glues_rotated_storey_with_rational_overlay() {
    // L2 is a rotated diamond: crossings with L1's square and courtyard are rational points
    let doc = stack(
        vec![
            ring_storey("L1", 0),
            json!({"id": "L2", "z_mm": 3000, "height_mm": 3000, "rooms": [{"id": "D", "loop": ["r0", "r1", "r2", "r3"]}]}),
        ],
        sq_verts(),
    );
    let out = compile(&doc, false).unwrap();
    let g = &out["global_homology"];
    // the diamond covers the courtyard opening -> loop dies; overhangs are soffits, not new topology
    assert_eq!(g["closed_complex"]["betti"], json!([1, 0, 0, 0]), "{g}");
    assert_eq!(g["overlay_matches_2lsb_exact"], true);
    assert_eq!(g["closed_complex"]["torsion_free_f2_eq_fp"], true);
}

#[test]
fn global_complex_separates_disjoint_towers_and_matches_single_storey() {
    let doc = stack(
        vec![json!({"id": "L1", "z_mm": 0, "height_mm": 3000, "rooms": [
            {"id": "A", "loop": ["a0", "a1", "a2", "a3"]}, {"id": "F", "loop": ["f0", "f1", "f2", "f3"]}]})],
        sq_verts(),
    );
    let out = compile(&doc, false).unwrap();
    assert_eq!(out["global_homology"]["closed_complex"]["betti"], json!([2, 0, 0, 0]));
    assert_eq!(out["global_homology"]["closed_complex"]["betti"], out["storeys"][0]["homology"]["closed_complex"]["betti"]);
    assert_eq!(out["global_homology"]["interior_solid_components"], 2);
    // a single ring storey: global == per-storey == solid torus
    let ring = stack(vec![ring_storey("L1", 0)], sq_verts());
    let o2 = compile(&ring, false).unwrap();
    assert_eq!(o2["global_homology"]["closed_complex"]["betti"], json!([1, 1, 0, 0]));
}

// generated from the Shapely-cross-checked Python reference (gen_vectors.py)
const SEG_CASES: &[([i64; 2], [i64; 2], &[[i64; 2]], bool)] = &[
    ([-5, 5], [15, 5], &[[0, 0], [10, 0], [10, 10], [0, 10]], true),
    ([0, 0], [10, 0], &[[0, 0], [10, 0], [10, 10], [0, 10]], false),
    ([-5, 0], [15, 0], &[[0, 0], [10, 0], [10, 10], [0, 10]], false),
    ([-5, 5], [5, -5], &[[0, 0], [10, 0], [10, 10], [0, 10]], false),
    ([5, 5], [5, 5], &[[0, 0], [10, 0], [10, 10], [0, 10]], true),
    ([0, 5], [0, 5], &[[0, 0], [10, 0], [10, 10], [0, 10]], false),
    ([0, 5], [1, 5], &[[0, 0], [10, 0], [10, 10], [0, 10]], true),
    ([10, 10], [20, 20], &[[0, 0], [10, 0], [10, 10], [0, 10]], false),
    ([-1, 11], [11, -1], &[[0, 0], [10, 0], [10, 10], [0, 10]], true),
    ([500000, 500000], [600000, 400000], &[[0, 0], [1000000, 0], [0, 1000000]], false),
    ([499999, 500000], [499999, 500000], &[[0, 0], [1000000, 0], [0, 1000000]], true),
    ([-1, 1000001], [1000001, -1], &[[0, 0], [1000000, 0], [0, 1000000]], false),
    ([-2, 1000001], [1000001, -2], &[[0, 0], [1000000, 0], [0, 1000000]], true),
    ([2, 19], [2, 19], &[[-13, -20], [-5, -19], [10, 19], [2, 19], [-15, 17], [-19, -19]], false),
    ([-5, -8], [-16, -1], &[[17, -18], [14, 9], [-3, 15], [-16, 18], [-16, -1], [-5, -16]], true),
    ([-4, -6], [-4, 4], &[[-4, -6], [1, -4], [5, 1], [-5, 3], [-5, 2]], true),
    ([10, -18], [8, 13], &[[-3, -18], [11, 1], [-18, 16], [-18, 6]], true),
    ([-11, 0], [-16, -15], &[[2, -14], [13, -14], [11, 4], [-10, 17], [-9, 6], [-3, -13]], false),
    ([-3, -5], [-3, -5], &[[6, -6], [5, -1], [-5, 6], [-6, -2], [-2, -5]], false),
    ([-6, -1], [6, -1], &[[2, -4], [6, -1], [1, 6], [-4, 3], [-6, -1]], true),
    ([0, 5], [4, 0], &[[-4, -6], [-3, -6], [2, -5], [6, -4], [4, 4], [-5, 6], [-6, 4]], true),
    ([202683, -661473], [202683, -661473], &[[876096, -582456], [859023, 217026], [-705240, 702945], [-354079, -316950]], false),
    ([865517, 531927], [-60066, 417870], &[[-254251, -894866], [-64624, -789902], [729250, 128655], [-166992, 850094], [-746224, 107066]], true),
    ([-2, 3], [-1, 6], &[[4, -6], [4, 1], [1, 6], [-2, 3], [-3, -4]], false),
    ([-4, 3], [2, -1], &[[3, -3], [6, 6], [-4, 3], [-2, -2]], true),
    ([0, 13], [12, -16], &[[-12, -19], [5, -18], [17, 15], [13, 17], [-18, -7]], true),
    ([12, -15], [12, -15], &[[12, -15], [11, 17], [-19, 17], [-6, -10]], false),
    ([6, -18], [6, -18], &[[6, -18], [18, 8], [18, 19], [14, 19], [-18, 3]], false),
    ([-17, -19], [-17, -19], &[[-17, -19], [8, -15], [17, 3], [-2, 7], [-19, 2]], false),
    ([-141775, 353593], [-141775, 353593], &[[658647, -796172], [628879, -120296], [358030, 81567], [-141775, 353593], [-365796, 465762], [-622127, 514036], [-603348, 152467]], false),
    ([-10, -20], [-8, 8], &[[18, -18], [16, 17], [-13, 14], [-9, 0], [-3, -9]], true),
    ([618774, 631779], [618774, 631779], &[[-534579, -157897], [655608, 329682], [806074, 876410], [108953, 836596]], true),
    ([17, -12], [10, 9], &[[-5, -16], [11, -14], [17, -12], [14, 15], [-2, 13], [-14, 10], [-12, -4]], true),
    ([13, -14], [-17, -4], &[[-4, -19], [13, -14], [18, 1], [14, 9], [-9, 4], [-15, -16]], true),
    ([-8, 19], [6, 12], &[[16, -10], [19, -5], [18, 18], [-20, -2]], false),
    ([-412291, 308601], [846869, -299789], &[[-38394, -569427], [846869, -299789], [-336373, 798577], [-569062, -556251]], true),
    ([552263, -265141], [552263, -265141], &[[604584, -767705], [596778, 118065], [-51979, 735579], [-387457, 833018], [-751491, 812108], [-754909, 606179]], true),
    ([-703324, 124446], [-619914, -340005], &[[206324, -612800], [870341, 150809], [793302, 714996], [-845229, 777055], [-765272, -265112], [-521282, -600520]], true),
    ([-324989, -596184], [-324989, -596184], &[[681149, -759877], [-340795, 831318], [-572486, 810860], [-761736, 760920], [-238410, -548710]], false),
    ([5, 4], [0, 1], &[[-6, -6], [4, -6], [5, 4], [-3, 4]], true),
    ([-5, 5], [-18, 7], &[[-19, -19], [11, -1], [17, 13], [16, 16], [10, 17], [-5, 17], [-13, 8]], true),
    ([-6, -4], [-6, -4], &[[0, -4], [6, -4], [5, 6], [-5, 6], [-5, 2]], false),
    ([-2, -3], [-6, 5], &[[-6, -6], [6, -2], [5, 2], [-6, 5]], true),
    ([7, 1], [7, 1], &[[-9, -18], [18, -7], [18, 11], [0, 20], [-1, 20], [-19, 7], [-20, -2]], true),
    ([585032, 361610], [-68702, -711717], &[[-516895, -48870], [780540, -43701], [585032, 361610], [-820284, 480775]], true),
    ([715225, -739889], [715225, -739889], &[[715225, -739889], [622760, 849036], [437081, 894333], [-350376, 878521], [-748029, 445482], [175568, -637009]], false),
    ([3, -6], [-5, 6], &[[-6, -2], [0, -2], [4, 1], [6, 3], [-5, 6]], true),
    ([-2, 2], [-2, 2], &[[-5, -6], [6, -2], [2, 6], [-2, 2], [-6, -5]], false),
    ([5, -5], [5, -5], &[[5, -5], [5, -4], [-1, 5], [-4, 1], [-6, -4]], false),
    ([304778, -419208], [304778, -419208], &[[236052, -551977], [755208, 674885], [-144875, 859089], [-727582, 155159], [-862400, -18202], [-239665, -497392]], false),
    ([-3, -4], [-3, -4], &[[-12, -4], [-3, -4], [19, -1], [16, 4], [12, 10], [-1, 16], [-12, 4]], false),
    ([-2, 0], [-2, 0], &[[20, -20], [10, 4], [-8, 19], [-17, 2], [-17, -4], [12, -18]], true),
    ([827304, -43152], [-491103, 755159], &[[-238751, -701210], [424836, 392439], [-491103, 755159], [-782119, 366105]], true),
    ([9, 17], [15, 8], &[[-9, -17], [20, -12], [16, 2], [9, 17], [4, 16], [-8, 12]], false),
    ([-555878, 196337], [-353889, 692968], &[[-373796, -530298], [827181, 274682], [663722, 799595], [-353889, 692968], [-552298, 610731], [-640233, 411560]], true),
    ([2, 0], [2, 0], &[[3, -5], [6, -3], [0, 3], [-2, -1], [-3, -4]], true),
    ([-12, 0], [-12, 0], &[[-19, -15], [5, -14], [10, 3], [-10, 18], [-14, 15]], true),
    ([-10, -9], [-19, -18], &[[-17, -7], [8, -6], [20, 3], [-1, 20], [-16, 0]], false),
    ([-613947, -75151], [-281724, 432187], &[[17161, -730090], [809111, -678260], [689290, 487270], [-281724, 432187]], false),
    ([-17, -20], [-17, -20], &[[-17, -20], [11, -18], [16, 15], [-19, 20]], false),
];
const OBSTACLE_CASES: &[([i64; 2], [i64; 2], i64, &[[i64; 2]])] = &[
    ([0, 0], [1000, 0], 305, &[[-127, -305], [1127, -305], [1305, -127], [1305, 127], [1127, 305], [-127, 305], [-305, 127], [-305, -127]]),
    ([0, 0], [300, 400], 100, &[[-42, -100], [42, -100], [100, -42], [400, 358], [400, 442], [342, 500], [258, 500], [200, 442], [-100, 42], [-100, -42]]),
    ([0, 0], [0, 0], 10, &[[-5, -10], [5, -10], [10, -5], [10, 5], [5, 10], [-5, 10], [-10, 5], [-10, -5]]),
    ([5, 5], [5, 5], 1, &[[4, 4], [6, 4], [6, 6], [4, 6]]),
    ([-1000000, -1000000], [1000000, 1000000], 305, &[[-1000127, -1000305], [-999873, -1000305], [1000305, 999873], [1000305, 1000127], [1000127, 1000305], [999873, 1000305], [-1000305, -999873], [-1000305, -1000127]]),
    ([0, 0], [100, 1], 50, &[[-21, -50], [21, -50], [121, -49], [150, -20], [150, 22], [121, 51], [79, 51], [-21, 50], [-50, 21], [-50, -21]]),
    ([1234, -77], [-4000, 2500], 914, &[[855, -991], [1613, -991], [2148, -456], [2148, 302], [1613, 837], [-3621, 3414], [-4379, 3414], [-4914, 2879], [-4914, 2121], [-4379, 1586]]),
];
