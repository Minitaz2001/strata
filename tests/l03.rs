//! Strata L0.3 comprehensive verification suite — directly testing every counterexample
//! and mathematical oracle from the Opus 5.5 adversarial audit.

use serde_json::{json, Value as V};
use strata_kernel::egress::{segment_visible, shortest_egress};
use strata_kernel::homology::verify_complex;
use strata_kernel::num::{BigInt, BigRat};
use strata_kernel::slab::{clip_convex_area_exact, compute_2lsb, triangulate_simple_ccw, RoomRegion};
use strata_kernel::{compile, diff};

fn close(a: f64, b: f64, tol: f64) {
    assert!((a - b).abs() < tol, "got {a} vs expected {b} (diff {})", (a - b).abs());
}

// =========================================================================
// 1. Homology (K1 counterexamples: fake pivot, torsion F2!=Fp, spaces)
// =========================================================================

#[test]
fn homology_fake_pivot_and_torsion_gate() {
    let p = 1_000_000_007i32;
    // Opus K1.1 counterexample: entry congruent to 0 mod p must be dropped before pivot selection
    let r = verify_complex(2, &[vec![(0, p), (1, 1)], vec![(0, 1)]], &[], &[], false).unwrap();
    assert_eq!(r.ranks_fp, [2, 0, 0]);
    assert_eq!(r.betti, [0, 0, 0, 0]);

    // Opus K1.3 counterexample: RP^2-style torsion cell [(0, 2)]
    // Rejected by unit-coefficient gate when require_unit=true
    assert!(verify_complex(1, &[vec![]], &[vec![(0, 2)]], &[], true)
        .unwrap_err()
        .contains("NON_UNIT_COEFF"));
    // Rejected by F2 != Fp torsion detector when require_unit=false
    assert!(verify_complex(1, &[vec![]], &[vec![(0, 2)]], &[], false)
        .unwrap_err()
        .contains("TORSION_OR_NONEMBEDDED"));
}

#[test]
fn homology_distinguishes_closed_interior_and_circulation() {
    // Two unit cubes touching ONLY at one corner (1,1,1):
    // closed complex is connected (beta0 = 1), but interior solid has 2 components!
    let mut m: V = serde_json::from_str(include_str!("../fixtures/duplex.json")).unwrap();
    m["virtual"] = json!([]);
    m["doors"] = json!([]);
    m["rooms"] = json!([
        {"id": "r0", "boxes": [[0, 0, 0, 1000, 1000, 1000]], "temp": 20},
        {"id": "r1", "boxes": [[1000, 1000, 1000, 2000, 2000, 2000]], "temp": 20}
    ]);
    let o = compile(&m, false).unwrap();
    assert_eq!(o["homology"]["closed_complex"]["betti"][0], 1);
    assert_eq!(o["homology"]["interior_solid_components"], 2);
    assert_eq!(o["homology"]["circulation_graph"]["rooms_only"]["beta0"], 2);

    // Adjacent cubes: adding a door collapses circulation rooms_only beta0 from 2 -> 1!
    m["rooms"][1]["boxes"] = json!([[1000, 0, 0, 2000, 1000, 1000]]);
    let no_door = compile(&m, false).unwrap();
    assert_eq!(no_door["homology"]["interior_solid_components"], 1);
    assert_eq!(no_door["homology"]["circulation_graph"]["rooms_only"]["beta0"], 2);

    m["doors"] = json!([{"id": "D1", "rooms": ["r0", "r1"], "axis": "x", "at": 1000, "from": 200, "to": 800, "bottom": 0, "top": 900}]);
    let with_door = compile(&m, false).unwrap();
    assert_eq!(with_door["homology"]["circulation_graph"]["rooms_only"]["beta0"], 1);
}

// =========================================================================
// 2. Ear-clipping & Exact BigRat Convex Clipping (K2 & K3 counterexamples)
// =========================================================================

#[test]
fn earclip_rejects_spikes_and_bowties() {
    // Opus K2.1: zero-width spike must be rejected (not silently inflate area!)
    let spike = vec![[0, 0], [10, 0], [10, 10], [5, 10], [5, 15], [5, 10], [0, 10]];
    assert!(triangulate_simple_ccw(&spike).is_err());

    // Opus K2.2: self-intersecting bowtie must be rejected
    let bowtie = vec![[0, 0], [10, 10], [10, 0], [0, 10]];
    assert!(triangulate_simple_ccw(&bowtie).is_err());

    // Valid deep comb polygon succeeds with exact area conservation
    let comb = vec![
        [0, 0], [10, 0], [10, 10], [8, 10], [8, 2], [6, 2],
        [6, 10], [4, 10], [4, 2], [2, 2], [2, 10], [0, 10],
    ];
    let tris = triangulate_simple_ccw(&comb).unwrap();
    let double_area: i128 = tris.iter().map(|t| strata_kernel::num::cross128(t[0], t[1], t[2])).sum();
    assert_eq!(double_area, 136);
    assert!(tris.len() >= 1 && tris.len() <= comb.len() - 2);
}

#[test]
fn convex_clip_handles_cw_rejects_nonconvex_and_exceeds_i128() {
    // Opus K3.1: CW second triangle (Star of David) auto-normalizes and gives exact (12, 1)
    let t1 = vec![[0, 0], [6, 0], [3, 6]];
    let t2_cw = vec![[0, 4], [6, 4], [3, -2]];
    let a = clip_convex_area_exact(&t1, &t2_cw).unwrap();
    assert_eq!(a, BigRat::from_i128(12));

    // Opus K3.2: non-convex clip polygon (L-shape) rejected
    let sq = vec![[0, 0], [10, 0], [10, 10], [0, 10]];
    let lshape = vec![[0, 0], [10, 0], [10, 5], [5, 5], [5, 10], [0, 10]];
    assert!(clip_convex_area_exact(&sq, &lshape)
        .unwrap_err()
        .contains("NON_CONVEX"));

    // Opus K3.3: +/-1e6 mm prime-sloped triangles that overflow i128 rationals -> exact BigRat!
    let big_a = vec![[-999_983, -999_979], [999_961, -999_959], [-123_457, 999_953]];
    let big_b = vec![[-999_931, -500_009], [999_917, -700_001], [333_331, 999_907]];
    let area = clip_convex_area_exact(&big_a, &big_b).unwrap();
    assert!(area.is_pos());
    // Symmetry check in exact BigRat!
    let area_rev = clip_convex_area_exact(&big_b, &big_a).unwrap();
    assert_eq!(area, area_rev);
}

// =========================================================================
// 3. Regularized Visibility Egress (K4 counterexamples & metamorphic tests)
// =========================================================================

#[test]
fn egress_blocks_seams_dangling_and_pinches() {
    let outer = vec![[0, 0], [10_000, 0], [10_000, 10_000], [0, 10_000]];

    // Opus K4.1: edge-sharing holes must be rejected by region validation
    let reg_seam = RoomRegion {
        id: "seam".into(),
        outer: outer.clone(),
        holes: vec![
            vec![[2000, 2000], [5000, 2000], [5000, 8000], [2000, 8000]],
            vec![[5000, 2000], [8000, 2000], [8000, 8000], [5000, 8000]],
        ],
    };
    assert!(shortest_egress(&reg_seam, &[[5000, 0]], &[[5000, 10_000]]).is_err());

    // Opus K4.2: hole touching outer edge along x=0 (dangling 1-D boundary) rejected
    let reg_dangle = RoomRegion {
        id: "dangle".into(),
        outer: outer.clone(),
        holes: vec![vec![[0, 4000], [3000, 4000], [3000, 6000], [0, 6000]]],
    };
    assert!(shortest_egress(&reg_dangle, &[[0, 0]], &[[0, 10_000]]).is_err());

    // Opus K4.3: pinch passage between corner-touching holes (2..4)^2 and (4..6)^2 at (4,4)
    let h1 = vec![[2000, 2000], [4000, 2000], [4000, 4000], [2000, 4000]];
    let h2 = vec![[4000, 4000], [6000, 4000], [6000, 6000], [4000, 6000]];
    assert!(!segment_visible(&outer, &[h1.clone(), h2.clone()], [3000, 5000], [5000, 3000]));

    // Metamorphic invariance: rotate 90 deg & scale by k=2 -> distance scales by exactly 2x
    let hole = vec![[4000, 3000], [6000, 3000], [6000, 7000], [4000, 7000]];
    let reg1 = RoomRegion { id: "R".into(), outer: outer.clone(), holes: vec![hole.clone()] };
    let e1 = shortest_egress(&reg1, &[[1000, 5000]], &[[9000, 5000]]).unwrap();
    let d1 = e1.distances_m[0].unwrap();
    let expected = 2.0 * (3.0f64).hypot(2.0) + 2.0;
    close(d1, expected, 1e-9);

    let rot_scale = |pts: &[[i64; 2]]| -> Vec<[i64; 2]> {
        pts.iter().map(|&[x, y]| [-2 * y, 2 * x]).collect()
    };
    let reg2 = RoomRegion {
        id: "R2".into(),
        outer: rot_scale(&outer),
        holes: vec![rot_scale(&hole)],
    };
    let e2 = shortest_egress(&reg2, &[[-10_000, 2000]], &[[-10_000, 18_000]]).unwrap();
    close(e2.distances_m[0].unwrap(), 2.0 * d1, 1e-9);
}

// =========================================================================
// 4. Canonical-Line Lineage Diff (K5 counterexamples)
// =========================================================================

#[test]
fn lineage_diff_is_refragmentation_invariant_and_detects_moves() {
    let base: V = serde_json::from_str(include_str!("../fixtures/studio.json")).unwrap();
    let rev_split = compile(&base, false).unwrap();

    // Merge collinear wall support (same hosts, same geometry) -> diff MUST be empty!
    let mut merged = base.clone();
    merged["rooms"][1]["loop"] = json!(["C", "F", "E", "B"]);
    let rev_merged = compile(&merged, false).unwrap();

    let d_refrag = diff(&rev_split, &rev_merged).unwrap();
    assert_eq!(d_refrag["wall_summary"]["empty_diff"], true, "{d_refrag}");
    assert_eq!(d_refrag["door_changes"]["modified"].as_array().unwrap().len(), 0);
    assert_eq!(d_refrag["issue_gate_blocked"], false);

    // Opus K5.1: 1-to-1 resized wall with changed host MUST flag host_changed. L0.6: the flag is
    // advisory unless the wall bounds an exit enclosure (a flat diff has none). Justification: the
    // 2026-12-14 practitioner audit showed a blocking HOST_CHANGED fires on partition moves and room
    // renames (false alarms) while missing every lost exit; exit loss is now gated by ibc/1.
    let rev_a = json!({
        "rooms": [{"id": "A", "area": 20.0, "hops": 1}],
        "walls": [{"id": 0, "a": [0, 0], "b": [5000, 0], "rooms": ["A", "B"], "area": 15.0}],
        "doors": []
    });
    let rev_b = json!({
        "rooms": [{"id": "A", "area": 20.0, "hops": 1}],
        "walls": [{"id": 0, "a": [0, 0], "b": [4000, 0], "rooms": ["A", "C"], "area": 12.0}],
        "doors": []
    });
    let d_hc = diff(&rev_a, &rev_b).unwrap();
    assert_eq!(d_hc["wall_summary"]["host_changed_span_mm"], 4000);
    assert_eq!(d_hc["wall_summary"]["removed_span_mm"], 1000);
    assert_eq!(d_hc["issue_gate_blocked"], false);
    assert_eq!(d_hc["advisory_codes"], json!(["HOST_CHANGED"]));

    // Opus K5.3: parallel wall moved by 300 mm -> detected in moved_walls
    let rev_m = json!({
        "rooms": [{"id": "A", "area": 20.0, "hops": 1}],
        "walls": [{"id": 0, "a": [0, 300], "b": [5000, 300], "rooms": ["A", "B"], "area": 15.0}],
        "doors": []
    });
    let d_mv = diff(&rev_a, &rev_m).unwrap();
    assert_eq!(d_mv["moved_walls"].as_array().unwrap().len(), 1);
    close(d_mv["moved_walls"][0]["offset_mm"].as_f64().unwrap(), 300.0, 1e-6);
}

// =========================================================================
// 5. Cross-Backend Equality Oracle (Box vs Prism/1 on identical building)
// =========================================================================

#[test]
fn cross_backend_equality_box_vs_prism() {
    // 3 rectilinear rooms: A=[0..4000]x[0..3000], B=[4000..7000]x[0..3000], C=[0..7000]x[3000..6000]
    // Height = 3000 mm, flat roof. Door A-OUT, virtual A-B, floating B with 150W internal gain.
    let box_doc = json!({
        "outside": 0.0,
        "u": {"outside": 0.5, "inside": 1.2, "virtual": 4.0, "door": 2.0},
        "params": {},
        "rooms": [
            {"id": "A", "boxes": [[0, 0, 0, 4000, 3000, 3000]], "temp": 20.0},
            {"id": "B", "boxes": [[4000, 0, 0, 7000, 3000, 3000]], "temp": null, "watts": 150.0},
            {"id": "C", "boxes": [[0, 3000, 0, 7000, 6000, 3000]], "temp": 18.0}
        ],
        "virtual": [["A", "B"]],
        "doors": [
            {"id": "D1", "rooms": ["A", "OUT"], "axis": "y", "at": 0, "from": 1000, "to": 2000, "bottom": 0, "top": 2100},
            {"id": "D2", "rooms": ["B", "C"], "axis": "y", "at": 3000, "from": 5000, "to": 6000, "bottom": 0, "top": 2100}
        ]
    });

    let prism_doc = json!({
        "schema": "prism/1",
        "height": 3000,
        "slope": [0, 0],
        "outside": 0.0,
        "u": {"outside": 0.5, "inside": 1.2, "virtual": 4.0, "door": 2.0},
        "vertices": {
            "v0": [0, 0], "v1": [4000, 0], "v2": [7000, 0],
            "v3": [0, 3000], "v4": [4000, 3000], "v5": [7000, 3000],
            "v6": [0, 6000], "v7": [7000, 6000],
            "d1a": [1000, 0], "d1b": [2000, 0],
            "d2a": [5000, 3000], "d2b": [6000, 3000]
        },
        "rooms": [
            {"id": "A", "loop": ["v0", "v1", "v4", "v3"], "temp": 20.0},
            {"id": "B", "loop": ["v1", "v2", "v5", "v4"], "temp": null, "watts": 150.0},
            {"id": "C", "loop": ["v3", "v5", "v7", "v6"], "temp": 18.0}
        ],
        "virtual": [["A", "B"]],
        "doors": [
            {"id": "D1", "a": "d1a", "b": "d1b", "height": 2100, "rooms": ["A", "OUT"]},
            {"id": "D2", "a": "d2a", "b": "d2b", "height": 2100, "rooms": ["B", "C"]}
        ]
    });

    let ob = compile(&box_doc, false).unwrap();
    let op = compile(&prism_doc, false).unwrap();

    // Homology equality across backends
    assert_eq!(ob["homology"], op["homology"]);
    // Thermal & area & volume equality <= 1e-12
    close(ob["outsideWatts"].as_f64().unwrap(), op["outsideWatts"].as_f64().unwrap(), 1e-11);
    close(ob["balance"].as_f64().unwrap(), 0.0, 1e-11);
    close(op["balance"].as_f64().unwrap(), 0.0, 1e-11);
    for i in 0..3 {
        let rb = &ob["rooms"][i];
        let rp = &op["rooms"][i];
        assert_eq!(rb["id"], rp["id"]);
        assert_eq!(rb["hops"], rp["hops"]);
        close(rb["area"].as_f64().unwrap(), rp["area"].as_f64().unwrap(), 1e-12);
        close(rb["volume"].as_f64().unwrap(), rp["volume"].as_f64().unwrap(), 1e-12);
        close(rb["temp"].as_f64().unwrap(), rp["temp"].as_f64().unwrap(), 1e-12);
        close(rb["load"].as_f64().unwrap(), rp["load"].as_f64().unwrap(), 1e-11);
    }
}

// =========================================================================
// 6. Multi-Storey `building/1`: Courtyard Solid-Torus Homology + 2LSB + Thermal + Egress
// =========================================================================

#[test]
fn building_multistorey_courtyard_2lsb_thermal_egress() {
    // Storey 1 (z=0, h=3000): Courtyard donut room R1 ([0..10m]^2 minus courtyard [3..7m]^2)
    //   -> CW-valid triangulated 3-ball complex MUST give exact solid torus beta = [1, 1, 0, 0], euler = 0!
    // Storey 2 (z=3000, h=3000, sloped roof): Diagonal room U1 overlapping part of R1 & spanning part of courtyard
    let bdoc = json!({
        "schema": "building/1",
        "outside": 5.0,
        "u": {"outside": 0.4, "inside": 1.0, "slab": 0.8, "virtual": 3.0, "door": 1.8},
        "vertices": {
            "a0": [0, 0], "a1": [10000, 0], "a2": [10000, 10000], "a3": [0, 10000],
            "h0": [3000, 3000], "h1": [7000, 3000], "h2": [7000, 7000], "h3": [3000, 7000],
            "d0": [1000, 0], "d1": [2000, 0],
            "u0": [0, 0], "u1": [8000, 0], "u2": [8000, 8000], "u3": [0, 8000]
        },
        "storeys": [
            {
                "id": "L1",
                "z_mm": 0,
                "height_mm": 3000,
                "slope": [0, 0],
                "rooms": [
                    {
                        "id": "R1",
                        "loop": ["a0", "a1", "a2", "a3"],
                        "holes": [{"kind": "courtyard", "loop": ["h0", "h1", "h2", "h3"]}],
                        "temp": 21.0,
                        "egress_sources": [[9000, 9000]],
                        "exits": [[1500, 0]]
                    }
                ],
                "doors": [
                    {"id": "D_EXT", "a": "d0", "b": "d1", "height": 2100, "rooms": ["R1", "OUT"]}
                ]
            },
            {
                "id": "L2",
                "z_mm": 3000,
                "height_mm": 3000,
                "slope": [50, 0],
                "rooms": [
                    {
                        "id": "U1",
                        "loop": ["u0", "u1", "u2", "u3"],
                        "temp": null,
                        "watts": 200.0
                    }
                ],
                "doors": []
            }
        ],
        "stairs": [{"rooms": ["R1", "U1"]}]
    });

    let out = compile(&bdoc, false).unwrap();

    // 1. Courtyard solid-torus CW homology check (Opus §a counterexample!)
    let l1_hom = &out["storeys"][0]["homology"]["closed_complex"];
    assert_eq!(l1_hom["betti"], json!([1, 1, 0, 0]), "{l1_hom}");
    assert_eq!(l1_hom["euler"], 0, "{l1_hom}");
    assert_eq!(l1_hom["torsion_free_f2_eq_fp"], true);

    // 2. Exact 2LSB slab conservation:
    // R1 area = 100 - 16 = 84 m^2; U1 area = 64 m^2.
    // Overlap R1 n U1 = [0..8]^2 minus [3..7]^2 = 64 - 16 = 48 m^2!
    // Exposed roof R1 -> OUT = 84 - 48 = 36 m^2!
    // Overhang over courtyard OUT -> U1 = 16 m^2!
    let slab = &out["slabs_2lsb"][0];
    assert_eq!(slab["conserved_exact"], true);
    let ifaces = slab["interfaces"].as_array().unwrap();
    assert_eq!(ifaces.len(), 3, "{ifaces:?}");
    let find_area = |l: &str, u: &str| {
        ifaces
            .iter()
            .find(|x| x["lower"] == l && x["upper"] == u)
            .unwrap()["area_m2"]
            .as_f64()
            .unwrap()
    };
    close(find_area("R1", "U1"), 48.0, 1e-12);
    close(find_area("R1", "OUT"), 36.0, 1e-12);
    close(find_area("OUT", "U1"), 16.0, 1e-12);

    // 3. Building-wide circulation across stair
    assert_eq!(out["building_hops"]["R1"], 1);
    assert_eq!(out["building_hops"]["U1"], 2);

    // 4. Unified multi-storey thermal balance == 0, floating U1 temperature between 5 and 21 (plus 200W gain)
    close(out["thermal"]["balance"].as_f64().unwrap(), 0.0, 1e-9);
    let u1_t = out["thermal"]["rooms"][1]["temp"].as_f64().unwrap();
    assert!(u1_t > 5.0 && u1_t < 30.0, "u1_t={u1_t}");

    // 5. Physical visibility egress around courtyard hole from (9,9) to (1.5,0)
    let eg_m = out["storeys"][0]["egress"][0]["max_travel_m"].as_f64().unwrap();
    let straight_m = (7.5f64).hypot(9.0);
    // Must bend around courtyard corner (7,3) or (3,7) -> strictly longer than straight chord!
    assert!(eg_m > straight_m + 0.2, "eg={eg_m} straight={straight_m}");

    // 6. Stacking invariant: non-top storey with nonzero slope MUST be rejected!
    let mut bad_slope = bdoc.clone();
    bad_slope["storeys"][0]["slope"] = json!([20, 0]);
    assert!(compile(&bad_slope, false)
        .unwrap_err()
        .contains("SLOPED_NON_TOP_STOREY"));
}

#[test]
fn slab_2lsb_exact_rational_conservation() {
    let l1 = RoomRegion {
        id: "L1".into(),
        outer: vec![[0, 0], [3, 0], [0, 3]],
        holes: vec![],
    };
    let u1 = RoomRegion {
        id: "U1".into(),
        outer: vec![[0, 0], [2, 0], [2, 2]],
        holes: vec![],
    };
    let res = compute_2lsb(&[l1], &[u1]).unwrap();
    assert!(res.conserved_exact);
    let shared = res.interfaces.iter().find(|x| x.lower == "L1" && x.upper == "U1").unwrap();
    assert_eq!(shared.area_mm2, BigRat::new(BigInt::from_i128(7), BigInt::from_i128(4)));
}
