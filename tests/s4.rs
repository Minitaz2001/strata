//! S4 (L0.7) tests: whole-room certified continuous travel, fire separations & compartments,
//! SEPARATION_VIOLATION diff gate, and deterministic IFC5/IFCX ECS component graph export.

use serde_json::{json, Value as V};
use std::collections::{BTreeMap as Map, BTreeSet as Set};
use strata_kernel::{compile, diff};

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
fn continuous_certificate_proves_wide_hole_whole_room_bracket() {
    let mut d = wide_hole_doc();
    d["certificates"] = json!(true);
    let out = compile(&d, false).unwrap();
    let cert = &out["certificates"]["building_egress"];
    assert_eq!(cert["continuous_scope"], "whole_room_exact_fc");
    let cc = &cert["continuous_claims"][0];
    assert_eq!(cc["room"], "R");
    assert_eq!(cc["converged"], true);
    let lo_m = cc["lo_m"].as_f64().unwrap();
    let hi_m = cc["hi_m"].as_f64().unwrap();
    assert!(
        lo_m >= 13.3137 && hi_m <= 13.3147 && lo_m <= hi_m,
        "expected [13.3137, 13.3147], got [{lo_m}, {hi_m}]"
    );

    // Verify exact integer area conservation across all leaf triangles
    let verts = cc["vertices"].as_array().unwrap();
    let leaves = cc["leaves"].as_array().unwrap();
    assert_eq!(leaves.len(), cc["leaf_count"].as_u64().unwrap() as usize);
    let mut sum_a2: i128 = 0;
    for lf in leaves {
        let p = |k: usize| -> [i128; 2] {
            let pt = &verts[lf[k].as_u64().unwrap() as usize]["pt_sub"];
            [pt[0].as_i64().unwrap() as i128, pt[1].as_i64().unwrap() as i128]
        };
        let (a, b, c) = (p(0), p(1), p(2));
        let a2 = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
        assert!(a2 > 0);
        sum_a2 += a2;
    }
    assert_eq!(sum_a2, cc["room_area2_sub"].as_u64().unwrap() as i128);

    // L0.8: c > 0 materializes exact F_c = R (-) K and certifies whole-room continuous cover
    d["egress"] = json!({"clearance_mm": 305});
    let out305 = compile(&d, false).unwrap();
    let cert305 = &out305["certificates"]["building_egress"];
    assert_eq!(cert305["continuous_scope"], "whole_room_exact_fc");
    let cc305 = &cert305["continuous_claims"][0];
    assert_eq!(cc305["converged"], true);
    assert!(cc305["hi_m"].as_f64().unwrap() >= lo_m);
}

fn mixed_use_doc(wall_hr: Option<f64>, slab_hr: Option<f64>, slab_stc: Option<i64>) -> V {
    let mut s1 = json!({
        "id": "L1", "z_mm": 0, "height_mm": 3000,
        "rooms": [
            {"id": "L1_Shop", "loop": ["v0", "v1", "v2", "v3"], "occupancy": "M"},
            {"id": "L1_Lobby", "loop": ["v1", "v4", "v5", "v2"], "occupancy": "R-2"}
        ],
        "doors": [
            {"id": "D_Shop", "a": "v0", "b": "d0", "height": 2100, "rooms": ["L1_Shop", "OUT"]},
            {"id": "D_Lobby", "a": "v1", "b": "d1", "height": 2100, "rooms": ["L1_Lobby", "OUT"]}
        ]
    });
    if let Some(hr) = wall_hr {
        s1["wall_ratings"] = json!([{"rooms": ["L1_Shop", "L1_Lobby"], "fire_rating_hr": hr, "stc": 55}]);
    }
    if let Some(hr) = slab_hr {
        s1["slab_rating_hr"] = json!(hr);
    }
    if let Some(stc) = slab_stc {
        s1["slab_stc"] = json!(stc);
    }
    let s2 = json!({
        "id": "L2", "z_mm": 3000, "height_mm": 3000,
        "rooms": [{"id": "L2_Apt", "loop": ["v0", "v4", "v5", "v3"], "occupancy": "R-2"}],
        "doors": [{"id": "D_Apt", "a": "v0", "b": "d0", "height": 2100, "rooms": ["L2_Apt", "OUT"]}]
    });
    json!({
        "schema": "building/1",
        "vertices": {
            "v0": [0, 0], "v1": [5000, 0], "v2": [5000, 4000], "v3": [0, 4000],
            "v4": [10000, 0], "v5": [10000, 4000], "d0": [1000, 0], "d1": [6000, 0]
        },
        "storeys": [s1, s2],
        "code": {
            "standard": "IBC2021",
            "separations": [{"between": ["M", "R-2"], "fire_rating_hr": 1.0, "min_stc": 50}]
        }
    })
}

#[test]
fn fire_separations_exact_areas_compartments_and_diff_gate() {
    // Fail: unrated wall (4m x 3m = 12 m2) and unrated 2LSB slab (5m x 4m = 20 m2) between M and R-2
    let fail_doc = mixed_use_doc(None, None, None);
    let fail_out = compile(&fail_doc, false).unwrap();
    let sep = &fail_out["separations"];
    assert_eq!(sep["schema"], "strata.separations/1");
    assert_eq!(sep["pass"], false);
    assert_eq!(sep["compartment_count"], 1);
    assert_eq!(sep["compartments"], json!([["L1_Lobby", "L1_Shop", "L2_Apt"]]));
    assert_eq!(sep["violations"].as_array().unwrap().len(), 2);
    // Exact BigRat total violation area: 12_000_000 + 20_000_000 = 32_000_000 mm^2
    assert_eq!(sep["total_violation_area_mm2_rat"], json!(["32000000", "1"]));
    assert_eq!(fail_out["ibc"]["pass"], false);
    assert!(fail_out["ibc"]["failing_codes"].as_array().unwrap().contains(&json!("SEPARATION_VIOLATION")));

    // Pass: 1-hr wall (STC 55) + 1-hr slab (STC 52) isolates all three rooms into 3 rated fire compartments
    let pass_doc = mixed_use_doc(Some(1.0), Some(1.0), Some(52));
    let pass_out = compile(&pass_doc, false).unwrap();
    assert_eq!(pass_out["separations"]["pass"], true);
    assert_eq!(pass_out["separations"]["compartment_count"], 3);
    assert_eq!(pass_out["separations"]["compartments"], json!([["L1_Lobby"], ["L1_Shop"], ["L2_Apt"]]));

    // Diff gate: pass -> fail blocks with SEPARATION_VIOLATION; fail -> fail is advisory
    let d_reg = diff(&pass_out, &fail_out).unwrap();
    assert_eq!(d_reg["issue_gate_blocked"], true);
    assert!(d_reg["blocked_codes"].as_array().unwrap().contains(&json!("SEPARATION_VIOLATION")));
    let d_pre = diff(&fail_out, &fail_out).unwrap();
    assert_eq!(d_pre["issue_gate_blocked"], false);
    assert!(d_pre["advisory_codes"].as_array().unwrap().contains(&json!("SEPARATION_PREEXISTING_FAILURE")));

    // Unknown field validation
    let mut bad = pass_doc.clone();
    bad["code"]["separations"][0]["unknown_k"] = json!(1);
    assert!(compile(&bad, false).unwrap_err().starts_with("UNKNOWN_SEPARATION_FIELD"));
    let mut bad2 = pass_doc.clone();
    bad2["storeys"][0]["wall_ratings"][0]["bogus"] = json!(1);
    assert!(compile(&bad2, false).unwrap_err().starts_with("UNKNOWN_WALL_RATING_FIELD"));
}

#[test]
fn ifcx_export_is_opt_in_deterministic_and_conserves_areas() {
    let raw: V = serde_json::from_str(include_str!("../fixtures/courtyard_tower.json")).unwrap();
    let plain = compile(&raw, false).unwrap();
    assert!(plain.get("ifcx").is_none());

    let mut d = raw.clone();
    d["ifcx"] = json!(true);
    d["certificates"] = json!(true);
    let mut out1 = compile(&d, false).unwrap();
    let out2 = compile(&d, false).unwrap();
    assert_eq!(out1["ifcx"], out2["ifcx"]);

    let ifcx = out1.as_object_mut().unwrap().remove("ifcx").unwrap();
    let mut d_certs = raw.clone();
    d_certs["certificates"] = json!(true);
    assert_eq!(out1, compile(&d_certs, false).unwrap());

    assert_eq!(ifcx["schema"], "ifcx/1");
    let data = ifcx["data"].as_array().unwrap();
    let by_path: Map<&str, &V> = data.iter().map(|n| (n["path"].as_str().unwrap(), n)).collect();
    assert_eq!(by_path.len(), data.len());
    // Every child pointer resolves to an existing node
    for n in data {
        for (_, child_path) in n["children"].as_object().unwrap() {
            assert!(by_path.contains_key(child_path.as_str().unwrap()), "dangling child {child_path}");
        }
    }
    // Check room & 2LSB slab area conservation matches building/1
    let building_room_area: f64 = plain["storeys"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|s| s["rooms"].as_array().unwrap())
        .map(|r| r["area"].as_f64().unwrap())
        .sum();
    let ifcx_room_area: f64 = data
        .iter()
        .filter(|n| n["attributes"]["bsi::ifc::class"]["code"] == "IfcSpace")
        .map(|n| n["attributes"]["bsi::ifc::prop::area_m2"].as_f64().unwrap())
        .sum();
    assert!((building_room_area - ifcx_room_area).abs() < 1e-9);

    let building_slab_area: f64 = plain["slabs_2lsb"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|s| s["interfaces"].as_array().unwrap())
        .map(|i| i["area_m2"].as_f64().unwrap())
        .sum();
    let ifcx_slab_area: f64 = data
        .iter()
        .filter(|n| n["attributes"]["bsi::ifc::class"]["code"] == "IfcRelSpaceBoundary2ndLevel")
        .map(|n| n["attributes"]["bsi::ifc::prop::area_m2"].as_f64().unwrap())
        .sum();
    assert!((building_slab_area - ifcx_slab_area).abs() < 1e-9);
    let _ = Set::<String>::new();
}
