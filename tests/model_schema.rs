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

#[test]
fn inspection_schemas_distinguish_immutable_objects_from_checkout_facts() {
    let files = schema::files();
    let schema = |name: &str| {
        &files
            .iter()
            .find(|(path, _)| *path == name)
            .unwrap_or_else(|| panic!("missing {name}"))
            .1
    };
    let commit = &schema("model/1/commit.json")["properties"];
    let brief = &schema("model/1/commit-brief.json")["properties"];
    let mut fixed = commit.clone();
    assert!(fixed.as_object_mut().unwrap().remove("files").is_some());
    assert_eq!(&fixed, brief);
    for key in ["refs", "change"] {
        assert!(commit.get(key).is_none());
        assert!(schema("model/1/commit-item.json")["properties"]
            .get(key)
            .is_some());
    }
    let file = schema("model/1/file-change.json");
    let valid = json!({"path":"bin","old_path":null,"kind":"file","status":"added","old":null,"new":"abc","added":null,"removed":null,"binary":true});
    let validator = jsonschema::validator_for(file).unwrap();
    assert!(validator.is_valid(&valid));
    for field in ["old", "new", "old_path", "binary"] {
        let mut missing = valid.clone();
        missing.as_object_mut().unwrap().remove(field);
        assert!(!validator.is_valid(&missing));
    }
    let diff = schema("model/1/diff.json");
    let mut empty = json!({"from":null,"to":"abc","files":[],"hunks":[],"cut":false});
    let validator = jsonschema::validator_for(diff).unwrap();
    assert!(validator.is_valid(&empty));
    empty.as_object_mut().unwrap().remove("cut");
    assert!(!validator.is_valid(&empty));
}

#[test]
fn operation_and_step_schemas_keep_scope_sources_and_undo_links_explicit() {
    let files = schema::files();
    let check = |path: &str| {
        jsonschema::validator_for(
            &files
                .iter()
                .find(|(key, _)| *key == path)
                .unwrap_or_else(|| panic!("missing {path}"))
                .1,
        )
        .unwrap()
    };
    let operation = check("model/1/operation.json");
    let step = check("model/1/step.json");
    let mut op = json!({"id":"undo-20261227T110400Z-0c11aa93d2f7","repo":".","command":"undo","args":["undo"],"at":"2026-12-27T11:04:00Z","by":{"state":"unknown","reason":"not-recorded"},"state":"completed","refs":[],"can_undo":"already-undone","undone_by":null,"undo_of":"stack-20261227T110000Z-0c11aa9322aa","notes":[]});
    op["worktree"] = json!(".");
    op["refs"] = json!([{"ref":"refs/heads/topic","before":"abc","after":"def","state":"completed","files":"moved","kind":null}]);
    for key in ["files", "kind"] {
        let field = op["refs"][0].as_object_mut().unwrap().remove(key).unwrap();
        assert!(!operation.is_valid(&op), "missing {key}");
        op["refs"][0][key] = field;
    }
    assert!(operation.is_valid(&op));
    op.as_object_mut().unwrap().remove("by");
    assert!(!operation.is_valid(&op));
    let mut history = json!({"id":"s-5f84310b118e","repo":"projects/tool","scope":"clone","at":"2026-12-27T10:30:00Z","kind":"rebase","text":"rebase onto main","sources":["reflog","hook"],"worktree":".","change":null,"head":{"old":"old","new":"new"},"moves":[{"ref":"refs/heads/topic","old":"old","new":"new"}],"operation":null,"left_behind":{"count":2,"kind":"replaced"},"gap":null});
    assert!(step.is_valid(&history));
    for field in ["moves", "sources", "gap", "scope", "left_behind"] {
        let missing = history.as_object_mut().unwrap().remove(field).unwrap();
        assert!(!step.is_valid(&history), "{field}");
        history[field] = missing;
    }
}
