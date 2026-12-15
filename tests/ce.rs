//! Regression tests for the external-audit counterexamples (CE1-CE5, 2026-12-15).
//! CE4: scissor stairs counted as one exit (IBC 2021 1007.1.1) and door spans never passing as clear widths
//! (IBC 2021 1010.1.1).

use serde_json::{json, Value as V};
use strata_kernel::{compile, diff};

fn storey<'a>(out: &'a V, id: &str) -> &'a V {
    out["ibc"]["storeys"].as_array().unwrap().iter().find(|s| s["storey"] == id).unwrap()
}

/// Floor plate with two adjacent exit enclosures SA / SB (sharing a wall), both reachable and both discharging.
fn scissor_doc(tag: bool, widths: bool) -> V {
    let v = json!({"o0":[0,0],"o1":[10000,0],"s0":[10000,2000],"da":[10000,2500],"db":[10000,3400],"sm":[10000,4000],
        "dc":[10000,4500],"dd":[10000,5400],"o2":[10000,6000],"o3":[0,6000],"t0":[12000,2000],"tm":[12000,4000],
        "t1":[12000,6000],"xa":[12000,2500],"xb":[12000,3400],"xc":[12000,4500],"xd":[12000,5400]});
    let mut sa = json!({"id":"SA","loop":["s0","t0","xa","xb","tm","sm","db","da"],"exit_enclosure":true});
    let mut sb = json!({"id":"SB","loop":["sm","tm","xc","xd","t1","o2","dd","dc"],"exit_enclosure":true});
    if tag {
        sa["scissor_group"] = json!("core1");
        sb["scissor_group"] = json!("core1");
    }
    let w = |d: V| -> V {
        let mut d = d;
        if widths {
            d["clear_width_mm"] = json!(864);
        }
        d
    };
    json!({"schema":"building/1","vertices":v,
        "code":{"standard":"IBC2021","sprinklered":false,"limits":{"min_exit_door_clear_width_mm":813}},
        "storeys":[{"id":"L1","z_mm":0,"height_mm":3000,
            "rooms":[{"id":"Floor","loop":["o0","o1","s0","da","db","sm","dc","dd","o2","o3"],"occupancy":"B","load_factor_ft2":150},sa,sb],
            "doors":[w(json!({"id":"fa","a":"da","b":"db","height":2100,"rooms":["Floor","SA"]})),
                     w(json!({"id":"fb","a":"dc","b":"dd","height":2100,"rooms":["Floor","SB"]})),
                     w(json!({"id":"xA","a":"xa","b":"xb","height":2100,"rooms":["SA","OUT"],"exit":{"kind":"public_way"}})),
                     w(json!({"id":"xB","a":"xc","b":"xd","height":2100,"rooms":["SB","OUT"],"exit":{"kind":"public_way"}}))]}]})
}

#[test]
fn ce4_untagged_adjacent_enclosures_warn_and_count_twice() {
    let out = compile(&scissor_doc(false, true), false).unwrap();
    assert_eq!(storey(&out, "L1")["exits"].as_array().unwrap().len(), 2);
    let ws = out["ibc"]["warnings"].as_array().unwrap();
    assert!(ws.iter().any(|w| w.as_str().unwrap().starts_with("POSSIBLE_SCISSOR_PAIR SA SB")), "{ws:?}");
}

#[test]
fn ce4_scissor_group_counts_as_one_exit_stairway() {
    // require two exits explicitly: under IBC 2021 1006.3.4 this small first-story B space could have one
    let mut d = scissor_doc(true, true);
    d["code"]["limits"]["min_exits_per_storey"] = json!(2);
    let out = compile(&d, false).unwrap();
    let l1 = storey(&out, "L1");
    assert_eq!(l1["exits"].as_array().unwrap().len(), 1, "{}", l1["exits"]);
    assert_eq!(out["ibc"]["enclosure_stacks"].as_array().unwrap().len(), 1);
    // two exits required; one scissor stair is not two
    assert_eq!(l1["predicates"]["exits"], "fail");
    assert!(!out["ibc"]["warnings"].as_array().unwrap().iter().any(|w| w.as_str().unwrap().starts_with("POSSIBLE_SCISSOR_PAIR")));
}

#[test]
fn ce4_door_span_never_passes_as_clear_width() {
    // 900 mm spans with no clear_width_mm: >= 813 on span, but the clear width is unknown -> undecided
    let out = compile(&scissor_doc(false, false), false).unwrap();
    let l1 = storey(&out, "L1");
    assert_eq!(l1["predicates"]["capacity"], "undecided");
    let srcs: Vec<&V> = l1["exits"].as_array().unwrap().iter().flat_map(|e| e["doors"].as_array().unwrap()).map(|d| &d["width_source"]).collect();
    assert!(srcs.iter().all(|s| **s == json!("door_span_upper_bound")));
    // with real clear widths the same building passes capacity
    let ok = compile(&scissor_doc(false, true), false).unwrap();
    assert_eq!(storey(&ok, "L1")["predicates"]["capacity"], "pass");
    // a span already below the minimum is a definite fail even without clear_width_mm
    let mut narrow = scissor_doc(false, false);
    narrow["code"]["limits"]["min_exit_door_clear_width_mm"] = json!(1000);
    assert_eq!(storey(&compile(&narrow, false).unwrap(), "L1")["predicates"]["capacity"], "fail");
}

#[test]
fn ce4_gate_blocks_undecided_to_fail_but_not_undecided_to_undecided() {
    // base: spans only -> capacity undecided. revision: min width raised past the spans -> definite fail.
    let a = compile(&scissor_doc(false, false), false).unwrap();
    let mut nb = scissor_doc(false, false);
    nb["code"]["limits"]["min_exit_door_clear_width_mm"] = json!(1000);
    let b = compile(&nb, false).unwrap();
    let g = diff(&a, &b).unwrap();
    assert_eq!(g["issue_gate_blocked"], true, "{g}");
    assert!(g["blocked_codes"].as_array().unwrap().contains(&json!("CAPACITY")));
    assert_eq!(diff(&a, &a).unwrap()["issue_gate_blocked"], false);
}

/// CE1: open-plan zones A|B (virtual boundary) with one 300 mm exit on B's far wall. The true sup over A is the
/// straight line from (-2000, 0) to the near door jamb (2000, 1100) = 4.148494 m; the anchored model crosses the
/// boundary at lattice anchors and the door at its midpoint, so only its hi may be used, and sound_lb must
/// bracket the truth from below.
#[test]
fn ce1_sound_lower_bound_brackets_true_travel() {
    let doc = json!({"schema":"building/1","certificates":true,
        "vertices":{"a0":[-2000,0],"m0":[0,0],"b0":[2000,0],"b1":[2000,1100],"b2":[2000,1400],"b3":[2000,2000],"m1":[0,2000],"a1":[-2000,2000]},
        "storeys":[{"id":"L1","z_mm":0,"height_mm":3000,
            "rooms":[{"id":"A","loop":["a0","m0","m1","a1"]},{"id":"B","loop":["m0","b0","b1","b2","b3","m1"]}],
            "virtual":[["A","B"]],
            "doors":[{"id":"ex","a":"b1","b":"b2","height":2100,"rooms":["B","OUT"],"exit":{"kind":"public_way"}}]}]});
    let out = compile(&doc, false).unwrap();
    let cert = &out["certificates"]["building_egress"];
    let truth = (4000f64.powi(2) + 1100f64.powi(2)).sqrt() / 1000.0;
    let lo = cert["sound_lb"]["claims"].as_array().unwrap().iter().find(|c| c["room"] == "A").unwrap()["lo_m"].as_f64().unwrap();
    let hi = cert["continuous_claims"].as_array().unwrap().iter().find(|c| c["room"] == "A").unwrap()["hi_m"].as_f64().unwrap();
    assert!(lo <= truth && truth <= hi, "[{lo}, {hi}] vs {truth}");
    assert!(truth - lo < 0.05, "lower bound within the 50 mm piece pitch: {lo}");
}

/// CE3: a 650 mm corridor along (12, 5) at 305 mm clearance is passable for a disk (650 >= 610). The L0.8 octagon
/// offset it by up to 1.0824c and lost the room; the 16-gon must keep it reachable, like its axis-aligned twin.
#[test]
fn ce3_angled_650_corridor_is_passable_at_305() {
    for (dir, nrm) in [([12i64, 5i64], [-5i64, 12i64]), ([13, 0], [0, 13])] {
        let (l, w) = (600, 50);
        let b = [dir[0] * l, dir[1] * l];
        let doc = json!({"schema":"building/1","certificates":true,"egress":{"clearance_mm":305},
            "vertices":{"A":[0,0],"B":b,"C":[b[0] + nrm[0] * w, b[1] + nrm[1] * w],"D":[nrm[0] * w, nrm[1] * w]},
            "storeys":[{"id":"L1","z_mm":0,"height_mm":3000,"rooms":[{"id":"K","loop":["A","B","C","D"]}],
                "doors":[{"id":"x","a":"A","b":"D","height":2100,"rooms":["K","OUT"],"exit":{"kind":"public_way"}}]}]});
        let out = compile(&doc, false).unwrap();
        let t = out["building_egress"]["rooms"][0]["travel_m"].as_f64();
        assert!(t.map_or(false, |t| (t - 7.495).abs() < 0.01), "{dir:?}: {t:?}");
    }
}

/// CE5: a column-grid office at 305 mm clearance. L0.8 capped the cover at 2048 leaves INCLUDING the base
/// triangulation (a 64-column F_c starts near 2900) and bounded each leaf by vertex hi + longest edge, so it never
/// converged. The leaf budget is now on top of the base, and the cone bound makes leaves seen whole from one node exact.
#[test]
fn ce5_column_grid_converges_at_305() {
    let mut v = json!({"o0":[0,0],"o1":[20000,0],"o2":[20000,20000],"o3":[0,20000],"x0":[0,9000],"x1":[0,11000]});
    let mut holes = Vec::new();
    for i in 0..4 {
        for j in 0..4 {
            let (cx, cy) = (2500 + 5000 * i, 2500 + 5000 * j);
            let mut ids = Vec::new();
            for (k, (dx, dy)) in [(-250, -250), (-250, 250), (250, 250), (250, -250)].into_iter().enumerate() {
                let id = format!("c{i}{j}{k}");
                v[&id] = json!([cx + dx, cy + dy]);
                ids.push(id);
            }
            holes.push(json!({"kind":"shaft","loop":ids}));
        }
    }
    let doc = json!({"schema":"building/1","vertices":v,"certificates":true,"egress":{"clearance_mm":305},
        "storeys":[{"id":"L1","z_mm":0,"height_mm":3000,
            "rooms":[{"id":"Office","loop":["o0","o1","o2","o3","x1","x0"],"holes":holes}],
            "doors":[{"id":"x","a":"x0","b":"x1","height":2100,"rooms":["Office","OUT"],"exit":{"kind":"public_way"}}]}]});
    let out = compile(&doc, false).unwrap();
    let cc = &out["certificates"]["building_egress"]["continuous_claims"][0];
    assert_eq!(cc["converged"], true, "lo {} hi {} leaves {}", cc["lo_m"], cc["hi_m"], cc["leaf_count"]);
    assert!(cc["leaf_cones"].as_array().unwrap().iter().any(|c| !c.is_null()));
}
