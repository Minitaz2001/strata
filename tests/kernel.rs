use serde_json::{json, Value as V};
use strata_kernel::compile;
fn model() -> V {
    serde_json::from_str(include_str!("../fixtures/duplex.json")).unwrap()
}
fn fixture(boxes: V) -> V {
    let mut m = model();
    m["virtual"] = json!([]);
    m["doors"] = json!([]);
    m["rooms"] = V::Array(
        boxes
            .as_array()
            .unwrap()
            .iter()
            .enumerate()
            .map(|(i, b)| json!({"id":format!("r{i}"),"boxes":[b],"temp":20}))
            .collect(),
    );
    m
}
fn close(a: f64, b: f64) {
    assert!((a - b).abs() < 1e-7, "{a} vs {b}")
}
fn check(m: &V, err: &str) {
    assert!(compile(m, false).unwrap_err().starts_with(err));
}
#[test]
fn cube() {
    let mut m = fixture(json!([[0, 0, 0, 1000, 1000, 1000]]));
    let o = compile(&m, true).unwrap();
    assert_eq!(o["cells"], json!([8, 12, 6, 1]));
    close(o["outsideWatts"].as_f64().unwrap(), 42.);
    m["rooms"][0]["temp"] = V::Null;
    m["rooms"][0]["watts"] = json!(21);
    close(
        compile(&m, false).unwrap()["rooms"][0]["temp"]
            .as_f64()
            .unwrap(),
        10.,
    );
}
#[test]
fn contacts() {
    for start in [[1, 1, 1], [1, 1, 0]] {
        let m = fixture(json!([
            [0, 0, 0, 1, 1, 1],
            [start[0], start[1], start[2], 2, 2, 2]
        ]));
        assert_eq!(
            compile(&m, false).unwrap()["interfaces"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
    }
}
#[test]
fn junction() {
    let m = fixture(json!([
        [0, 0, 0, 1, 2, 1],
        [1, 0, 0, 2, 1, 1],
        [1, 1, 0, 2, 2, 1]
    ]));
    let v = compile(&m, false).unwrap();
    assert_eq!(v["interfaces"].as_array().unwrap().len(), 6);
}
#[test]
fn sealed_void() {
    let m = fixture(json!([
        [0, 0, 0, 3, 3, 1],
        [0, 0, 2, 3, 3, 3],
        [0, 0, 1, 3, 1, 2],
        [0, 2, 1, 3, 3, 2],
        [0, 1, 1, 1, 2, 2],
        [2, 1, 1, 3, 2, 2]
    ]));
    check(&m, "UNASSIGNED_CAVITY")
}
#[test]
fn invalid() {
    let mut m = fixture(json!([[0, 0, 0, 1, 2, 1], [0, 0, 0, 1, 1, 1]]));
    check(&m, "OVERLAP");
    m["rooms"][1]["boxes"] = json!([[0, 0, 0, 0, 1, 1]]);
    check(&m, "INVERTED_BOX");
    m["rooms"] = json!([{"id":"one","boxes":[[0,0,0,1,1,1],[1,1,1,2,2,2]]}]);
    check(&m, "DISCONNECTED")
}
#[test]
fn portals() {
    let mut m = model();
    let d = m["doors"][0].clone();
    m["doors"][0]["at"] = json!(8390);
    check(&m, "UNSUPPORTED_DOOR");
    m["doors"][0] = d.clone();
    m["doors"].as_array_mut().unwrap().push(d);
    m["doors"][14]["id"] = json!("copy");
    check(&m, "DOOR_OVERLAP");
    m["doors"].as_array_mut().unwrap().pop();
    m["doors"][0]["rooms"] = json!(["A104", "OUT"]);
    check(&m, "WRONG_HOST");
}
#[test]
fn lineage() {
    let mut m = model();
    let a = compile(&m, false).unwrap();
    m["params"]["kitchen"] = json!(6314);
    let b = compile(&m, false).unwrap();
    close(
        b["rooms"][0]["area"].as_f64().unwrap() - a["rooms"][0]["area"].as_f64().unwrap(),
        5.871 * 0.914,
    );
    let total = |o: &V| {
        o["rooms"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["volume"].as_f64().unwrap())
            .sum::<f64>()
    };
    close(total(&b), total(&a));
    close(total(&a), 7.966 * 16.966 * 6.2);
    close(b["balance"].as_f64().unwrap(), 0.);
    m["params"]["bath"] = json!(6800);
    let c = compile(&m, false).unwrap();
    assert_eq!(c["rooms"][2]["hops"], a["rooms"][2]["hops"]);
    m["params"]["kitchen"] = json!(7900);
    check(&m, "INVERTED_BOX");
}
#[test]
fn circulation() {
    let mut m = model();
    m["doors"]
        .as_array_mut()
        .unwrap()
        .retain(|d| d["id"] != "D150173");
    let a = compile(&m, false).unwrap();
    assert!(a["rooms"][2]["hops"].is_null());
}
#[test]
fn subdivision() {
    let mut m = fixture(json!([[0, 0, 0, 1000, 1000, 1000]]));
    let a = compile(&m, false).unwrap();
    m["rooms"][0]["boxes"] = json!([[500, 0, 0, 1000, 1000, 1000], [0, 0, 0, 500, 1000, 1000]]);
    let b = compile(&m, false).unwrap();
    assert_eq!(a["interfaces"], b["interfaces"]);
    assert_eq!(a["rooms"], b["rooms"]);
}

#[test]
fn aperture_straddles_split() {
    let mut m = fixture(json!([
        [0, 0, 0, 1000, 2000, 3000],
        [1000, 0, 0, 2000, 2000, 3000]
    ]));
    m["doors"] = json!([{"id":"D","rooms":["r0","r1"],"axis":"x","at":1000,"from":500,"to":1500,"bottom":0,"top":2000}]);
    let a = compile(&m, false).unwrap();
    m["rooms"][1]["boxes"] = json!([
        [1000, 0, 0, 2000, 1000, 3000],
        [1000, 1000, 0, 2000, 2000, 3000]
    ]);
    let b = compile(&m, true).unwrap();
    assert_eq!(a["interfaces"], b["interfaces"]);
    assert_eq!(
        b["patches"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|p| p[4] == "D")
            .count(),
        2
    );
    let child = m["rooms"][1]["boxes"]
        .as_array_mut()
        .unwrap()
        .pop()
        .unwrap();
    m["rooms"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":"r2","temp":20,"boxes":[child]}));
    check(&m, "WRONG_HOST");
}
