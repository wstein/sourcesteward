//! Commit-scoped model checks use unsaved Git objects, independent of any CLI view.
mod common;
use common::Fx;
use serde_json::{json, Value};
use stw::inspection;
use stw_model::Known;

fn value<T: serde::Serialize>(result: Known<T>) -> Value {
    let Known::Ok { value } = result else {
        panic!("expected readable history")
    };
    serde_json::to_value(value).unwrap()
}

fn file<'a>(diff: &'a Value, path: &str) -> &'a Value {
    diff["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["path"] == path)
        .unwrap()
}

#[test]
fn files_preserve_both_hashes_renames_binary_counts_and_gitlinks() {
    let fx = Fx::new();
    let base = fx.commit(
        None,
        &[
            ("before", Some("same\n")),
            ("gone", Some("gone\n")),
            ("edit", Some("one\n")),
        ],
        "base",
    );
    let tip = fx.commit(
        Some(base),
        &[
            ("before", None),
            ("after", Some("same\n")),
            ("gone", None),
            ("edit", Some("two\n")),
            ("bin", Some("a\0b")),
        ],
        "changes",
    );
    let repo = fx.repo();
    let diff = value(inspection::diff(&repo, Some(base), tip, 0).unwrap());
    assert_eq!(diff["files"].as_array().unwrap().len(), 4);
    let renamed = file(&diff, "after");
    assert_eq!(renamed["old_path"], json!({"path":"before"}));
    assert_eq!(renamed["status"], "renamed");
    assert_eq!(renamed["old"], renamed["new"]);
    let edit = file(&diff, "edit");
    assert_eq!(edit["old"], repo.write_blob(b"one\n").unwrap().to_string());
    assert_eq!(edit["new"], repo.write_blob(b"two\n").unwrap().to_string());
    assert_eq!(edit["added"], 1);
    assert_eq!(edit["removed"], 1);
    let gone = file(&diff, "gone");
    assert_eq!(gone["status"], "deleted");
    assert_eq!(gone["new"], Value::Null);
    assert_eq!(gone["removed"], 1);
    let binary = file(&diff, "bin");
    assert_eq!(binary["status"], "added");
    assert_eq!(binary["binary"], true);
    assert_eq!(binary["added"], Value::Null);
    assert_eq!(binary["removed"], Value::Null);
    let sub = fx.commit_gitlink(tip, "sub", base, "submodule");
    let changed = fx.commit_gitlink(sub, "sub", tip, "update");
    let diff = value(inspection::diff(&fx.repo(), Some(sub), changed, 0).unwrap());
    assert_eq!(file(&diff, "sub")["kind"], "repository");
    assert_eq!(file(&diff, "sub")["old"], base.to_string());
    assert_eq!(file(&diff, "sub")["new"], tip.to_string());
}

#[test]
fn type_and_mode_changes_keep_both_sides_and_paths_keep_their_bytes() {
    use gix::objs::tree::EntryKind;
    let fx = Fx::new();
    let base = fx.commit(
        None,
        &[("file", Some("target")), ("script", Some("go"))],
        "init",
    );
    let repo = fx.repo();
    let mut commit = repo
        .find_commit(base)
        .unwrap()
        .decode()
        .unwrap()
        .into_owned()
        .unwrap();
    let mut editor = repo.edit_tree(commit.tree).unwrap();
    editor
        .upsert(
            "file",
            EntryKind::Link,
            repo.write_blob(b"target").unwrap().detach(),
        )
        .unwrap();
    editor
        .upsert(
            "script",
            EntryKind::BlobExecutable,
            repo.write_blob(b"go").unwrap().detach(),
        )
        .unwrap();
    commit.tree = editor.write().unwrap().detach();
    commit.parents = vec![base].into();
    let tip = repo.write_object(&commit).unwrap().detach();
    let raw = fx.commit_bytes_path(tip, b"\xff", b"bad name");
    let diff = value(inspection::diff(&fx.repo(), Some(base), raw, 0).unwrap());
    assert_eq!(diff["files"].as_array().unwrap().len(), 3);
    let link = file(&diff, "file");
    assert_eq!(link["kind"], "link");
    assert_eq!(link["status"], "type-changed");
    assert_eq!(link["old"], repo.write_blob(b"target").unwrap().to_string());
    assert_eq!(link["new"], link["old"]);
    assert_eq!(file(&diff, "script")["status"], "mode");
    assert_eq!(file(&diff, "�")["path_bytes"], "/w==");
}

#[test]
fn hunks_use_git_ranges_and_never_cut_off_counts_or_files() {
    let fx = Fx::new();
    let base = fx.commit(
        None,
        &[("file", Some("0\n1\n2\n3\n4\n5\n6\n7\n8\n9\n"))],
        "base",
    );
    let tip = fx.commit(
        Some(base),
        &[("file", Some("first\n1\n2\n3\n4\n5\n6\n7\n8\nlast\n"))],
        "edit",
    );
    let repo = fx.repo();
    let full = value(inspection::diff(&repo, Some(base), tip, 10).unwrap());
    assert_eq!(full["from"], base.to_string());
    assert_eq!(full["to"], tip.to_string());
    assert_eq!(full["cut"], false);
    assert_eq!(full["hunks"].as_array().unwrap().len(), 2);
    assert_eq!(full["hunks"][0]["old_start"], 1);
    assert_eq!(full["hunks"][1]["new_start"], 7);
    assert_eq!(
        full["hunks"][0]["lines"][0],
        json!({"kind":"removed","text":"0\n"})
    );
    assert_eq!(
        full["hunks"][0]["lines"][1],
        json!({"kind":"added","text":"first\n"})
    );
    assert_eq!(
        full["hunks"][0]["lines"][2],
        json!({"kind":"context","text":"1\n"})
    );
    let cut = value(inspection::diff(&repo, Some(base), tip, 1).unwrap());
    assert_eq!(cut["cut"], true);
    assert_eq!(cut["hunks"], json!([full["hunks"][0]]));
    assert_eq!(cut["files"], full["files"]);
    assert_eq!(cut["files"][0]["added"], 2);
    assert_eq!(cut["files"][0]["removed"], 2);
    let root = value(inspection::diff(&repo, None, base, 1).unwrap());
    assert_eq!(root["from"], Value::Null);
    assert_eq!(root["hunks"][0]["old_start"], 0);
    assert_eq!(root["hunks"][0]["new_start"], 1);
    assert_eq!(root["cut"], false);
}
