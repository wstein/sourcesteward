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

#[test]
fn shared_change_paper_and_reports_have_closed_contracts() {
    let source = include_str!("../crates/stw-model/tests/change.json");
    let mut report: serde_json::Value = serde_json::from_str(source).unwrap();
    let closed = jsonschema::validator_for(&schema::change_show(true)).unwrap();
    assert!(closed.is_valid(&report));
    report["data"]["change"]["patch_sets"][0]["private"] = json!("unexpected");
    assert!(!closed.is_valid(&report));
    let public = jsonschema::validator_for(&schema::change_show(false)).unwrap();
    assert!(public.is_valid(&report));
    report["command"] = json!("change path");
    assert!(!public.is_valid(&report));
}

#[test]
fn status_repository_bytes_are_optional_on_rows_and_change_items() {
    let source = include_str!("snapshots/snapshots_cli__status_json_of_a_fixture_workspace.snap");
    let mut output: serde_json::Value =
        serde_json::from_str(source.splitn(3, "---\n").nth(2).unwrap()).unwrap();
    let change: serde_json::Value =
        serde_json::from_str(include_str!("../crates/stw-model/tests/change.json")).unwrap();
    let mut item = change["data"]["change"].clone();
    for key in ["patch_sets", "history", "orphaned"] {
        item.as_object_mut().unwrap().remove(key);
    }
    output["data"]["repos"][0]["changes"]["items"] = json!([item]);
    let validator = jsonschema::validator_for(&schema::status(true)).unwrap();
    assert!(
        validator.is_valid(&output),
        "{:?}",
        validator.validate(&output)
    );
    output["data"]["repos"][0]["repo_bytes"] = json!("cmVwby3/");
    output["data"]["repos"][0]["changes"]["items"][0]["repo_bytes"] = json!("cmVwby3/");
    assert!(
        validator.is_valid(&output),
        "{:?}",
        validator.validate(&output)
    );
    output["data"]["repos"][0]["repo_bytes"] = json!(false);
    assert!(!validator.is_valid(&output));
}
