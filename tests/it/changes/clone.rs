//! `stw clone`: `git clone` with passed-through options, then the data records, and `.worktrees/` in
//! `info/exclude`. Local bare repositories are the remotes; nothing asks the network.
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{json, Value};

use super::change::{fixture, git};
use super::data_store::data;
use crate::common::Fx;

/// A bare remote with one commit on main; `one` is the working repository that fills it.
fn remote() -> (tempfile::TempDir, PathBuf, Fx) {
    let keep = tempfile::tempdir().unwrap();
    let bare = keep.path().join("origin.git");
    std::fs::create_dir(&bare).unwrap();
    git(&bare, &["init", "-q", "--bare", "-b", "main"]);
    let one = fixture();
    one.set_origin_url(bare.to_str().unwrap());
    git(&one.path, &["push", "-q", "origin", "HEAD:refs/heads/main"]);
    (keep, bare, one)
}

/// `stw clone ARGS` in `dir`: exit code, standard output, standard error.
fn clone(dir: &Path, args: &[&str]) -> (i32, String, String) {
    assert!(dir.is_absolute(), "unconfined");
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(dir)
        .stdin(Stdio::null())
        .arg("clone")
        .args(args)
        .output()
        .unwrap();
    (
        out.status.code().unwrap(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn clone_json(dir: &Path, args: &[&str]) -> (i32, Value) {
    let mut args = args.to_vec();
    args.push("--json");
    let (code, out, err) = clone(dir, &args);
    let doc: Value = serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}: {out:?} {err:?}"));
    assert_eq!(doc["schema_version"], 5, "{doc}");
    assert_eq!(doc["command"], "clone");
    jsonschema::validator_for(&stw_model::schema::setup_output("clone", true))
        .unwrap()
        .validate(&doc)
        .unwrap();
    (code, doc)
}

fn exclude(clone: &Path) -> String {
    std::fs::read_to_string(clone.join(".git/info/exclude")).unwrap_or_default()
}

#[test]
fn a_clone_brings_the_data_records_in_and_excludes_the_worktrees_directory() {
    let (_keep, bare, one) = remote();
    data(&one.path, &["append", "backlog", "B-1"], r#"{"n":1}"#);
    data(&one.path, &["append", "dayboard", "today"], "{}");
    data(&one.path, &["push", "--data"], "");
    let work = tempfile::tempdir().unwrap();
    let (code, doc) = clone_json(work.path(), &[bare.to_str().unwrap(), "out"]);
    assert_eq!(code, 0, "{doc}");
    assert_eq!(doc["outcome"], "done");
    assert_eq!(doc["writes"], json!(["clone"]));
    let item = &doc["data"]["items"][0];
    assert_eq!(item["repo"], ".");
    assert_eq!(item["dry_run"], false);
    assert_eq!(item["changes"], json!([]));
    assert_eq!(item["dir"]["path"], "out");
    assert!(doc.get("dir").is_none());
    assert_eq!(
        doc["data"]["items"][0]["updated"],
        json!(["backlog/B-1"]),
        "{doc}"
    );
    let out = work.path().join("out");
    assert!(out.join("a").is_file(), "the work tree is checked out");
    let (_, doc) = data(&out, &["read", "backlog", "B-1"], "");
    assert_eq!(doc["data"]["events"], json!([{"n": 1}]));
    let (_, doc) = data(&out, &["list"], "");
    assert_eq!(
        doc["data"]["items"].as_array().unwrap().len(),
        1,
        "no local record: {doc}"
    );
    assert_eq!(git(&out, &["for-each-ref", "refs/stw/data-incoming"]), "");
    assert!(
        exclude(&out).lines().any(|l| l == ".worktrees/"),
        "{}",
        exclude(&out)
    );
    // no identity or hook setting was written to the clone
    let config = std::fs::read_to_string(out.join(".git/config")).unwrap();
    for key in ["[user]", "hooksPath", "[credential", "safe"] {
        assert!(!config.contains(key), "{key} in {config}");
    }
}

#[test]
fn a_clone_names_the_address_without_its_parameters() {
    let (keep, bare, _one) = remote();
    let named = keep.path().join("o.git?key=zzz");
    std::fs::rename(&bare, &named).unwrap();
    let work = tempfile::tempdir().unwrap();
    let (code, out, err) = clone(work.path(), &[named.to_str().unwrap(), "copy"]);
    assert_eq!(code, 0, "{out} {err}");
    assert!(!out.contains("zzz"), "{out}");
    assert!(out.contains("o.git?key=*** into"), "{out}");
}

#[test]
fn the_folder_of_an_address_has_no_parameters_and_is_the_one_printed() {
    let (keep, bare, _one) = remote();
    let named = keep.path().join("o.git?key=zzz");
    std::fs::rename(&bare, &named).unwrap();
    let address = format!("file://{}", named.display());
    for json in [false, true] {
        let work = tempfile::tempdir().unwrap();
        let folder = work.path().canonicalize().unwrap().join("o");
        if json {
            let (code, doc) = clone_json(work.path(), &[&address]);
            assert_eq!(code, 0, "{doc}");
            let dir = doc["data"]["items"][0]["dir"].to_string();
            assert!(!dir.contains("zzz") && !dir.contains("***"), "{doc}");
        } else {
            let (code, out, err) = clone(work.path(), &[&address]);
            assert_eq!(code, 0, "{out} {err}");
            assert!(!out.contains("zzz"), "{out}");
            assert!(
                out.contains(&format!("into {}\n", folder.display())),
                "{out}"
            );
        }
        assert!(folder.join("a").is_file());
    }
    // A local path keeps its name, and the text names the folder that is there.
    let work = tempfile::tempdir().unwrap();
    let (code, out, err) = clone(work.path(), &[named.to_str().unwrap()]);
    assert_eq!(code, 0, "{out} {err}");
    assert!(work.path().join("o.git?key=zzz").exists() || work.path().join("o?key=zzz").exists());
    assert!(out.contains("?key=zzz\n"), "{out}");
}

#[test]
fn a_refused_address_is_not_printed() {
    let work = tempfile::tempdir().unwrap();
    for json in [false, true] {
        let mut args = vec!["https://host/x?key=zzz\nmore=zzz"];
        if json {
            args.push("--json");
        }
        let (code, out, err) = clone(work.path(), &args);
        assert_eq!(code, 2, "{out} {err}");
        assert!(!out.contains("zzz") && !err.contains("zzz"), "{out} {err}");
    }
}

#[test]
fn a_local_path_with_a_colon_keeps_its_name() {
    let (keep, bare, _one) = remote();
    std::fs::rename(&bare, keep.path().join("a:b?c=d")).unwrap();
    let (code, out, err) = clone(keep.path(), &["a:b?c=d"]);
    assert_eq!(code, 0, "{out} {err}");
    assert!(keep.path().join("b?c=d/a").is_file(), "{out}");
}

#[test]
fn a_value_that_is_no_remote_name_is_not_printed() {
    let (_keep, _bare, one) = remote();
    let value = "https://user:zzz@host/r.git?key=zzz";
    let commands: [&[&str]; 2] = [
        &["data", "fetch", "--remote", value],
        &["clone", "--origin", value, "https://host/r.git", "copy"],
    ];
    for command in commands {
        for json in [false, true] {
            let out = Command::new(env!("CARGO_BIN_EXE_stw"))
                .current_dir(&one.path)
                .stdin(Stdio::null())
                .args(command)
                .args(json.then_some("--json"))
                .output()
                .unwrap();
            let shown = format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            assert_eq!(out.status.code(), Some(2), "{command:?}: {shown}");
            assert!(shown.contains("no remote name"), "{command:?}: {shown}");
            assert!(!shown.contains("zzz"), "{command:?}: {shown}");
        }
    }
}

#[test]
fn a_remote_without_data_records_is_no_error() {
    let (_keep, bare, _one) = remote();
    let work = tempfile::tempdir().unwrap();
    let (code, out, err) = clone(work.path(), &[bare.to_str().unwrap(), "plain"]);
    assert_eq!(code, 0, "{out} {err}");
    assert!(out.contains("no stw data on the remote"), "{out}");
    assert!(work.path().join("plain/a").is_file());
    assert!(exclude(&work.path().join("plain")).contains(".worktrees/"));
}

#[test]
fn the_directory_defaults_to_the_name_of_the_remote_and_the_remote_name_follows_origin() {
    let (_keep, bare, one) = remote();
    data(&one.path, &["append", "decisions", "D-1"], "{}");
    data(&one.path, &["push", "--data"], "");
    let work = tempfile::tempdir().unwrap();
    let (code, doc) = clone_json(work.path(), &["--origin", "up", bare.to_str().unwrap()]);
    assert_eq!(code, 0, "{doc}");
    let out = work.path().join("origin");
    assert!(out.join("a").is_file(), "{doc}");
    assert_eq!(doc["data"]["items"][0]["remote"], "up", "{doc}");
    assert_eq!(
        doc["data"]["items"][0]["updated"],
        json!(["decisions/D-1"]),
        "{doc}"
    );
    assert_eq!(git(&out, &["remote"]), "up");
}

#[test]
fn a_depth_clone_warns_that_the_data_records_may_be_incomplete() {
    let (_keep, bare, one) = remote();
    data(&one.path, &["append", "backlog", "B-2"], "{}");
    data(&one.path, &["push", "--data"], "");
    let work = tempfile::tempdir().unwrap();
    let url = format!("file://{}", bare.display());
    let (code, doc) = clone_json(work.path(), &["--depth", "1", &url, "shallow"]);
    assert_eq!(code, 0, "{doc}");
    let warnings = doc["data"]["items"][0]["warnings"].to_string();
    assert!(
        warnings.contains("--depth") && warnings.contains("incomplete"),
        "{doc}"
    );
    let out = work.path().join("shallow");
    assert_eq!(git(&out, &["rev-parse", "--is-shallow-repository"]), "true");
    assert_eq!(
        doc["data"]["items"][0]["updated"],
        json!(["backlog/B-2"]),
        "{doc}"
    );
    // a full clone has no warning
    let (code, doc) = clone_json(work.path(), &[bare.to_str().unwrap(), "full"]);
    assert_eq!(
        (code, &doc["data"]["items"][0]["warnings"]),
        (0, &json!([])),
        "{doc}"
    );
}

#[test]
fn clone_passes_branch_single_branch_filter_and_no_tags() {
    let (_keep, bare, one) = remote();
    git(&one.path, &["branch", "other"]);
    git(&one.path, &["tag", "-a", "-m", "test tag", "kept-tag"]);
    git(&one.path, &["push", "-q", "origin", "other", "kept-tag"]);
    git(&bare, &["config", "uploadpack.allowFilter", "true"]);
    let work = tempfile::tempdir().unwrap();
    let url = format!("file://{}", bare.display());
    let (code, doc) = clone_json(
        work.path(),
        &[
            "--branch",
            "other",
            "--single-branch",
            "--filter",
            "blob:none",
            "--no-tags",
            &url,
            "out",
        ],
    );
    assert_eq!(code, 0, "{doc}");
    let out = work.path().join("out");
    assert_eq!(git(&out, &["branch", "--show-current"]), "other");
    assert_eq!(
        git(&out, &["config", "--get", "remote.origin.fetch"]),
        "+refs/heads/other:refs/remotes/origin/other"
    );
    assert_eq!(
        git(
            &out,
            &["config", "--get", "remote.origin.partialclonefilter"]
        ),
        "blob:none"
    );
    assert_eq!(git(&out, &["tag", "--list"]), "");
}

#[test]
fn a_shallow_since_clone_names_the_warning() {
    let (_keep, bare, _one) = remote();
    let work = tempfile::tempdir().unwrap();
    let url = format!("file://{}", bare.display());
    let (code, doc) = clone_json(work.path(), &["--shallow-since", "1970-01-01", &url, "out"]);
    assert_eq!(code, 0, "{doc}");
    let warnings = doc["data"]["items"][0]["warnings"].to_string();
    assert!(
        warnings.contains("--shallow-since") && warnings.contains("incomplete"),
        "{doc}"
    );
}

#[test]
fn an_existing_directory_is_an_error_as_with_git_and_stays_as_it_was() {
    let (_keep, bare, _one) = remote();
    let work = tempfile::tempdir().unwrap();
    let taken = work.path().join("taken");
    std::fs::create_dir(&taken).unwrap();
    std::fs::write(taken.join("mine"), "x").unwrap();
    let (code, out, err) = clone(work.path(), &[bare.to_str().unwrap(), "taken"]);
    assert_eq!(code, 1, "{out}");
    assert!(err.contains("already exists"), "{err}");
    assert_eq!(std::fs::read_to_string(taken.join("mine")).unwrap(), "x");
    assert!(!taken.join(".git").exists());
    let (rc, doc) = clone_json(work.path(), &[bare.to_str().unwrap(), "taken"]);
    assert_eq!(rc, 1);
    assert_eq!(doc["outcome"], "failed");
    assert!(doc["data"].is_null());
    assert_eq!(doc["writes"], json!([]));
    assert_eq!(doc["error"]["code"], "clone-failed");
}

#[test]
fn a_failed_data_fetch_keeps_the_clone_and_names_the_way_to_catch_up() {
    let (_keep, bare, one) = remote();
    // a record ref that names a commit whose tree is no event list
    git(
        &one.path,
        &["push", "-q", "origin", "HEAD:refs/stw/data/backlog/BAD"],
    );
    let work = tempfile::tempdir().unwrap();
    let (code, doc) = clone_json(work.path(), &[bare.to_str().unwrap(), "kept"]);
    assert_eq!(code, 1, "{doc}");
    assert_eq!(doc["outcome"], "failed");
    assert_eq!(doc["writes"], json!(["clone"]));
    assert_eq!(doc["data"]["items"][0]["dir"]["path"], "kept");
    assert_eq!(doc["error"]["repo"], ".");
    assert_eq!(doc["error"]["next"][0]["command"], "stw data fetch -C kept");
    assert_eq!(doc["error"]["code"], "data-fetch-failed", "{doc}");
    let message = doc["error"]["message"].as_str().unwrap();
    assert!(message.contains("stw data fetch"), "{message}");
    let out = work.path().join("kept");
    assert!(out.join("a").is_file(), "the clone stays");
    assert!(
        exclude(&out).contains(".worktrees/"),
        "the exclude is written before the fetch"
    );
    assert_eq!(git(&out, &["for-each-ref", "refs/stw/data-incoming"]), "");
}

#[test]
fn an_option_that_stw_does_not_pass_through_is_a_usage_error() {
    let (_keep, bare, _one) = remote();
    let work = tempfile::tempdir().unwrap();
    for bad in [
        "--upload-pack=touch x",
        "--config=core.hooksPath=/tmp",
        "--template=/tmp",
    ] {
        let (code, _, _) = clone(work.path(), &[bad, bare.to_str().unwrap(), "no"]);
        assert_eq!(code, 2, "{bad}");
    }
    // a URL or directory that starts with a dash is not taken for an option
    let (code, _, _) = clone(work.path(), &["--", "-oops", "no"]);
    assert_ne!(code, 0);
    assert!(!work.path().join("no").exists());
}

#[test]
fn a_clone_reports_a_skipped_legacy_record_and_keeps_other_records() {
    let (_keep, bare, one) = remote();
    assert_eq!(data(&one.path, &["append", "backlog", "LARGE"], "{}").0, 0);
    super::data_store::legacy_large_event(&one.path, "LARGE");
    assert_eq!(data(&one.path, &["append", "backlog", "SMALL"], "{}").0, 0);
    assert_eq!(data(&one.path, &["push", "--data"], "").0, 0);
    let work = tempfile::tempdir().unwrap();
    let (code, doc) = clone_json(work.path(), &[bare.to_str().unwrap(), "out"]);
    assert_eq!(code, 0, "{doc}");
    assert_eq!(
        doc["data"]["items"][0]["updated"],
        json!(["backlog/SMALL"]),
        "{doc}"
    );
    assert_eq!(
        doc["data"]["items"][0]["oversized"],
        json!(["backlog/LARGE"]),
        "{doc}"
    );
    let (code, text, err) = clone(work.path(), &[bare.to_str().unwrap(), "text"]);
    assert_eq!(code, 0, "{text} {err}");
    assert!(
        text.contains("backlog/LARGE") && text.contains("1 MiB"),
        "{text}"
    );
    let out = work.path().join("out");
    assert_eq!(
        git(
            &out,
            &["for-each-ref", "--format=%(refname)", "refs/stw/data/"]
        ),
        "refs/stw/data/backlog/SMALL"
    );
}

#[test]
fn invalid_directory_is_refused_and_a_failed_git_clone_is_a_failure() {
    let work = tempfile::tempdir().unwrap();
    let missing = work.path().join("missing");
    let src = missing.to_str().unwrap();
    for json in [false, true] {
        let mut bad_directory = vec!["-C", src, src, "out"];
        let mut failed_clone = vec![src, "out"];
        if json {
            bad_directory.push("--json");
            failed_clone.push("--json");
        }
        let (code, out, err) = clone(work.path(), &bad_directory);
        assert_eq!(code, 2, "{out} {err}");
        let (code, out, err) = clone(work.path(), &failed_clone);
        assert_eq!(code, 1, "{out} {err}");
        assert!(!work.path().join("out").exists());
    }
}
