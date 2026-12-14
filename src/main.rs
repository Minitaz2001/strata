fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(|s| s.as_str()) == Some("--diff") {
        let a_path = args.get(2).expect("strata-l0 --diff REV_A.json REV_B.json");
        let b_path = args.get(3).expect("strata-l0 --diff REV_A.json REV_B.json");
        let a: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(a_path).unwrap()).unwrap();
        let b: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(b_path).unwrap()).unwrap();
        let out = strata_kernel::diff(&a, &b)
            .unwrap_or_else(|e| serde_json::json!({"error": e}));
        let s = out.to_string();
        println!("{s}");
        if s.starts_with("{\"error\"") {
            std::process::exit(2);
        }
        return;
    }
    let arg = args.get(1).expect("strata-l0 FILE.json [--full]");
    let s = std::fs::read_to_string(arg).unwrap();
    let result = strata_kernel::run(&s, args.iter().any(|x| x == "--full"));
    println!("{result}");
    if result.starts_with("{\"error\"") {
        std::process::exit(2);
    }
}
