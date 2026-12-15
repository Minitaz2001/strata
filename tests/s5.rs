//! S5 (L0.8) tests: exact F_c = R (-) K materialization and continuous covers for c >= 0,
//! pinched/empty F_c components, angled-wall rational vertices, IBC 1020.5 dead-end corridors,
//! certified_continuous_travel_m summary, and >1 MiB input handling.

use serde_json::{json, Value as V};
use strata_kernel::{compile, diff, run};

fn wide_hole_doc() -> V {
    json!({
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
        }]
    })
}

#[test]
fn fc_continuous_certificates_work_at_0_and_305_including_wide_hole_and_angled_walls() {
    // 1. wide_hole at 0 mm and 305 mm
    for c in [0i64, 305] {
        let mut d = wide_hole_doc();
        d["egress"] = json!({"clearance_mm": c});
        d["certificates"] = json!(true);
        let out = compile(&d, false).unwrap();
        let cert = &out["certificates"]["building_egress"];
        assert_eq!(cert["continuous_scope"], "whole_room_exact_fc");
        let cc = &cert["continuous_claims"][0];
        assert_eq!(cc["converged"], true);
        let lo_m = cc["lo_m"].as_f64().unwrap();
        let hi_m = cc["hi_m"].as_f64().unwrap();
        assert!(hi_m - lo_m <= 0.001, "gap too wide at c={c}: [{lo_m}, {hi_m}]");
        if c == 0 {
            assert!(lo_m >= 13.3137 && hi_m <= 13.3147);
        } else {
            // 305 mm clearance expands hole and erodes outer wall -> >= c=0 bound
            assert!(hi_m >= 13.3137, "c=305 hi_m={hi_m}");
        }
        assert!(cert["room_regions"].as_array().unwrap().len() == 1);
    }

    // 2. Angled-wall trapezoidal/triangular room (3-4-5 slope meeting 45-deg octagon facets)
    let angled = json!({
        "schema": "building/1",
        "vertices": {
            "a": [0, 0], "b": [8000, 0], "c": [5000, 4000], "d": [0, 4000],
            "x0": [3000, 0], "x1": [5000, 0]
        },
        "storeys": [{
            "id": "L1", "z_mm": 0, "height_mm": 3000,
            "rooms": [{"id": "Angled", "loop": ["a", "b", "c", "d"]}],
            "doors": [{"id": "X", "a": "x0", "b": "x1", "height": 2100, "rooms": ["Angled", "OUT"]}]
        }],
        "egress": {"clearance_mm": 305},
        "certificates": true
    });
    let a_out = compile(&angled, false).unwrap();
    let a_cert = &a_out["certificates"]["building_egress"];
    assert_eq!(a_cert["continuous_scope"], "whole_room_exact_fc");
    let acc = &a_cert["continuous_claims"][0];
    assert_eq!(acc["converged"], true);
    assert!(acc["hi_m"].as_f64().unwrap() - acc["lo_m"].as_f64().unwrap() <= 0.001);
}

#[test]
fn fc_pinched_room_records_unreachable_component_honestly() {
    // Dumbbell room with a narrow 400 mm neck (< 2 * 305 = 610 mm):
    // Left pocket [0,4000]x[0,4000] has the exit; right pocket [6000,10000]x[0,4000] is pinched off at c=305!
    let doc = json!({
        "schema": "building/1",
        "vertices": {
            "p0": [0, 0], "p1": [4000, 0], "p2": [4000, 1800], "p3": [6000, 1800],
            "p4": [6000, 0], "p5": [10000, 0], "p6": [10000, 4000], "p7": [6000, 4000],
            "p8": [6000, 2200], "p9": [4000, 2200], "p10": [4000, 4000], "p11": [0, 4000],
            "x0": [1000, 0], "x1": [2500, 0]
        },
        "storeys": [{
            "id": "L1", "z_mm": 0, "height_mm": 3000,
            "rooms": [{"id": "Dumbbell", "loop": ["p0","p1","p2","p3","p4","p5","p6","p7","p8","p9","p10","p11"]}],
            "doors": [{"id": "X", "a": "x0", "b": "x1", "height": 2100, "rooms": ["Dumbbell", "OUT"]}]
        }],
        "egress": {"clearance_mm": 305, "sampler": "corners"},
        "certificates": true
    });
    // Note: right pocket corners are skipped/unreachable; use explicit source in left pocket so room is reachable,
    // verifying the disconnected right F_c pocket is honestly recorded in pinched_unreachable_components!
    let mut d = doc;
    d["storeys"][0]["rooms"][0]["egress_sources"] = json!([[1000, 1000]]);
    let out = compile(&d, false).unwrap();
    let cert = &out["certificates"]["building_egress"];
    assert_eq!(cert["continuous_claims"].as_array().unwrap().len(), 1);
    assert_eq!(cert["pinched_unreachable_components"].as_array().unwrap().len(), 1);
    assert_eq!(cert["pinched_unreachable_components"][0]["room"], "Dumbbell");
}

#[test]
fn ibc_dead_end_corridor_limit_and_diff_gate() {
    // Two-way lobby (with 2 exits) + dead-end corridor (12 m long) + apartment off the end of the dead-end corridor
    let make_doc = |dead_limit_m: f64| {
        json!({
            "schema": "building/1",
            "vertices": {
                "v0": [0, 0], "v1": [8000, 0], "v2": [8000, 4000], "v3": [0, 4000],
                "c0": [8000, 1000], "c1": [20000, 1000], "c2": [20000, 3000], "c3": [8000, 3000],
                "a0": [20000, 0], "a1": [26000, 0], "a2": [26000, 4000], "a3": [20000, 4000],
                "x0": [1000, 0], "x1": [2000, 0],
                "y0": [6000, 0], "y1": [7000, 0],
                "d0": [8000, 1500], "d1": [8000, 2500],
                "d2": [20000, 1500], "d3": [20000, 2500]
            },
            "storeys": [{
                "id": "L1", "z_mm": 0, "height_mm": 3000,
                "rooms": [
                    {"id": "Lobby", "loop": ["v0", "v1", "v2", "v3"]},
                    {"id": "DeadCorr", "loop": ["c0", "c1", "c2", "c3"], "corridor": true},
                    {"id": "Apt", "loop": ["a0", "a1", "a2", "a3"]}
                ],
                "doors": [
                    {"id": "X1", "a": "x0", "b": "x1", "height": 2100, "rooms": ["Lobby", "OUT"], "exit": {"kind": "public_way"}},
                    {"id": "X2", "a": "y0", "b": "y1", "height": 2100, "rooms": ["Lobby", "OUT"], "exit": {"kind": "public_way"}},
                    {"id": "D_LC", "a": "d0", "b": "d1", "height": 2100, "rooms": ["Lobby", "DeadCorr"]},
                    {"id": "D_CA", "a": "d2", "b": "d3", "height": 2100, "rooms": ["DeadCorr", "Apt"]}
                ]
            }],
            "certificates": true,
            "code": {
                "standard": "IBC2021",
                "sprinklered": false,
                "limits": {"dead_end_m": dead_limit_m, "min_exits_per_storey": 2}
            }
        })
    };

    // Dead-end pocket is DeadCorr only (12 m long -> sqrt(12^2 + 1^2) = 12.04159 m to D_LC midpoint)
    let pass_out = compile(&make_doc(15.0), false).unwrap();
    let st = &pass_out["ibc"]["storeys"][0];
    assert_eq!(st["predicates"]["dead_end"], "pass");
    let de = st["max_dead_end_m"].as_f64().unwrap();
    assert!((de - 12.041594578792296).abs() < 1e-6, "got dead_end_m={de}");
    assert_eq!(st["dead_end_pockets"][0]["rooms"], json!(["DeadCorr"]));
    assert_eq!(st["dead_end_pockets"][0]["entry_throats"][0]["portal"], "D_LC");
    assert!(st["certified_continuous_travel_m"].is_array());

    // Strict limit 10.0 m -> DEAD_END_OVER_LIMIT fail & diff gate blocks pass -> fail
    let fail_out = compile(&make_doc(10.0), false).unwrap();
    assert_eq!(fail_out["ibc"]["storeys"][0]["predicates"]["dead_end"], "fail");
    assert!(fail_out["ibc"]["failing_codes"].as_array().unwrap().contains(&json!("DEAD_END_OVER_LIMIT")));

    let dg = diff(&pass_out, &fail_out).unwrap();
    assert_eq!(dg["issue_gate_blocked"], true);
    assert!(dg["blocked_codes"].as_array().unwrap().contains(&json!("DEAD_END_OVER_LIMIT")));
    // Pre-existing failure stays advisory
    let dg_pre = diff(&fail_out, &fail_out).unwrap();
    assert_eq!(dg_pre["issue_gate_blocked"], false);
}

#[test]
fn large_input_over_1mib_compiles_cleanly() {
    let mut d = wide_hole_doc();
    d["_pad"] = json!("x".repeat(1_200_000));
    let out_s = run(&d.to_string(), false);
    let out: V = serde_json::from_str(&out_s).unwrap();
    assert!(out.get("error").is_none(), "unexpected error: {out}");
    assert_eq!(out["global_homology"]["closed_complex"]["betti"], json!([1, 1, 0, 0]));
}
