use serde_json::{json, Value as V};
use strata_kernel::compile;
fn doc() -> V {
    serde_json::from_str(include_str!("../fixtures/studio.json")).unwrap()
}
#[test]
fn exact_volume() {
    let o = compile(&doc(), true).unwrap();
    let sum = |k: &str| {
        o["rooms"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r[k].as_f64().unwrap())
            .sum::<f64>()
    };
    assert!((sum("area") - 77.).abs() < 1e-10);
    assert!((sum("volume") - 77. * 3.88).abs() < 1e-10);
    assert_eq!(o["rooms"][1]["hops"], 2);
    assert_eq!(o["doors"][0]["fragments"].as_array().unwrap().len(), 2);
}
#[test]
fn preserve() {
    let mut m = doc();
    let a = compile(&m, false).unwrap();
    m["rooms"][1]["loop"] = json!(["C", "F", "E", "B"]);
    let b = compile(&m, false).unwrap();
    assert_eq!(a["doors"][0]["area"], b["doors"][0]["area"]);
    assert_eq!(b["doors"][0]["fragments"].as_array().unwrap().len(), 1);
    m["vertices"]["P"][0] = json!(5381);
    assert!(compile(&m, false).unwrap_err().contains("DETACHED"))
}
#[test]
fn junction() {
    let mut m = doc();
    m["vertices"]["G"] = json!([11000, 3500]);
    m["rooms"][1]["loop"] = json!(["B", "E", "G", "M"]);
    m["rooms"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":"Third","loop":["M","G","F","C"]}));
    assert!(compile(&m, false).unwrap_err().contains("HOST_CHANGED"));
    m["doors"][0]["b"] = json!("M");
    assert!(compile(&m, false).is_ok());
}
#[test]
fn reject() {
    let mut m = doc();
    m["slope"][0] = json!(-400);
    assert!(compile(&m, false).unwrap_err().contains("ROOF_COLLISION"));
    let mut m = doc();
    m["vertices"]["C"] = json!([12000, 7000]);
    assert!(compile(&m, false).is_err());
    let mut m = doc();
    m["doors"][1] = m["doors"][0].clone();
    m["doors"][1]["id"] = json!("Second");
    assert!(compile(&m, false).unwrap_err().contains("PORT_OVERLAP"));
}
#[test]
fn bounded_imprint() {
    let mut m = doc();
    m["rooms"][1]["loop"] = json!(["B", "E", "F", "C", "M"]);
    m["vertices"]["M"][0] = json!(5549);
    m["doors"] = json!([]);
    assert!(compile(&m, false).is_err());
    m["imprint_um"] = json!(500);
    assert!(compile(&m, false).is_err());
    m["imprint_um"] = json!(1000);
    let o = compile(&m, false).unwrap();
    assert_eq!(o["edits"].as_array().unwrap().len(), 1);
    assert!(o["edits"][0]["mm"].as_f64().unwrap() < 1.);
}
