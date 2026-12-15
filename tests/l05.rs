//! Strata L0.5 adversarial suite: multi-portal open-plan crossings, the dense worst-case source
//! sampler, scene buffers, boundary-loop extraction and the building-aware issue gate.

use serde_json::{json, Value as V};
use strata_kernel::arrangement::RPt;
use strata_kernel::egress::{clearance_octagon, offset_edge_samples, portal_anchors};
use strata_kernel::num::{on_seg128, BigRat};
use strata_kernel::scene::boundary_loops;
use strata_kernel::{compile, diff};

fn close(a: f64, b: f64, tol: f64) {
    assert!((a - b).abs() <= tol, "got {a} vs expected {b} (diff {})", (a - b).abs());
}

fn ring3() -> V {
    serde_json::from_str(include_str!("../fixtures/three_storey_ring.json")).unwrap()
}

fn egress(doc: &V, e: V) -> V {
    let mut d = doc.clone();
    d["egress"] = e;
    let out = compile(&d, false).unwrap();
    out["building_egress"].clone()
}

// =========================================================================
// 1. Portal anchors (Nanbeige P1a, re-derived for clearance monotonicity)
// =========================================================================

#[test]
fn portal_anchors_include_midpoint_stay_on_segment_and_respect_inset() {
    // 2x-scaled door [0,0]-[4000,0]: midpoint (2000, 0) always present, grid every 500
    let a = portal_anchors([0, 0], [4000, 0], 0, 500);
    assert_eq!(a, vec![[0, 0], [500, 0], [1000, 0], [1500, 0], [2000, 0], [2500, 0], [3000, 0], [3500, 0], [4000, 0]]);
    // inset 610 drops the grid points closer than 610 to either end, keeps the rest unchanged
    assert_eq!(portal_anchors([0, 0], [4000, 0], 610, 500), vec![[1000, 0], [1500, 0], [2000, 0], [2500, 0], [3000, 0]]);
    // step 0 = L0.4 midpoint only; pinched when the opening is narrower than 2 * inset
    assert_eq!(portal_anchors([0, 0], [4000, 0], 0, 0), vec![[2000, 0]]);
    assert!(portal_anchors([0, 0], [1200, 0], 610, 100).is_empty());
    assert_eq!(portal_anchors([0, 0], [1220, 0], 610, 100), vec![[610, 0]]);
    // diagonal (u = (-1, 7) per lattice step): exact lattice points on the segment
    let (p, q) = ([24000, 4000], [22000, 18000]);
    let d = portal_anchors(p, q, 610, 1000);
    assert!(d.contains(&[23000, 11000]), "{d:?}");
    for x in &d {
        assert!(on_seg128(p, q, *x));
        let (d0, d1) = ((x[0] - p[0]).pow(2) + (x[1] - p[1]).pow(2), (x[0] - q[0]).pow(2) + (x[1] - q[1]).pow(2));
        assert!(d0 >= 610 * 610 && d1 >= 610 * 610);
    }
    // the grid is capped at ~64 intervals however small the step
    assert!(portal_anchors([0, 0], [2_000_000, 0], 0, 1).len() <= 66);
}

#[test]
fn portal_anchors_at_clearance_are_a_subset_of_zero_clearance_anchors() {
    // deterministic pseudo-random sweep (LCG): the monotonicity argument d(c) >= d(0) needs every
    // crossing point used at clearance c to exist at clearance 0 as well
    let mut s: u64 = 0x5eed;
    let mut next = |m: i64| -> i64 {
        s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((s >> 33) as i64).rem_euclid(m)
    };
    for _ in 0..3000 {
        let a = [next(20001) - 10000, next(20001) - 10000];
        let b = [a[0] + 2 * (next(4001) - 2000), a[1] + 2 * (next(4001) - 2000)];
        if a == b {
            continue;
        }
        let step = 2 * (1 + next(1500));
        let base = portal_anchors(a, b, 0, step);
        let mid = [(a[0] + b[0]) / 2, (a[1] + b[1]) / 2];
        assert!(base.contains(&mid), "{a:?} {b:?} {step}");
        for c in [100, 305, 610, 914] {
            let sub = portal_anchors(a, b, 2 * c, step);
            assert!(sub.iter().all(|x| base.contains(x)), "{a:?} {b:?} c={c} step={step}");
        }
    }
}

// =========================================================================
// 2. Offset edge samples (Nanbeige P1b, audited: the swarm leader's dedup compared a tuple to a list)
// =========================================================================

#[test]
fn offset_edge_samples_match_the_exact_python_reference() {
    // axis-aligned walls are offset by exactly c for any kernel: exact reference vectors still hold
    let cases: &[([i64; 2], [i64; 2], i64, i64, &[[i64; 2]])] = &[
        ([0, 0], [1000, 0], 305, 500, &[[0, 305], [500, 305], [1000, 305]]),
        ([4000, 3000], [4000, 7000], 305, 2000, &[[3695, 3000], [3695, 5000], [3695, 7000]]),
        ([-1000, -1000], [-3000, -1000], 305, 1000, &[[-1000, -1305], [-2000, -1305], [-3000, -1305]]),
    ];
    for (u, v, c, sp, want) in cases {
        assert_eq!(offset_edge_samples(*u, *v, *c, *sp), want.to_vec(), "{u:?}->{v:?} c={c}");
    }
    // off-axis walls (L0.9: 16-gon kernel, so the L0.5 octagon vectors changed): every sample is the lattice
    // corner just past the support line n.p = n.u + h_K(n), consecutive duplicates are removed (the swarm bug),
    // and there are at most ceil(|uv| / spacing) + 1 samples
    for (u, v, c, sp) in [
        ([0i64, 0i64], [3000i64, 1000i64], 305i64, 400i64),
        ([0, 0], [1, 3], 5, 1),
        ([0, 0], [1000, 2000], 305, 10000),
        ([26, 1776], [577, 2946], 914, 2),
        ([-1006, 2990], [2325, 2206], 305, 1),
    ] {
        let n = (-(v[1] - u[1]) as i128, (v[0] - u[0]) as i128);
        let h = clearance_octagon(c).iter().map(|k| n.0 * k[0] as i128 + n.1 * k[1] as i128).max().unwrap();
        let rhs = n.0 * u[0] as i128 + n.1 * u[1] as i128 + h;
        let r = offset_edge_samples(u, v, c, sp);
        assert!(r.windows(2).all(|w| w[0] != w[1]));
        let len = (((v[0] - u[0]) as f64).powi(2) + ((v[1] - u[1]) as f64).powi(2)).sqrt();
        assert!(!r.is_empty() && r.len() <= (len / sp as f64).ceil() as usize + 1, "{u:?}->{v:?}: {}", r.len());
        for p in &r {
            let val = n.0 * p[0] as i128 + n.1 * p[1] as i128;
            assert!(val >= rhs && val < rhs + n.0.abs() + n.1.abs(), "{u:?}->{v:?} c={c} {p:?}");
        }
    }
}

// =========================================================================
// 3. Boundary loops (Nanbeige P2: every swarm draft failed; re-derived and tested here)
// =========================================================================

fn rp(pts: &[(i64, i64)]) -> Vec<RPt> {
    pts.iter().map(|&(x, y)| (BigRat::from_i128(x as i128), BigRat::from_i128(y as i128))).collect()
}

#[test]
fn boundary_loops_split_touching_components_and_keep_pinched_regions_whole() {
    // annulus from four trapezoids: outer CCW + inner CW
    let v = rp(&[(0, 0), (3, 0), (3, 3), (0, 3), (1, 1), (2, 1), (2, 2), (1, 2)]);
    let f = vec![vec![0, 1, 5, 4], vec![1, 2, 6, 5], vec![2, 3, 7, 6], vec![3, 0, 4, 7]];
    assert_eq!(boundary_loops(&v, &f).unwrap(), vec![vec![0, 1, 2, 3], vec![4, 7, 6, 5]]);
    // two squares touching at a corner: two loops
    let v = rp(&[(0, 0), (1, 0), (1, 1), (0, 1), (2, 1), (2, 2), (1, 2)]);
    let f = vec![vec![0, 1, 2, 3], vec![2, 4, 5, 6]];
    assert_eq!(boundary_loops(&v, &f).unwrap(), vec![vec![0, 1, 2, 3], vec![2, 4, 5, 6]]);
    // a notch whose tip touches the outer boundary: ONE weakly simple loop through vertex 2 twice
    let v = rp(&[(0, 0), (4, 0), (2, 0), (4, 4), (0, 4), (1, 2), (3, 2)]);
    let f = vec![vec![0, 2, 5], vec![2, 1, 6], vec![1, 3, 6], vec![3, 4, 5, 6], vec![4, 0, 5]];
    assert_eq!(boundary_loops(&v, &f).unwrap(), vec![vec![0, 2, 5, 6, 2, 1, 3, 4]]);
    // two holes touching at an interior vertex: one CW loop through it twice
    let v: Vec<RPt> = rp(&(0..25).map(|k| (k / 5, k % 5)).collect::<Vec<_>>());
    let mut f = Vec::new();
    for i in 0..4 {
        for j in 0..4 {
            if [(1, 1), (2, 2)].contains(&(i, j)) {
                continue;
            }
            let a = i * 5 + j;
            f.push(vec![a, a + 5, a + 6, a + 1]);
        }
    }
    assert_eq!(
        boundary_loops(&v, &f).unwrap(),
        vec![vec![0, 5, 10, 15, 20, 21, 22, 23, 24, 19, 14, 9, 4, 3, 2, 1], vec![6, 7, 12, 13, 18, 17, 12, 11]]
    );
    // the same directed edge twice is not a tiling
    let v = rp(&[(0, 0), (1, 0), (1, 1), (0, 1)]);
    assert_eq!(boundary_loops(&v, &[vec![0, 1, 2, 3], vec![0, 1, 2]]).unwrap_err(), "NON_MANIFOLD");
}

// =========================================================================
// 4. Multi-portal open-plan egress + dense worst-case sampler + clearance monotonicity
// =========================================================================

#[test]
fn multi_portal_travel_never_exceeds_midpoint_only_and_strictly_improves_open_plan() {
    let doc = ring3();
    let mut strict = 0;
    for c in [0, 305] {
        let mid = egress(&doc, json!({"clearance_mm": c, "portal_spacing_mm": 0}));
        let multi = egress(&doc, json!({"clearance_mm": c}));
        assert_eq!(multi["portal_spacing_mm"], 500);
        assert!(multi["portal_anchors"].as_u64().unwrap() > mid["portal_anchors"].as_u64().unwrap());
        let eps = multi["eps_bound_m"].as_f64().unwrap().max(mid["eps_bound_m"].as_f64().unwrap());
        for (r0, r1) in mid["rooms"].as_array().unwrap().iter().zip(multi["rooms"].as_array().unwrap()) {
            let (t0, t1) = (r0["travel_m"].as_f64().unwrap(), r1["travel_m"].as_f64().unwrap());
            assert!(t1 <= t0 + eps, "c={c} {}: {t1} > {t0}", r0["room"]);
            if t1 < t0 - 0.1 {
                strict += 1;
            }
        }
    }
    // the 8 m open-plan South/East boundary is crossed off-centre by at least one worst path
    assert!(strict >= 1, "no room gained from multi-portal crossing");
}

fn wide_hole(c: i64, sampler: &str) -> V {
    let doc = json!({"schema": "building/1",
        "vertices": {"a": [0, 0], "b": [10000, 0], "c": [10000, 10000], "d": [0, 10000],
                     "h0": [1000, 4000], "h1": [9000, 4000], "h2": [9000, 6000], "h3": [1000, 6000],
                     "x0": [4500, 0], "x1": [5500, 0]},
        "storeys": [{"id": "L1", "z_mm": 0, "height_mm": 3000,
            "rooms": [{"id": "R", "loop": ["a", "b", "c", "d"], "holes": [{"kind": "courtyard", "loop": ["h0", "h1", "h2", "h3"]}]}],
            "doors": [{"id": "X", "a": "x0", "b": "x1", "height": 2100, "rooms": ["R", "OUT"]}]}]});
    egress(&doc, json!({"clearance_mm": c, "sampler": sampler}))["rooms"][0].clone()
}

#[test]
fn dense_sampler_finds_the_far_wall_behind_a_wide_hole() {
    // exit at (5000, 0); the hole spans x in [1000, 9000]: the farthest point is the far wall's
    // midpoint, reached around either hole end: 2 * hypot(4000, 4000) + 2000 mm
    let analytic = (2.0 * 4000.0 * 2f64.sqrt() + 2000.0) / 1000.0;
    let r = wide_hole(0, "holes");
    assert_eq!(r["sampler"], "dense");
    close(r["travel_m"].as_f64().unwrap(), analytic, 1e-12);
    assert_eq!(r["worst_source"], json!([5000.0, 10000.0]));
    let corners = wide_hole(0, "corners");
    assert_eq!(corners["sampler"], "corners");
    let weak = corners["travel_m"].as_f64().unwrap();
    assert_eq!(r["listed_travel_m"].as_f64().unwrap(), weak);
    assert!(weak < analytic - 1.5, "L0.4 corner bound {weak} should be weak here");
    // path is a valid polyline ending at the exit midpoint with length == travel
    let path = r["path"].as_array().unwrap();
    assert_eq!(path.last().unwrap(), &json!(["L1", 5000.0, 0.0]));
    let len: f64 = path
        .windows(2)
        .map(|w| (w[1][1].as_f64().unwrap() - w[0][1].as_f64().unwrap()).hypot(w[1][2].as_f64().unwrap() - w[0][2].as_f64().unwrap()))
        .sum::<f64>()
        / 1000.0;
    close(len, analytic, 1e-9);
    // at 305 mm the dense worst case is still behind the hole and beats every clear corner
    let r305 = wide_hole(305, "holes");
    let (t305, l305) = (r305["travel_m"].as_f64().unwrap(), r305["listed_travel_m"].as_f64().unwrap());
    assert!(t305 > l305 + 1.0, "{t305} vs corners {l305}");
    assert!(r305["dense_samples"].as_u64().unwrap() > 300);
    assert_eq!(r305["dense_unreachable"], 0);
}

#[test]
fn travel_is_monotone_in_clearance_for_every_fixed_point() {
    // fixed point sets: the explicit sources of the ring fixture plus the 305 mm dense worst points
    // re-fed as explicit sources; d(305) >= d(0) must hold point by point
    let mut doc = ring3();
    let e305 = egress(&doc, json!({"clearance_mm": 305}));
    let worst: Vec<(String, V)> = e305["rooms"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| (r["room"].as_str().unwrap().to_string(), r["worst_source"].clone()))
        .collect();
    for s in doc["storeys"].as_array_mut().unwrap() {
        for r in s["rooms"].as_array_mut().unwrap() {
            let id = r["id"].as_str().unwrap().to_string();
            let w = &worst.iter().find(|x| x.0 == id).unwrap().1;
            let p = [w[0].as_f64().unwrap().round() as i64, w[1].as_f64().unwrap().round() as i64];
            let mut srcs: Vec<V> = r["egress_sources"].as_array().cloned().unwrap_or_default();
            srcs.push(json!(p));
            r["egress_sources"] = json!(srcs);
        }
    }
    let (e0, e1) = (egress(&doc, json!({"clearance_mm": 0})), egress(&doc, json!({"clearance_mm": 305})));
    let eps = e1["eps_bound_m"].as_f64().unwrap();
    let mut n = 0;
    for (r0, r1) in e0["rooms"].as_array().unwrap().iter().zip(e1["rooms"].as_array().unwrap()) {
        for (s0, s1) in r0["sources"].as_array().unwrap().iter().zip(r1["sources"].as_array().unwrap()) {
            assert_eq!(s0["at"], s1["at"]);
            if let (Some(a), Some(b)) = (s0["travel_m"].as_f64(), s1["travel_m"].as_f64()) {
                assert!(b >= a - eps, "{} {}: d305 {b} < d0 {a}", r0["room"], s0["at"]);
                n += 1;
            }
        }
    }
    assert!(n >= 10, "compared {n}");
}

// =========================================================================
// 5. Scene buffers
// =========================================================================

fn tri_area_mm2(t: &[f64]) -> f64 {
    t.chunks(6).map(|c| ((c[2] - c[0]) * (c[5] - c[1]) - (c[4] - c[0]) * (c[3] - c[1])) / 2.0).sum()
}

#[test]
fn building_scene_is_exact_complete_and_opt_in() {
    for fx in [include_str!("../fixtures/courtyard_tower.json"), include_str!("../fixtures/three_storey_ring.json"), include_str!("../fixtures/atrium_ring.json")] {
        let mut doc: V = serde_json::from_str(fx).unwrap();
        let plain = compile(&doc, false).unwrap();
        assert!(plain.get("scene").is_none(), "scene must be opt-in");
        doc["scene"] = json!(true);
        let out = compile(&doc, false).unwrap();
        // the scene flag adds a key and changes nothing else
        let mut stripped = out.clone();
        stripped.as_object_mut().unwrap().remove("scene");
        assert_eq!(stripped, plain);
        let sc = &out["scene"];
        assert_eq!(sc["schema"], "strata.scene/1");
        for (st, sto) in sc["storeys"].as_array().unwrap().iter().zip(out["storeys"].as_array().unwrap()) {
            for (r, ro) in st["rooms"].as_array().unwrap().iter().zip(sto["rooms"].as_array().unwrap()) {
                let fl: Vec<f64> = r["floor_tris"].as_array().unwrap().iter().map(|x| x.as_f64().unwrap()).collect();
                assert!(fl.chunks(6).all(|c| (c[2] - c[0]) * (c[5] - c[1]) - (c[4] - c[0]) * (c[3] - c[1]) > 0.0), "CCW");
                close(tri_area_mm2(&fl) / 1e6, ro["area"].as_f64().unwrap(), 1e-9);
                assert_eq!(r["ceiling_tris"].as_array().unwrap().len(), fl.len() / 2 * 3);
            }
            assert!(!st["walls"].as_array().unwrap().is_empty());
        }
        // slab pieces reproduce the exact 2LSB interface areas (BigRat strings, bit for bit)
        for (sl, ex) in sc["slabs"].as_array().unwrap().iter().zip(out["slabs_2lsb"].as_array().unwrap()) {
            assert_eq!(sl["between"], ex["between"]);
            let want: Vec<(V, V, V)> = ex["interfaces"].as_array().unwrap().iter().map(|i| (i["lower"].clone(), i["upper"].clone(), i["area_mm2_rat"].clone())).collect();
            let mut got: Vec<(V, V, V)> = sl["pieces"].as_array().unwrap().iter().map(|p| (p["lower"].clone(), p["upper"].clone(), p["area_mm2_rat"].clone())).collect();
            got.sort_by(|a, b| (a.0.as_str(), a.1.as_str()).cmp(&(b.0.as_str(), b.1.as_str())));
            let mut want = want;
            want.sort_by(|a, b| (a.0.as_str(), a.1.as_str()).cmp(&(b.0.as_str(), b.1.as_str())));
            assert_eq!(got, want);
            for p in sl["pieces"].as_array().unwrap() {
                let t: Vec<f64> = p["tris"].as_array().unwrap().iter().map(|x| x.as_f64().unwrap()).collect();
                close(tri_area_mm2(&t) / 1e6, p["area_m2"].as_f64().unwrap(), 1e-6);
                assert!(!p["loops"].as_array().unwrap().is_empty());
            }
        }
        // both clearances, with polylines that start at the worst source
        for c in ["0", "305"] {
            let e = &sc["egress"][c];
            assert_eq!(e["clearance_mm"].as_i64().unwrap().to_string(), c);
            for r in e["rooms"].as_array().unwrap() {
                if r["travel_m"].is_number() {
                    assert!(r["polyline"].as_array().unwrap().len() >= 2);
                }
            }
        }
    }
}

#[test]
fn ring_fixture_courtyard_floor_stays_open_and_roof_is_sloped() {
    let mut doc = ring3();
    doc["scene"] = json!(true);
    let out = compile(&doc, false).unwrap();
    let g = &out["global_homology"]["closed_complex"];
    assert_eq!(g["betti"], json!([1, 1, 0, 0]));
    assert_eq!(g["euler"], 0);
    let l3 = &out["scene"]["storeys"][2]["rooms"][0];
    let fl: Vec<f64> = l3["floor_tris"].as_array().unwrap().iter().map(|x| x.as_f64().unwrap()).collect();
    // 24 x 18 m minus the 8 x 6 m courtyard, and no triangle centroid inside the courtyard
    close(tri_area_mm2(&fl) / 1e6, 24.0 * 18.0 - 8.0 * 6.0, 1e-9);
    for c in fl.chunks(6) {
        let (cx, cy) = ((c[0] + c[2] + c[4]) / 3.0, (c[1] + c[3] + c[5]) / 3.0);
        assert!(!(cx > 8000.0 && cx < 16000.0 && cy > 6000.0 && cy < 12000.0), "triangle in courtyard");
    }
    // roof slope 20 mm/m in y: ceiling at y = 18000 is 360 mm above the ceiling at y = 0
    let ce: Vec<f64> = l3["ceiling_tris"].as_array().unwrap().iter().map(|x| x.as_f64().unwrap()).collect();
    for c in ce.chunks(3) {
        close(c[2], 6700.0 + 3000.0 + 20.0 * c[1] / 1000.0, 1e-9);
    }
    for c in ["0", "305"] {
        assert_eq!(out["scene"]["egress"][c]["unreachable_rooms"], json!([]));
    }
}

#[test]
fn prism_and_box_scenes_are_exported() {
    let mut stu: V = serde_json::from_str(include_str!("../fixtures/studio.json")).unwrap();
    stu["scene"] = json!(true);
    let o = compile(&stu, false).unwrap();
    let sc = &o["scene"];
    assert_eq!(sc["kind"], "prism");
    let rooms = sc["storeys"][0]["rooms"].as_array().unwrap();
    for (r, ro) in rooms.iter().zip(o["rooms"].as_array().unwrap()) {
        let fl: Vec<f64> = r["floor_tris"].as_array().unwrap().iter().map(|x| x.as_f64().unwrap()).collect();
        close(tri_area_mm2(&fl) / 1e6, ro["area"].as_f64().unwrap(), 1e-9);
    }
    assert_eq!(sc["storeys"][0]["doors"].as_array().unwrap().len(), 2);
    let mut dup: V = serde_json::from_str(include_str!("../fixtures/duplex.json")).unwrap();
    dup["scene"] = json!(true);
    let o = compile(&dup, false).unwrap();
    assert_eq!(o["scene"]["kind"], "boxes");
    assert_eq!(o["scene"]["rooms"].as_array().unwrap().len(), o["rooms"].as_array().unwrap().len());
    let vol: f64 = o["scene"]["rooms"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|r| r["boxes"].as_array().unwrap().clone())
        .map(|b| (0..3).map(|k| b[k + 3].as_f64().unwrap() - b[k].as_f64().unwrap()).product::<f64>())
        .sum::<f64>();
    let want: f64 = o["rooms"].as_array().unwrap().iter().map(|r| r["volume"].as_f64().unwrap()).sum();
    close(vol / 1e9, want, 1e-6);
}

// =========================================================================
// 6. Building-aware strata.diff/1 issue gate
// =========================================================================

#[test]
fn building_diff_gate_passes_refragmentation_and_blocks_lost_exits_and_host_changes() {
    let base_doc = ring3();
    let base = compile(&base_doc, false).unwrap();
    let rev = |f: &dyn Fn(&mut V)| -> V {
        let mut d = base_doc.clone();
        f(&mut d);
        compile(&d, false).unwrap()
    };
    // T-junction re-fragmentation of the L1 South/West wall: empty diff, gate PASS
    let refrag = rev(&|d| {
        d["vertices"]["t0"] = json!([5000, 6000]);
        d["storeys"][0]["rooms"][0]["loop"] = json!(["o0", "o1", "s2", "t0", "s3"]);
    });
    let g = diff(&base, &refrag).unwrap();
    assert_eq!(g["building"], true);
    assert_eq!(g["issue_gate_blocked"], false, "{g}");
    assert_eq!(g["empty_wall_diff"], true);
    // close both L1 exits: every room loses the exterior
    let closed = rev(&|d| {
        let doors: Vec<V> = d["storeys"][0]["doors"].as_array().unwrap().iter().filter(|x| !x["id"].as_str().unwrap().contains("Exit") && x["id"] != "L1_Entry").cloned().collect();
        d["storeys"][0]["doors"] = json!(doors);
    });
    assert_eq!(closed["building_egress"]["unreachable_rooms"].as_array().unwrap().len(), 9);
    let g = diff(&base, &closed).unwrap();
    assert_eq!(g["issue_gate_blocked"], true);
    assert_eq!(g["blocked_codes"], json!(["LOST_EXTERIOR"]));
    assert_eq!(g["regressions"].as_array().unwrap().len(), 9);
    // close only one exit: routes get longer, gate still PASSes (HOP_INCREASE is advisory)
    let one = rev(&|d| {
        let doors: Vec<V> = d["storeys"][0]["doors"].as_array().unwrap().iter().filter(|x| x["id"] != "L1_NorthExit").cloned().collect();
        d["storeys"][0]["doors"] = json!(doors);
    });
    let g = diff(&base, &one).unwrap();
    assert_eq!(g["issue_gate_blocked"], false);
    assert!(g["regressions"].as_array().unwrap().iter().any(|r| r["code"] == "HOP_INCREASE"));
    // split L2 West with a new partition: the old West/OUT courtyard wall is now Gallery/OUT
    let moved = rev(&|d| {
        d["vertices"]["m0"] = json!([6000, 6000]);
        d["vertices"]["m1"] = json!([6000, 12000]);
        d["vertices"]["gw0"] = json!([6000, 8000]);
        d["vertices"]["gw1"] = json!([6000, 9000]);
        d["storeys"][1]["rooms"][3]["loop"] = json!(["s3", "m0", "m1", "n0"]);
        d["storeys"][1]["rooms"].as_array_mut().unwrap().push(json!({"id": "L2_Gallery", "loop": ["m0", "c0", "c3", "m1"]}));
        d["storeys"][1]["doors"].as_array_mut().unwrap().push(json!({"id": "L2_GW", "a": "gw0", "b": "gw1", "height": 2100, "rooms": ["L2_West", "L2_Gallery"]}));
    });
    // L0.6: the re-hosted courtyard wall is reported exactly but is advisory, because it bounds no
    // exit enclosure (see tests/s3.rs for the enclosure case that still blocks)
    let g = diff(&base, &moved).unwrap();
    assert_eq!(g["issue_gate_blocked"], false);
    assert_eq!(g["blocked_codes"], json!([]));
    assert_eq!(g["advisory_codes"], json!(["HOST_CHANGED"]));
    // the same gate is reachable through compile() for the WASM ABI
    let via = compile(&json!({"schema": "diff/1", "rev_a": base, "rev_b": moved}), false).unwrap();
    assert_eq!(via, g);
    // flat (prism/box) diffs gain blocked_codes too and stay otherwise unchanged
    let stu: V = serde_json::from_str(include_str!("../fixtures/studio.json")).unwrap();
    let s = compile(&stu, false).unwrap();
    assert_eq!(diff(&s, &s).unwrap()["blocked_codes"], json!([]));
}

#[test]
fn door_straddling_a_t_junction_vertex_is_routed_not_rejected() {
    // found by the studio self-test: a collinear vertex inside the L1_Entry span (11000..12600)
    // made L0.4 egress fail with PORTAL_NOT_ON_ROOM_BOUNDARY although the storey compiler accepts
    // the door across both wall fragments; travel must equal the unsplit model exactly
    let base = ring3();
    let mut split = base.clone();
    split["vertices"]["t"] = json!([12000, 0]);
    split["storeys"][0]["rooms"][0]["loop"] = json!(["o0", "t", "o1", "s2", "s3"]);
    for c in [0, 305] {
        let (e0, e1) = (egress(&base, json!({"clearance_mm": c})), egress(&split, json!({"clearance_mm": c})));
        assert_eq!(e1["unreachable_rooms"], json!([]), "c={c}");
        for (a, b) in e0["rooms"].as_array().unwrap().iter().zip(e1["rooms"].as_array().unwrap()) {
            close(a["travel_m"].as_f64().unwrap(), b["travel_m"].as_f64().unwrap(), 1e-9);
        }
    }
    let door = &compile(&split, false).unwrap()["storeys"][0]["doors"][0];
    assert_eq!(door["fragments"].as_array().unwrap().len(), 2);
}

#[test]
fn egress_options_are_validated() {
    let doc = ring3();
    for (e, err) in [
        (json!({"sampler": "everywhere"}), "BAD_SAMPLER"),
        (json!({"portal_spacing_mm": -1}), "BAD_PORTAL_SPACING_MM"),
        (json!({"sample_mm": 10}), "BAD_SAMPLE_MM"),
        (json!({"clearance_mm": 6000}), "BAD_CLEARANCE_MM"),
    ] {
        let mut d = doc.clone();
        d["egress"] = e;
        assert!(compile(&d, false).unwrap_err().contains(err), "{err}");
    }
}
