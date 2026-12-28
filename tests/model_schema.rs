use serde_json::json;
use stw_model::*;

#[test]
fn files_match() {
    for (name, expected) in schema::files() {
        assert_eq!(
            expected["$id"],
            format!("https://wstein.github.io/sourcesteward/schema/{name}")
        );
        let expected = format!("{}\n", serde_json::to_string_pretty(&expected).unwrap());
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("schema")
            .join(name);
        assert_eq!(std::fs::read_to_string(path).unwrap(), expected);
    }
}

#[test]
fn ci_contract() {
    let schema = jsonschema::validator_for(&schema::ci(true)).unwrap();
    let mut output = json!({"schema_version":5,"command":"ci","outcome":"listed","data":{
        "repo":".","github":null,"branch":null,"truncated":null,"read_at":"2026-12-27T18:05:11Z","requests":0,
        "commits":{"state":"ok","value":[]}
    },"writes":[],"operation":null,"next":[],"notices":[],"error":null});
    assert!(schema.is_valid(&output));
    output["data"]["future"] = json!(1);
    assert!(!schema.is_valid(&output));
    output["data"].as_object_mut().unwrap().remove("future");
    output["outcome"] = json!("future");
    assert!(!schema.is_valid(&output));
}
