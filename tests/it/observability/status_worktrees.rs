//! `stw status`: changed files per open Change, the attention reason `dirty`, and the `worktrees` list of a
//! repository with the rule that decides which of them are shown.
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

use serde_json::Value;

use crate::changes::change::{commit, fixture, gcommit, git, json as change, start};

fn status_args(fx: &Path, extra: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(fx)
        .args(["status", "--root", fx.to_str().unwrap(), "--offline"])
        .args(extra)
        .output()
        .unwrap()
}

fn repo_json(fx: &Path) -> Value {
    let out = status_args(fx, &["--json"]);
    let doc =
        serde_json::from_slice::<Value>(&out.stdout).unwrap_or_else(|e| panic!("{e}: {out:?}"));
    let mut repo = doc["data"]["repos"][0].clone();
    repo["test_root"] = doc["data"]["root"].clone();
    repo
}

fn item<'a>(repo: &'a Value, id: &str) -> &'a Value {
    repo["changes"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == id)
        .unwrap_or_else(|| panic!("no item {id}: {repo}"))
}

// The human display decision stays internal. Check it on the scan and
// compare its age with the absolute last-used time on the wire.
fn display_row(repo: &Value, row: &Value) -> Value {
    let root = PathBuf::from(repo["test_root"].as_str().unwrap());
    let scan = stw::status::collect_local(
        &stw::repo::RepoRef {
            name: "r".into(),
            path: root.clone(),
        },
        &root,
        &stw::status::StatusOpts {
            worktrees: true,
            ..Default::default()
        },
        None,
    );
    let absolute = root.join(row["path"].as_str().unwrap());
    let raw = scan
        .worktrees_report
        .as_array()
        .unwrap()
        .iter()
        .find(|tree| Path::new(tree["path"].as_str().unwrap()) == absolute)
        .unwrap();
    assert_eq!(row["last_used"], raw["last_used"]);
    raw.clone()
}

fn entry<'a>(repo: &'a Value, path: &Path) -> &'a Value {
    let canon = |p: &Path| crate::changes::change::real(p);
    let want = canon(path);
    repo["worktrees"]
        .as_array()
        .unwrap_or_else(|| panic!("no worktrees: {repo}"))
        .iter()
        .find(|e| {
            canon(&Path::new(repo["test_root"].as_str().unwrap()).join(e["path"].as_str().unwrap()))
                == want
        })
        .unwrap_or_else(|| {
            panic!(
                "no worktree entry for {}: {}",
                path.display(),
                repo["worktrees"]
            )
        })
}

/// A Change with one saved commit; its worktree is clean.
fn saved_change(fx: &Path) -> (String, PathBuf) {
    let (id, ws) = start(fx);
    commit(&ws, "gone.txt", "x\n", &format!("Add\n\nStw-Id: {id}"));
    change(&ws, &["save", &id], 0);
    (id, ws)
}

/// `integ` as the branch that the change is for, so that it can land there.
fn target_integ(fx: &Path, id: &str) {
    git(fx, &["config", "--add", "stw.durableBranches", "integ"]);
    change(fx, &["rebase", id, "--onto", "integ"], 0);
}

fn age(git_dir: &Path, days: u64) {
    let when = SystemTime::now() - Duration::from_secs(days * 86_400 + 600);
    for name in ["logs/HEAD", "HEAD"] {
        if let Ok(f) = fs::OpenOptions::new().write(true).open(git_dir.join(name)) {
            f.set_modified(when).unwrap();
        }
    }
}

fn git_dir_of(fx: &Path, name: &str) -> PathBuf {
    fx.join(".git/worktrees").join(name)
}

fn add_wt(fx: &Path, name: &str, branch: &str) -> PathBuf {
    let dir = fx.parent().unwrap().join(format!(
        "{}-{name}",
        fx.file_name().unwrap().to_string_lossy()
    ));
    git(
        fx,
        &["worktree", "add", "-q", "-b", branch, dir.to_str().unwrap()],
    );
    dir
}

#[test]
fn a_clean_change_reports_zero_dirty_files() {
    let fx = fixture();
    let (id, _) = saved_change(&fx.path);
    let repo = repo_json(&fx.path);
    let dirty = &item(&repo, &id)["worktree"]["files"]["value"];
    assert_eq!(item(&repo, &id)["worktree"]["files"]["state"], "ok");
    assert_eq!(dirty["count"], 0);
    assert_eq!(dirty["items"], serde_json::json!([]));
    assert_eq!(dirty["truncated"], false);
    assert!(!repo["attention"]
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r == "dirty"));
}

#[test]
fn dirty_files_of_a_change_name_each_path_and_status() {
    let fx = fixture();
    let (id, ws) = saved_change(&fx.path);
    // the old name of a rename follows as its own record and must not count as a path (4 bytes or more)
    commit(
        &ws,
        "longoldname.txt",
        "x\n",
        &format!("Long\n\nStw-Id: {id}"),
    );
    fs::write(ws.join("a"), "changed\n").unwrap();
    fs::write(ws.join("fresh.txt"), "n\n").unwrap();
    fs::write(ws.join("added.txt"), "n\n").unwrap();
    git(&ws, &["add", "added.txt"]);
    fs::remove_file(ws.join("gone.txt")).unwrap();
    git(&ws, &["mv", "longoldname.txt", "moved"]);
    let repo = repo_json(&fx.path);
    let dirty = &item(&repo, &id)["worktree"]["files"]["value"];
    let got: Vec<(String, String)> = dirty["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| {
            (
                i["path"].as_str().unwrap().into(),
                i["status"].as_str().unwrap().into(),
            )
        })
        .collect();
    assert_eq!(dirty["count"], 5, "{dirty}");
    for want in [
        ("a", "modified"),
        ("added.txt", "added"),
        ("fresh.txt", "untracked"),
        ("gone.txt", "deleted"),
        ("moved", "renamed"),
    ] {
        assert!(
            got.contains(&(want.0.into(), want.1.into())),
            "{want:?} in {got:?}"
        );
    }
    assert_eq!(dirty["truncated"], false);
    let reasons = repo["attention"].as_array().unwrap();
    assert!(reasons.iter().any(|r| r == "dirty"), "{reasons:?}");
    let raw = stw::status::collect_local(
        &stw::repo::RepoRef {
            name: "r".into(),
            path: fx.path.clone(),
        },
        &fx.path,
        &Default::default(),
        None,
    );
    let change = raw.open_changes["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == id)
        .unwrap();
    assert_eq!(change["dirty_action"], "commit-or-discard");
}

#[test]
fn a_modified_tracked_file_is_status_modified() {
    let fx = fixture();
    let (id, ws) = saved_change(&fx.path);
    fs::write(ws.join("a"), "changed\n").unwrap();
    let dirty = repo_json(&fx.path);
    assert_eq!(
        item(&dirty, &id)["worktree"]["files"]["value"]["items"][0]["status"],
        "modified"
    );
}

#[test]
fn many_dirty_files_are_counted_in_full_and_listed_up_to_the_limit() {
    let fx = fixture();
    let (id, ws) = saved_change(&fx.path);
    for n in 0..60 {
        fs::write(ws.join(format!("f{n:02}")), "x\n").unwrap();
    }
    let repo = repo_json(&fx.path);
    let dirty = &item(&repo, &id)["worktree"]["files"]["value"];
    assert_eq!(dirty["count"], 60);
    assert_eq!(dirty["items"].as_array().unwrap().len(), 50);
    assert_eq!(dirty["truncated"], true);
}

#[test]
fn hostile_dirty_paths_roundtrip_in_json_and_are_escaped_in_text() {
    let fx = fixture();
    let (id, ws) = saved_change(&fx.path);
    fs::write(ws.join("<img src=x onerror=1>\u{202e}gpj.txt"), "x\n").unwrap();
    let repo = repo_json(&fx.path);
    let path = item(&repo, &id)["worktree"]["files"]["value"]["items"][0]["path"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(path, "<img src=x onerror=1>\u{202e}gpj.txt");
    let text = String::from_utf8_lossy(&status_args(&fx.path, &["--long"]).stdout).into_owned();
    assert!(!text.contains('\u{202e}'));
    assert!(text.contains("1 changed file"), "{text}");
}

#[test]
fn the_text_names_the_number_of_changed_files_of_a_change() {
    let fx = fixture();
    let (_, ws) = saved_change(&fx.path);
    fs::write(ws.join("one"), "x\n").unwrap();
    fs::write(ws.join("two"), "x\n").unwrap();
    let text = String::from_utf8_lossy(&status_args(&fx.path, &["--long"]).stdout).into_owned();
    assert!(text.contains("· 2 changed files"), "{text}");
}

#[test]
fn a_change_worktree_is_listed_as_change_and_never_shown() {
    let fx = fixture();
    let (id, ws) = saved_change(&fx.path);
    fs::write(ws.join("one"), "x\n").unwrap();
    let repo = repo_json(&fx.path);
    let e = entry(&repo, &ws);
    assert_eq!(e["kind"], "change");
    assert_eq!(e["change"], id.as_str());
    assert_eq!(e["files"]["value"], 1);
    assert_eq!(e["unsaved"], false);
    assert_eq!(display_row(&repo, e)["shown"], false);
    commit(&ws, "more", "x\n", &format!("More\n\nStw-Id: {id}"));
    let repo = repo_json(&fx.path);
    assert_eq!(entry(&repo, &ws)["unsaved"], true);
    let text = String::from_utf8_lossy(&status_args(&fx.path, &["--long"]).stdout).into_owned();
    assert!(!text.contains("\n    Worktrees\n"), "{text}");
}

#[test]
fn the_main_checkout_is_listed_and_never_shown() {
    let fx = fixture();
    let repo = repo_json(&fx.path);
    let e = entry(&repo, &fx.path);
    assert_eq!(e["kind"], "main-checkout");
    assert_eq!(display_row(&repo, e)["shown"], false);
}

#[test]
fn a_clean_young_worktree_without_a_change_is_not_shown() {
    let fx = fixture();
    let dir = add_wt(&fx.path, "young", "topic");
    let repo = repo_json(&fx.path);
    let e = entry(&repo, &dir);
    assert_eq!(display_row(&repo, e)["shown"], false);
    assert_eq!(e["files"]["value"], 0);
    assert_eq!(display_row(&repo, e)["age_days"], 0);
    assert_eq!(e["branch"], "refs/heads/topic");
    assert_eq!(e["head"].as_str().unwrap().len(), 40);
    let text = String::from_utf8_lossy(&status_args(&fx.path, &["--long"]).stdout).into_owned();
    assert!(!text.contains("\n    Worktrees\n"), "{text}");
}

#[test]
fn a_clean_worktree_without_a_change_is_shown_from_seven_days_of_age() {
    let fx = fixture();
    let six = add_wt(&fx.path, "six", "six");
    let seven = add_wt(&fx.path, "seven", "seven");
    age(
        &git_dir_of(&fx.path, six.file_name().unwrap().to_str().unwrap()),
        6,
    );
    age(
        &git_dir_of(&fx.path, seven.file_name().unwrap().to_str().unwrap()),
        7,
    );
    let repo = repo_json(&fx.path);
    assert_eq!(display_row(&repo, entry(&repo, &six))["shown"], false);
    assert_eq!(display_row(&repo, entry(&repo, &six))["age_days"], 6);
    assert_eq!(display_row(&repo, entry(&repo, &seven))["shown"], true);
    assert_eq!(display_row(&repo, entry(&repo, &seven))["age_days"], 7);
    let text = String::from_utf8_lossy(&status_args(&fx.path, &["--long"]).stdout).into_owned();
    assert!(text.contains("\n    Worktrees\n"), "{text}");
    assert!(text.contains("7 days old"), "{text}");
}

#[test]
fn a_dirty_worktree_without_a_change_is_shown() {
    let fx = fixture();
    let dir = add_wt(&fx.path, "dirty", "dirty");
    fs::write(dir.join("loose"), "x\n").unwrap();
    let repo = repo_json(&fx.path);
    let e = entry(&repo, &dir);
    assert_eq!(display_row(&repo, e)["shown"], true);
    assert_eq!(e["files"]["value"], 1);
    assert!(
        !repo["attention"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r == "dirty"),
        "only Change worktrees count"
    );
}

#[test]
fn the_worktree_of_a_closed_change_is_kind_trash_and_shown() {
    let fx = fixture();
    let (id, ws) = saved_change(&fx.path);
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .args(["change", "abandon", &id])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert!(!ws.exists());
    let repo = repo_json(&fx.path);
    let trash: Vec<&Value> = repo["worktrees"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["kind"] == "trash")
        .collect();
    assert_eq!(trash.len(), 1, "{}", repo["worktrees"]);
    assert_eq!(display_row(&repo, trash[0])["shown"], true);
    assert!(trash[0]["path"]
        .as_str()
        .unwrap()
        .contains(".worktrees/.trash/"));
}

#[test]
fn a_leftover_worktree_of_a_closed_change_is_shown() {
    let fx = fixture();
    let (id, ws) = saved_change(&fx.path);
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .args(["change", "abandon", &id])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    // a checkout of its own at the old place: the folder name is the id of a closed Change
    git(
        &fx.path,
        &["worktree", "add", "-q", "--detach", ws.to_str().unwrap()],
    );
    let repo = repo_json(&fx.path);
    let e = entry(&repo, &ws);
    assert_eq!(e["kind"], "closed-change");
    assert_eq!(e["change"], id.as_str());
    assert_eq!(display_row(&repo, e)["shown"], true);
}

#[test]
fn a_worktree_whose_directory_is_gone_is_kind_missing_and_shown() {
    let fx = fixture();
    let dir = add_wt(&fx.path, "gone", "gone");
    fs::remove_dir_all(&dir).unwrap();
    let repo = repo_json(&fx.path);
    let e = entry(&repo, &dir);
    assert_eq!(e["kind"], "missing");
    assert_eq!(display_row(&repo, e)["shown"], true);
    assert!(e["files"]["state"] == "unknown");
}

#[test]
fn a_fresh_branch_is_kind_unknown_even_with_an_open_change() {
    let fx = fixture();
    let (_, ws) = saved_change(&fx.path);
    let dir = add_wt(&fx.path, "int", "integ");
    let repo = repo_json(&fx.path);
    assert_eq!(entry(&repo, &dir)["kind"], "unknown");

    let head = git(&ws, &["rev-parse", "HEAD"]);
    git(&dir, &["merge", "--ff-only", &head]);
    let repo = repo_json(&fx.path);
    assert_eq!(entry(&repo, &dir)["kind"], "unknown");
}

#[test]
fn an_earlier_landing_on_main_does_not_discharge_the_reopened_change() {
    let fx = fixture();
    let dir = add_wt(&fx.path, "int", "integ");
    let (id, ws) = saved_change(&fx.path);
    target_integ(&fx.path, &id);
    change(&fx.path, &["land", &id, "--into", "integ"], 0);
    git(&fx.path, &["merge", "--ff-only", "integ"]);
    change(&fx.path, &["reopen", &id], 0);
    commit(&ws, "second", "two", &format!("Second\n\nStw-Id: {id}"));
    change(&ws, &["save", &id], 0);
    change(&fx.path, &["land", &id, "--into", "integ"], 0);
    assert_eq!(entry(&repo_json(&fx.path), &dir)["kind"], "integration");
    git(&fx.path, &["merge", "--ff-only", "integ"]);
    assert_eq!(entry(&repo_json(&fx.path), &dir)["kind"], "unknown");
}

#[test]
fn one_of_two_landed_commits_on_main_still_leaves_integration_work() {
    let fx = fixture();
    let dir = add_wt(&fx.path, "int", "integ");
    let (id, ws) = saved_change(&fx.path);
    let first = git(&ws, &["rev-parse", "HEAD"]);
    commit(&ws, "second", "two", &format!("Second\n\nStw-Id: {id}"));
    change(&ws, &["save", &id], 0);
    target_integ(&fx.path, &id);
    change(&fx.path, &["land", &id, "--into", "integ"], 0);
    git(&fx.path, &["merge", "--ff-only", &first]);
    assert_eq!(entry(&repo_json(&fx.path), &dir)["kind"], "integration");
    git(&fx.path, &["merge", "--ff-only", "integ"]);
    assert_eq!(entry(&repo_json(&fx.path), &dir)["kind"], "unknown");
}

#[test]
fn a_commit_on_main_with_the_change_id_and_another_patch_does_not_discharge_the_landing() {
    let fx = fixture();
    let dir = add_wt(&fx.path, "int", "integ");
    let (id, _) = saved_change(&fx.path);
    target_integ(&fx.path, &id);
    change(&fx.path, &["land", &id, "--into", "integ"], 0);
    commit(
        &fx.path,
        "other",
        "other\n",
        &format!("Another patch\n\nStw-Id: {id}"),
    );
    assert_eq!(entry(&repo_json(&fx.path), &dir)["kind"], "integration");
}

#[test]
fn a_branch_is_integration_only_while_it_has_landed_work_not_on_main() {
    let fx = fixture();
    let dir = add_wt(&fx.path, "int", "integ");
    let plain = add_wt(&fx.path, "plain", "plain");
    let (id, _) = saved_change(&fx.path);
    target_integ(&fx.path, &id);
    change(&fx.path, &["land", &id, "--into", "integ"], 0);
    let repo = repo_json(&fx.path);
    assert_eq!(entry(&repo, &dir)["kind"], "integration");
    assert_eq!(entry(&repo, &plain)["kind"], "unknown");

    git(&fx.path, &["merge", "--ff-only", "integ"]);
    let repo = repo_json(&fx.path);
    assert_eq!(entry(&repo, &dir)["kind"], "unknown");

    gcommit(&dir, "unrelated", "x\n", "Unrelated work");
    let repo = repo_json(&fx.path);
    assert_eq!(entry(&repo, &dir)["kind"], "unknown");
}

#[test]
fn a_branch_with_an_equivalent_landing_is_integration_until_main_has_it() {
    for kind in ["patch-id", "tree", "reconcile"] {
        let fx = fixture();
        let dir = add_wt(&fx.path, "int", "integ");
        let (id, ws) = saved_change(&fx.path);
        target_integ(&fx.path, &id);
        let first = git(&ws, &["rev-parse", "HEAD"]);
        let head = commit(&ws, "second", "two\n", "Second file");
        change(&ws, &["save", &id], 0);
        gcommit(&dir, "ordinary", "other\n", "Other work");
        if kind == "tree" {
            git(&dir, &["merge", "-q", "--squash", &head]);
            git(&dir, &["commit", "-qm", "Squash both files"]);
        } else {
            git(&dir, &["cherry-pick", &first, &head]);
        }
        let landed = git(&dir, &["rev-parse", "HEAD"]);
        assert_ne!(landed, head);
        if kind == "reconcile" {
            let doc = change(&fx.path, &["reconcile", &id, "--into", "integ"], 0);
            assert_eq!(doc["data"]["items"][0]["reconciled"], 1, "{doc}");
            assert_eq!(
                doc["data"]["items"][0]["changes"][0]["evidence"],
                serde_json::json!(["stw-id+patch-id"])
            );
        } else {
            let doc = change(&fx.path, &["land", &id, "--into", "integ"], 0);
            assert_eq!(
                doc["data"]["items"][0]["changes"][0]["carry"]["kind"], kind,
                "{doc}"
            );
            assert_eq!(
                doc["data"]["items"][0]["changes"][0]["before"],
                doc["data"]["items"][0]["changes"][0]["after"],
                "{doc}"
            );
        }
        assert_eq!(
            entry(&repo_json(&fx.path), &dir)["kind"],
            "integration",
            "{kind}"
        );
        git(&fx.path, &["merge", "--ff-only", "integ"]);
        gcommit(&dir, "later", "later\n", "Unrelated work");
        assert_eq!(
            entry(&repo_json(&fx.path), &dir)["kind"],
            "unknown",
            "{kind}"
        );
    }
}

#[test]
fn the_old_head_is_not_integration_after_an_equivalent_landing_on_main() {
    for kind in ["patch-id", "tree", "reconcile"] {
        let fx = fixture();
        let dir = add_wt(&fx.path, "old", "old-head");
        let (id, ws) = saved_change(&fx.path);
        let first = git(&ws, &["rev-parse", "HEAD"]);
        let head = commit(&ws, "second", "two\n", "Second file");
        change(&ws, &["save", &id], 0);
        git(&dir, &["merge", "--ff-only", &head]);
        gcommit(&fx.path, "ordinary", "other\n", "Other work");
        if kind == "tree" {
            git(&fx.path, &["merge", "-q", "--squash", &head]);
            git(&fx.path, &["commit", "-qm", "Squash both files"]);
        } else {
            git(&fx.path, &["cherry-pick", &first, &head]);
        }
        assert_ne!(git(&fx.path, &["rev-parse", "HEAD"]), head);
        if kind == "reconcile" {
            let doc = change(&fx.path, &["reconcile", &id, "--into", "main"], 0);
            assert_eq!(doc["data"]["items"][0]["reconciled"], 1, "{doc}");
            assert_eq!(
                doc["data"]["items"][0]["changes"][0]["evidence"],
                serde_json::json!(["stw-id+patch-id"])
            );
        } else {
            let doc = change(&fx.path, &["land", &id], 0);
            assert_eq!(
                doc["data"]["items"][0]["changes"][0]["carry"]["kind"], kind,
                "{doc}"
            );
            assert_eq!(
                doc["data"]["items"][0]["changes"][0]["before"],
                doc["data"]["items"][0]["changes"][0]["after"],
                "{doc}"
            );
        }
        assert_eq!(
            entry(&repo_json(&fx.path), &dir)["kind"],
            "unknown",
            "{kind}"
        );
    }
}

#[test]
fn a_landing_cherry_picked_to_main_is_no_longer_integration() {
    let fx = fixture();
    let dir = add_wt(&fx.path, "int", "integ");
    let (id, _) = saved_change(&fx.path);
    target_integ(&fx.path, &id);
    change(&fx.path, &["land", &id, "--into", "integ"], 0);
    let old = git(&dir, &["rev-parse", "HEAD"]);
    gcommit(&fx.path, "ordinary", "other\n", "Other work");
    git(&fx.path, &["cherry-pick", &old]);
    assert_ne!(git(&fx.path, &["rev-parse", "HEAD"]), old);
    assert_eq!(entry(&repo_json(&fx.path), &dir)["kind"], "unknown");
}

#[test]
fn a_commit_that_a_landed_record_lists_discharges_the_landing_without_a_line() {
    let fx = fixture();
    let dir = add_wt(&fx.path, "int", "integ");
    let (id, _) = saved_change(&fx.path);
    target_integ(&fx.path, &id);
    change(&fx.path, &["land", &id, "--into", "integ"], 0);
    gcommit(&fx.path, "ordinary", "other\n", "Other work");
    assert_eq!(entry(&repo_json(&fx.path), &dir)["kind"], "integration");
    // as a later backfill writes it: the record lists a commit of main whose message names no Change
    let name = format!("refs/stw/recovery/{id}/meta");
    let mut record: Value =
        serde_json::from_str(&git(&fx.path, &["cat-file", "blob", &name])).unwrap();
    let main = git(&fx.path, &["rev-parse", "main"]);
    record["facts"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({"k": "commits", "v": [main], "why": "derived"}));
    let file = fx.path.join(".git/record.json");
    fs::write(&file, record.to_string()).unwrap();
    let blob = git(&fx.path, &["hash-object", "-w", file.to_str().unwrap()]);
    git(&fx.path, &["update-ref", &name, &blob]);
    assert_eq!(entry(&repo_json(&fx.path), &dir)["kind"], "unknown");
}

#[test]
fn a_rebased_landing_on_a_branch_is_still_integration() {
    let fx = fixture();
    let dir = add_wt(&fx.path, "int", "integ");
    let (id, _) = saved_change(&fx.path);
    target_integ(&fx.path, &id);
    change(&fx.path, &["land", &id, "--into", "integ"], 0);
    let old = git(&dir, &["rev-parse", "HEAD"]);
    gcommit(&fx.path, "ordinary", "other\n", "Other work");
    git(&dir, &["rebase", "main"]);
    assert_ne!(git(&dir, &["rev-parse", "HEAD"]), old);
    assert_eq!(entry(&repo_json(&fx.path), &dir)["kind"], "integration");
    git(&fx.path, &["merge", "--ff-only", "integ"]);
    assert_eq!(entry(&repo_json(&fx.path), &dir)["kind"], "unknown");
}

#[test]
fn all_landing_heads_are_recognized_from_the_common_landing_target() {
    let fx = fixture();
    let dir = add_wt(&fx.path, "int", "integ");
    let (id, ws) = saved_change(&fx.path);
    let one = git(&ws, &["rev-parse", "HEAD"]);
    git(&ws, &["checkout", "-q", "--detach", "main"]);
    let two = commit(&ws, "second", "two\n", "Second file");
    change(&ws, &["save", &id], 0);
    for head in [one, two] {
        git(&dir, &["merge", "-q", "--squash", &head]);
        git(&dir, &["commit", "-qm", "Squashed work"]);
    }
    target_integ(&fx.path, &id);
    let doc = change(&fx.path, &["land", &id, "--into", "integ"], 0);
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["carry"]["kind"], "each",
        "{doc}"
    );
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["carry"]["proofs"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(entry(&repo_json(&fx.path), &dir)["kind"], "integration");
}

#[test]
fn incomplete_main_history_does_not_establish_that_landed_work_is_absent() {
    let fx = fixture();
    let dir = add_wt(&fx.path, "int", "integ");
    let (id, _) = saved_change(&fx.path);
    target_integ(&fx.path, &id);
    change(&fx.path, &["land", &id, "--into", "integ"], 0);
    git(&fx.path, &["merge", "--ff-only", "integ"]);
    gcommit(&fx.path, "main-later", "new\n", "Main later");
    let scratch = crate::common::tempdir();
    let clone = scratch.path().join("clone");
    let url = format!("file://{}", fx.path.display());
    git(
        scratch.path(),
        &["clone", "-q", "--depth", "1", &url, clone.to_str().unwrap()],
    );
    git(
        &clone,
        &[
            "fetch",
            "-q",
            "--depth",
            "1",
            "origin",
            "refs/heads/integ:refs/heads/integ",
        ],
    );
    git(
        &clone,
        &[
            "fetch",
            "-q",
            "origin",
            "refs/stw/recovery/*:refs/stw/recovery/*",
        ],
    );
    let linked = scratch.path().join("linked");
    git(
        &clone,
        &["worktree", "add", "-q", linked.to_str().unwrap(), "integ"],
    );
    assert_eq!(
        git(&clone, &["rev-parse", "--is-shallow-repository"]),
        "true"
    );
    assert_eq!(git(&clone, &["rev-list", "--count", "main"]), "1");
    assert_eq!(
        git(&dir, &["rev-parse", "HEAD"]),
        git(&linked, &["rev-parse", "HEAD"])
    );
    assert_eq!(entry(&repo_json(&clone), &linked)["kind"], "unknown");
}

#[test]
fn a_landing_on_main_does_not_hide_another_changes_landing_on_a_branch() {
    let fx = fixture();
    let dir = add_wt(&fx.path, "int", "integ");
    let (id, _) = saved_change(&fx.path);
    target_integ(&fx.path, &id);
    change(&fx.path, &["land", &id, "--into", "integ"], 0);
    let (on_main, ws) = start(&fx.path);
    commit(&ws, "main.txt", "main\n", "Work on main");
    change(&fx.path, &["land", &on_main], 0);
    assert_eq!(entry(&repo_json(&fx.path), &dir)["kind"], "integration");
}

#[test]
fn without_main_or_master_even_a_branch_with_landed_work_has_unknown_kind() {
    let fx = fixture();
    let dir = add_wt(&fx.path, "int", "integ");
    let (id, _) = saved_change(&fx.path);
    target_integ(&fx.path, &id);
    change(&fx.path, &["land", &id, "--into", "integ"], 0);
    git(&fx.path, &["branch", "-m", "trunk"]);
    assert_eq!(entry(&repo_json(&fx.path), &dir)["kind"], "unknown");
    git(&fx.path, &["branch", "-m", "master"]);
    assert_eq!(entry(&repo_json(&fx.path), &dir)["kind"], "integration");
}

#[test]
fn a_branch_with_only_abandoned_work_is_kind_unknown() {
    let fx = fixture();
    let (id, ws) = saved_change(&fx.path);
    let head = git(&ws, &["rev-parse", "HEAD"]);
    let dir = add_wt(&fx.path, "abandoned", "abandoned");
    git(&dir, &["merge", "--ff-only", &head]);
    change(&fx.path, &["abandon", &id], 0);
    let repo = repo_json(&fx.path);
    assert_eq!(entry(&repo, &dir)["kind"], "unknown");
}

#[test]
fn without_an_open_change_a_worktree_on_a_branch_is_kind_unknown() {
    let fx = fixture();
    let dir = add_wt(&fx.path, "plain", "plain");
    let repo = repo_json(&fx.path);
    assert_eq!(entry(&repo, &dir)["kind"], "unknown");
}

#[test]
fn a_worktree_without_access_is_listed_once() {
    use std::os::unix::fs::PermissionsExt;
    let fx = fixture();
    let dir = add_wt(&fx.path, "locked-out", "lockedout");
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o000)).unwrap();
    let readable = fs::read_dir(&dir).is_ok();
    let repo = repo_json(&fx.path);
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
    if readable {
        return; // permissions do not apply (root): nothing to prove
    }
    let want = dir.canonicalize().unwrap();
    let n = repo["worktrees"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| {
            Path::new(e["path"].as_str().unwrap())
                .canonicalize()
                .ok()
                .as_deref()
                == Some(want.as_path())
        })
        .count();
    assert_eq!(n, 1, "{}", repo["worktrees"]);
}

/// A `PATH` on which `git status` never ends within the budget of `stw status`.
#[cfg(unix)]
fn stuck_git_status() -> (tempfile::TempDir, std::ffi::OsString) {
    use std::os::unix::fs::PermissionsExt;
    let path = std::env::var_os("PATH").unwrap();
    let real = std::env::split_paths(&path)
        .map(|dir| dir.join("git"))
        .find(|git| git.is_file())
        .unwrap();
    let shim = tempfile::tempdir().unwrap();
    let slow = shim.path().join("git");
    fs::write(
        &slow,
        format!(
            "#!/bin/sh\nfor a in \"$@\"; do [ \"$a\" = status ] && sleep 30; done\nexec \"{}\" \"$@\"\n",
            real.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&slow, fs::Permissions::from_mode(0o755)).unwrap();
    let dirs = std::iter::once(shim.path().to_owned()).chain(std::env::split_paths(&path));
    let joined = std::env::join_paths(dirs).unwrap();
    (shim, joined)
}

#[cfg(unix)]
#[test]
fn a_git_status_that_outlasts_the_budget_is_stopped_and_its_files_are_unknown() {
    let fx = fixture();
    let (id, ws) = saved_change(&fx.path);
    fs::write(ws.join("new.txt"), "n\n").unwrap();
    let (_shim, path) = stuck_git_status();
    let started = std::time::Instant::now();
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .env("PATH", &path)
        .args([
            "status",
            "--root",
            fx.path.to_str().unwrap(),
            "--offline",
            "--json",
        ])
        .output()
        .unwrap();
    let took = started.elapsed();
    assert!(took < Duration::from_secs(25), "{took:?}");
    assert!(out.status.success(), "{out:?}");
    let repo = serde_json::from_slice::<Value>(&out.stdout).unwrap()["data"]["repos"][0].clone();
    let dirty = &item(&repo, &id)["worktree"]["files"];
    assert_eq!(dirty["state"], "unknown", "{repo}");
    assert_eq!(dirty["reason"], "time-budget", "{repo}");
    assert!(dirty["count"].is_null(), "{repo}");
    let reasons = repo["attention"].as_array().unwrap();
    assert!(reasons.iter().any(|r| r == "files-unknown"), "{repo}");
}

#[test]
fn a_repository_whose_time_ran_out_is_never_shown_as_clean() {
    let fx = fixture();
    saved_change(&fx.path);
    let repo = stw::repo::RepoRef {
        name: "r".into(),
        path: fx.path.clone(),
    };
    let opts = stw::status::StatusOpts {
        worktrees: true,
        change_deadline: Some(std::time::Instant::now()),
        ..Default::default()
    };
    let read = stw::status::collect_local(&repo, &fx.path, &opts, None);
    assert!(read.changes_unknown, "{:?}", read.error);
    assert!(stw::status::reasons(&read).contains(&"changes-unknown".to_string()));
    let gh = stw::github::GithubState::discover(true);
    let list = [read];
    let report = stw::status::report(
        "/",
        &gh,
        &list,
        &[],
        &opts,
        None,
        stw::sync::rules::to_json(&Default::default()),
        serde_json::json!([]),
        &[],
        None,
    )
    .unwrap();
    let json = serde_json::to_value(report).unwrap();
    let trees = json["data"]["repos"][0]["worktrees"].as_array().unwrap();
    let linked = trees
        .iter()
        .filter(|row| row["kind"] != "main-checkout")
        .collect::<Vec<_>>();
    assert_eq!(linked.len(), 1, "{json}");
    assert_eq!(linked[0]["files"]["state"], "unknown", "{json}");
    let files = &json["data"]["repos"][0]["files"];
    assert_eq!(files["state"], "unknown", "{json}");
    assert_eq!(files["reason"], "time-budget", "{json}");
    assert!(files.get("value").is_none(), "{json}");
    for long in [false, true] {
        let view = stw::status::View {
            icons: stw::status::Icons::Ascii,
            long,
            diagnostics: "",
        };
        let text = stw::status::render_human(&[], &list, "", &view);
        // the row of a clean repository ends in three spaces and `clean`
        assert!(!text.contains("   clean"), "{text}");
        assert!(text.contains("changes unknown") || long, "{text}");
        assert!(text.contains("unknown"), "{text}");
        assert!(!text.contains("  dirty"), "{text}");
    }
    let paths = stw::status_all::render(&["r".to_string()], &list, &[], None, None);
    assert!(
        paths.contains("unknown") && !paths.contains(" clean"),
        "{paths}"
    );
}

#[test]
fn a_walk_that_has_no_time_left_gives_no_counts_at_all() {
    let fx = fixture();
    fs::write(fx.path.join("new.txt"), "n\n").unwrap();
    let repo = stw::repo::open(&fx.path).unwrap();
    let now = std::time::Instant::now();
    assert!(stw::status::changes_until(&repo, true, now)
        .unwrap()
        .is_none());
    let enough = now + Duration::from_secs(60);
    let found = stw::status::changes_until(&repo, true, enough).unwrap();
    assert_eq!(found.unwrap().untracked, 1);
}

/// A detached worktree without a Change, holding one new file.
fn side_worktree(fx: &Path, name: &str) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let side = dir.path().join(name);
    git(fx, &["worktree", "add", "--detach", side.to_str().unwrap()]);
    fs::write(side.join("new.txt"), "n\n").unwrap();
    (dir, side)
}

#[cfg(unix)]
#[test]
fn a_worktree_without_a_change_that_was_not_read_is_not_shown_like_a_clean_one() {
    let fx = fixture();
    let (_dir, _side) = side_worktree(&fx.path, "side");
    let (_shim, path) = stuck_git_status();
    let run = |extra: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_stw"))
            .current_dir(&fx.path)
            .env("PATH", &path)
            .args(["status", "--root", fx.path.to_str().unwrap(), "--offline"])
            .args(extra)
            .output()
            .unwrap()
    };
    let text = String::from_utf8(run(&[]).stdout).unwrap();
    let line = text
        .lines()
        .find(|l| l.contains("/side "))
        .unwrap_or_else(|| panic!("{text}"));
    assert!(line.contains("changed files: unknown"), "{text}");
    assert!(text.contains("changes-unknown"), "{text}");
    let json: Value = serde_json::from_slice(&run(&["--json"]).stdout).unwrap();
    let reasons = json["data"]["repos"][0]["attention"].as_array().unwrap();
    assert!(reasons.iter().any(|r| r == "files-unknown"), "{json}");
}

/// A `PATH` whose `git` appends one line, `<directory> <arguments>`, to the log before it runs git, and on
/// `status` also writes `pgrp <group>`.
#[cfg(unix)]
fn logged_git() -> (tempfile::TempDir, std::ffi::OsString, PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let path = std::env::var_os("PATH").unwrap();
    let real = std::env::split_paths(&path)
        .map(|dir| dir.join("git"))
        .find(|git| git.is_file())
        .unwrap();
    let shim = tempfile::tempdir().unwrap();
    let log = shim.path().join("log");
    let logged = shim.path().join("git");
    fs::write(
        &logged,
        format!(
            "#!/bin/sh\necho \"$(pwd -P) $*\" >> \"{log}\"\nfor a in \"$@\"; do [ \"$a\" = status ] && echo \"pgrp $(ps -o pgid= -p $$)\" >> \"{log}\"; done\nexec \"{real}\" \"$@\"\n",
            log = log.display(),
            real = real.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&logged, fs::Permissions::from_mode(0o755)).unwrap();
    let dirs = std::iter::once(shim.path().to_owned()).chain(std::env::split_paths(&path));
    let joined = std::env::join_paths(dirs).unwrap();
    (shim, joined, log)
}

#[cfg(unix)]
#[test]
fn the_git_version_is_read_once_for_all_worktrees() {
    let fx = fixture();
    let (_a, _) = side_worktree(&fx.path, "one");
    let (_b, _) = side_worktree(&fx.path, "two");
    let (_shim, path, log) = logged_git();
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .env("PATH", &path)
        .args(["status", "--root", fx.path.to_str().unwrap(), "--offline"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let log = fs::read_to_string(log).unwrap();
    let versions = log.lines().filter(|l| l.ends_with(" --version")).count();
    assert_eq!(versions, 1, "{log}");
}

/// Ctrl-C reaches the foreground group of the terminal: with a terminal, `git status` must stay in the group
/// of `stw`.
#[cfg(unix)]
#[test]
fn with_a_terminal_git_status_stays_in_the_group_of_stw() {
    use std::os::fd::{FromRawFd, OwnedFd};
    let fx = fixture();
    let (_dir, _) = side_worktree(&fx.path, "side");
    let (_shim, path, log) = logged_git();
    let (mut main, mut sub) = (0, 0);
    // SAFETY: openpty writes two new descriptors; the other arguments may be null.
    let opened = unsafe {
        libc::openpty(
            &mut main,
            &mut sub,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    assert_eq!(opened, 0);
    // SAFETY: both descriptors are new and owned by nothing else.
    let (_main, sub) = unsafe { (OwnedFd::from_raw_fd(main), OwnedFd::from_raw_fd(sub)) };
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .env("PATH", &path)
        .stdin(std::process::Stdio::from(sub))
        .args(["status", "--root", fx.path.to_str().unwrap(), "--offline"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let log = fs::read_to_string(log).unwrap();
    let groups: Vec<i32> = log
        .lines()
        .filter_map(|l| l.strip_prefix("pgrp "))
        .map(|g| g.trim().parse().unwrap())
        .collect();
    // SAFETY: getpgrp has no preconditions.
    let ours = unsafe { libc::getpgrp() };
    assert!(!groups.is_empty(), "{log}");
    assert!(groups.iter().all(|g| *g == ours), "{ours} {log}");
}

/// A clean filter of the repository holds the walk in the middle of its work: it writes `running` when the walk
/// has reached it, and keeps the walk there until well after the deadline.
#[cfg(unix)]
#[test]
fn a_walk_interrupted_while_it_runs_never_returns_a_part_of_the_answer() {
    let fx = fixture();
    let dir = tempfile::tempdir().unwrap();
    let running = dir.path().join("running");
    commit(&fx.path, "held.txt", "aaaa\n", "Add held.txt");
    fs::write(
        fx.path.join(".git/info/attributes"),
        "held.txt filter=held\n",
    )
    .unwrap();
    let clean = format!("touch '{}'; sleep 12; cat", running.display());
    git(&fx.path, &["config", "filter.held.clean", &clean]);
    // the same size: only the content, read through the filter, can tell that it changed
    fs::write(fx.path.join("held.txt"), "bbbb\n").unwrap();
    // gix as it is: `stw::repo::open` drops the filter drivers, and this one is the hold
    let repo = gix::open(&fx.path).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let found = stw::status::changes_until(&repo, true, deadline).unwrap();
    assert!(running.exists(), "the walk never reached the filter");
    assert!(found.is_none(), "a part of the answer: {found:?}");
}

#[test]
fn an_unread_entry_of_the_worktree_list_alone_is_a_reason() {
    let fx = fixture();
    saved_change(&fx.path);
    let repo = stw::repo::RepoRef {
        name: "r".into(),
        path: fx.path.clone(),
    };
    let opts = stw::status::StatusOpts {
        worktrees: true,
        ..Default::default()
    };
    let mut read = stw::status::collect_local(&repo, &fx.path, &opts, None);
    let unknown = "changes-unknown".to_string();
    assert!(!stw::status::reasons(&read).contains(&unknown));
    read.worktree_list.as_mut().unwrap()[0].unread = true;
    assert!(stw::status::reasons(&read).contains(&unknown));
}

#[test]
fn the_id_column_of_the_open_changes_fits_ids_of_12_and_13_characters() {
    let fx = fixture();
    let (long, _) = saved_change(&fx.path);
    let short = "K7M39QW2X4TB";
    crate::changes::change_id_length::record(&fx, short);
    let out = status_args(&fx.path, &[]);
    let text = String::from_utf8(out.stdout).unwrap();
    let header = text.lines().find(|l| l.contains("Stw-Id ")).unwrap();
    // the column of the phase: the first character after the id and its padding
    let phase = |id: &str| {
        let row = text
            .lines()
            .find(|l| l.trim_start().starts_with(id))
            .unwrap();
        let after = row.find(id).unwrap() + id.len();
        after + row[after..].len() - row[after..].trim_start().len()
    };
    assert_eq!(long.len(), 13);
    assert_eq!(
        (phase(&long), phase(short)),
        (header.find("Phase").unwrap(), header.find("Phase").unwrap()),
        "{text}"
    );
}

#[test]
fn status_names_a_landed_worktree() {
    let fx = fixture();
    let (id, ws) = saved_change(&fx.path);
    change(&ws, &["land", &id], 0);
    let repo = repo_json(&fx.path);
    let row = entry(&repo, &ws);
    assert_eq!(row["kind"], "landed");
    assert_eq!(row["change"], id);
    assert_eq!(display_row(&repo, row)["shown"], true);
}
