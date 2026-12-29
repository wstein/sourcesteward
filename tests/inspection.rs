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

#[test]
fn merge_uses_the_first_parent_and_keeps_all_parent_ids_and_the_original_trailers() {
    let fx = Fx::new();
    let left = fx.commit(None, &[("left", Some("left"))], "first");
    let right = fx.commit(None, &[("right", Some("right"))], "second");
    let message="Merge work\n\nStw-Id: ABCDEFGHJKMN\nbody text\n\nCo-authored-by: Jo <jo@example.org>\nStw-Id: K7M39QW2X4TB\n";
    let oid = fx.commit_with_parents(
        vec![left, right],
        Some(left),
        &[("right", Some("right"))],
        message,
    );
    let repo = fx.repo();
    let commit = value(inspection::commit(&repo, stw_model::Repo("lib".into()), oid).unwrap());
    assert_eq!(commit["repo"], "lib");
    assert_eq!(
        commit["parents"],
        json!([left.to_string(), right.to_string()])
    );
    assert_eq!(commit["title"], "Merge work");
    assert_eq!(commit["body"], message.split_once("\n\n").unwrap().1);
    assert_eq!(commit["trailer_change"], "K7M39QW2X4TB");
    assert_eq!(commit["co_authors"], json!(["Jo <jo@example.org>"]));
    assert_eq!(commit["author"], "T <t@example.com>");
    assert_eq!(commit["committer"], "T <t@example.com>");
    assert!(commit["authored_at"].as_str().unwrap().ends_with('Z'));
    assert_eq!(commit["files"].as_array().unwrap().len(), 1);
    assert_eq!(file(&commit, "right")["status"], "added");
    let diff = value(inspection::patch(&repo, oid, 1).unwrap());
    assert_eq!(diff["from"], left.to_string());
    assert_eq!(diff["files"], commit["files"]);
    let validator = jsonschema::validator_for(
        &stw_model::schema::files()
            .into_iter()
            .find(|(name, _)| *name == "model/1/commit.json")
            .unwrap()
            .1,
    )
    .unwrap();
    assert!(validator.is_valid(&commit));
}

#[test]
fn shallow_boundary_is_unknown_even_if_the_parent_object_is_present_then_can_be_read() {
    let fx = Fx::new();
    let base = fx.commit(None, &[("old", Some("base"))], "root");
    let tip = fx.commit(Some(base), &[("new", Some("tip"))], "tip");
    let shallow = fx.path.join(".git/shallow");
    std::fs::write(&shallow, format!("{tip}\n")).unwrap();
    let repo = fx.repo();
    assert!(repo.has_object(base));
    let unknown = json!({"state":"unknown","reason":"shallow"});
    assert_eq!(
        serde_json::to_value(inspection::patch(&repo, tip, 10).unwrap()).unwrap(),
        unknown
    );
    assert_eq!(
        serde_json::to_value(inspection::commit(&repo, stw_model::Repo(".".into()), tip).unwrap())
            .unwrap(),
        unknown
    );
    assert_eq!(
        serde_json::to_value(inspection::diff(&repo, None, tip, 10).unwrap()).unwrap(),
        unknown
    );
    let summary =
        serde_json::to_value(inspection::brief(&repo, stw_model::Repo(".".into()), tip).unwrap())
            .unwrap();
    assert_eq!(summary["parents"], json!([base.to_string()]));
    assert!(summary.get("files").is_none());
    std::fs::remove_file(shallow).unwrap();
    let now = value(inspection::patch(&repo, tip, 10).unwrap());
    assert_eq!(now["from"], base.to_string());
    assert_eq!(now["files"].as_array().unwrap().len(), 1);
}

#[test]
fn undecodable_headers_are_not_returned_as_other_people_or_messages() {
    let fx = Fx::new();
    let tip = fx.commit(None, &[], "root");
    let repo = fx.repo();
    let mut entry = repo
        .find_commit(tip)
        .unwrap()
        .decode()
        .unwrap()
        .into_owned()
        .unwrap();
    let clean = entry.clone();
    for field in ["title", "body", "author", "committer", "co-author"] {
        entry = clean.clone();
        match field {
            "title" => entry.message = b"label-\xff\n".as_slice().into(),
            "body" => entry.message = b"subject\n\ntext-\xfe\n".as_slice().into(),
            "author" => entry.author.name = b"a\xff".as_slice().into(),
            "committer" => entry.committer.email = b"b\xff@e".as_slice().into(),
            _ => {
                entry.message = b"subject\n\nCo-authored-by: J\xff <j@example.org>\n"
                    .as_slice()
                    .into()
            }
        }
        let id = repo.write_object(&entry).unwrap().detach();
        assert!(
            inspection::brief(&repo, stw_model::Repo(".".into()), id).is_err(),
            "{field}"
        );
        assert!(
            inspection::commit(&repo, stw_model::Repo(".".into()), id).is_err(),
            "{field}"
        );
    }
}

#[test]
fn unreadable_hunk_text_is_never_replaced_in_a_complete_diff() {
    let fx = Fx::new();
    let root = fx.commit(None, &[("file", Some("hi\n"))], "root");
    let middle = fx.commit_bytes_path(root, b"broken", b"a\xff\n");
    let tip = fx.commit(
        Some(middle),
        &[("aaa", Some("real �\n")), ("zzz", Some("later\n"))],
        "edit",
    );
    let repo = fx.repo();
    let report = value(inspection::diff(&repo, Some(root), tip, 8).unwrap());
    assert_eq!(report["cut"], true);
    assert_eq!(report["hunks"].as_array().unwrap().len(), 1);
    assert_eq!(report["hunks"][0]["lines"][0]["text"], "real �\n");
    assert_eq!(file(&report, "zzz")["added"], 1);
    let binary = file(&report, "broken");
    assert_eq!(binary["binary"], false);
    assert_eq!(binary["added"], 1);
    assert_eq!(
        binary["new"],
        repo.write_blob(b"a\xff\n").unwrap().to_string()
    );
    let commit = value(inspection::commit(&repo, stw_model::Repo(".".into()), middle).unwrap());
    assert_eq!(file(&report, "broken"), file(&commit, "broken"));
}

#[test]
fn nearby_edits_merge_only_when_context_overlaps() {
    for gap in [4usize, 5, 6, 7] {
        let fx = Fx::new();
        let old = (0..15).map(|i| format!("line {i}\n")).collect::<String>();
        let mut lines = (0..15).map(|i| format!("line {i}\n")).collect::<Vec<_>>();
        lines[2] = "changed first\n".into();
        lines[3 + gap] = "changed second\n".into();
        let base = fx.commit(None, &[("file", Some(&old))], "base");
        let tip = fx.commit(Some(base), &[("file", Some(&lines.concat()))], "tip");
        let diff = value(inspection::diff(&fx.repo(), Some(base), tip, 10).unwrap());
        assert_eq!(
            diff["hunks"].as_array().unwrap().len(),
            if gap <= 6 { 1 } else { 2 },
            "gap {gap}"
        );
    }
}

#[test]
fn binary_on_old_side_is_retained_for_deletion_and_text_replacement() {
    let fx = Fx::new();
    let base = fx.commit(
        None,
        &[("gone", Some("a\0b")), ("text", Some("c\0d"))],
        "base",
    );
    let tip = fx.commit(
        Some(base),
        &[("gone", None), ("text", Some("plain\n"))],
        "tip",
    );
    let diff = value(inspection::diff(&fx.repo(), Some(base), tip, 10).unwrap());
    for path in ["gone", "text"] {
        let row = file(&diff, path);
        assert_eq!(row["binary"], true, "{path}");
        assert_eq!(row["added"], Value::Null, "{path}");
        assert_eq!(row["removed"], Value::Null, "{path}");
    }
}

#[test]
fn multiple_change_trailers_in_the_last_block_are_ambiguous() {
    let fx = Fx::new();
    let tip = fx.commit(
        None,
        &[],
        "subject\n\nStw-Id: P2WQ8F1C0D9E\nStw-Id: K7M39QW2X4TB\n",
    );
    let brief = serde_json::to_value(
        inspection::brief(&fx.repo(), stw_model::Repo(".".into()), tip).unwrap(),
    )
    .unwrap();
    assert_eq!(brief["trailer_change"], Value::Null);
}
