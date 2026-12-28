//! The write envelope and the fields shared with the Change projection.
use super::change::{commit, fixture, git, json, start, validate_document};
use serde_json::json;

#[test]
fn save_reports_the_known_range_and_the_current_patch_set() {
    let fx = fixture();
    let base = git(&fx.path, &["rev-parse", "HEAD"]);
    let (id, ws) = start(&fx.path);
    let head = commit(&ws, "note", "work\n", "Record work");
    let report = json(&ws, &["save", &id], 0);
    validate_document(&report);
    assert_eq!(report["schema_version"], 5, "{report}");
    assert_eq!(report["command"], "change save");
    assert_eq!(report["outcome"], "done");
    assert_eq!(report["error"], serde_json::Value::Null);
    let item = &report["data"]["items"][0];
    assert_eq!(item["repo"], ".");
    assert_eq!(item["dry_run"], false);
    let row = &item["changes"][0];
    assert_eq!(row["change"], id);
    assert_eq!(row["before"], base);
    assert_eq!(row["after"], head);
    assert_eq!(row["base"], base);
    assert_eq!(row["patch_set"], format!("{id}/1"));
    assert_eq!(row["kind"], "commit");
    assert_eq!(report["writes"], json!(["local-ref", "file"]));
    assert!(report.get("change").is_none());
    assert!(report.get("undo").is_none());

    let again = json(&ws, &["save", &id], 0);
    validate_document(&again);
    assert_eq!(again["outcome"], "ok");
    assert_eq!(again["writes"], json!([]));
    let refused = json(&fx.path, &["save", "G000000000001"], 1);
    validate_document(&refused);
    assert_eq!(refused["schema_version"], 5);
    assert_eq!(refused["outcome"], "refused");
    assert_eq!(refused["data"], serde_json::Value::Null);
    assert!(!refused["error"]["next"][0]["command"]
        .as_str()
        .unwrap()
        .is_empty());
}
