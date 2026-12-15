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
                     {"id":"xA","a":"xa","b":"xb","height":2100,"rooms":["SA","OUT"],"exit":{"kind":"public_way"}},
                     {"id":"xB","a":"xc","b":"xd","height":2100,"rooms":["SB","OUT"],"exit":{"kind":"public_way"}}]}]})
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
    let out = compile(&scissor_doc(true, true), false).unwrap();
    let l1 = storey(&out, "L1");
    assert_eq!(l1["exits"].as_array().unwrap().len(), 1, "{}", l1["exits"]);
    assert_eq!(out["ibc"]["enclosure_stacks"].as_array().unwrap().len(), 1);
    // 33 occupants need two exits (Table 1006.3.3); one scissor stair is not two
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
