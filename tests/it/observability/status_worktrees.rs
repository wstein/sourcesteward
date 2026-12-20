//! `stw status`: changed files per open Change, the attention reason `dirty`, and the `worktrees` list of a
//! repository with the rule that decides which of them are shown.
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

use serde_json::Value;

use crate::changes::change::{commit, fixture, git, json as change, start};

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
    serde_json::from_slice::<Value>(&out.stdout).unwrap_or_else(|e| panic!("{e}: {out:?}"))["repos"]
        [0]
    .clone()
}

fn item<'a>(repo: &'a Value, id: &str) -> &'a Value {
    repo["open_changes"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == id)
        .unwrap_or_else(|| panic!("no item {id}: {repo}"))
}

fn entry<'a>(repo: &'a Value, path: &Path) -> &'a Value {
    let canon = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    let want = canon(path);
    repo["worktrees"]
        .as_array()
        .unwrap_or_else(|| panic!("no worktrees: {repo}"))
        .iter()
        .find(|e| canon(Path::new(e["path"].as_str().unwrap())) == want)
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
    let dirty = &item(&repo, &id)["dirty_files"];
    assert_eq!(dirty["state"], "ok");
    assert_eq!(dirty["count"], 0);
    assert_eq!(dirty["items"], serde_json::json!([]));
    assert_eq!(dirty["truncated"], false);
    assert!(!repo["reasons"]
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
    let dirty = &item(&repo, &id)["dirty_files"];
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
    let reasons = repo["reasons"].as_array().unwrap();
    assert!(reasons.iter().any(|r| r == "dirty"), "{reasons:?}");
    assert_eq!(item(&repo, &id)["dirty_action"], "commit-or-discard");
}

#[test]
fn a_modified_tracked_file_is_status_modified() {
    let fx = fixture();
    let (id, ws) = saved_change(&fx.path);
    fs::write(ws.join("a"), "changed\n").unwrap();
    let dirty = repo_json(&fx.path);
    assert_eq!(
        item(&dirty, &id)["dirty_files"]["items"][0]["status"],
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
    let dirty = &item(&repo, &id)["dirty_files"];
    assert_eq!(dirty["count"], 60);
    assert_eq!(dirty["items"].as_array().unwrap().len(), 50);
    assert_eq!(dirty["truncated"], true);
}

#[test]
fn hostile_dirty_paths_are_escaped_in_json_and_text() {
    let fx = fixture();
    let (id, ws) = saved_change(&fx.path);
    fs::write(ws.join("<img src=x onerror=1>\u{202e}gpj.txt"), "x\n").unwrap();
    let repo = repo_json(&fx.path);
    let path = item(&repo, &id)["dirty_files"]["items"][0]["path"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        path.contains("\\u{202e}") && !path.contains('\u{202e}'),
        "{path}"
    );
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
    assert_eq!(e["change_id"], id.as_str());
    assert_eq!(e["dirty_count"], 1);
    assert_eq!(e["unsaved"], false);
    assert_eq!(e["shown"], false);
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
    assert_eq!(e["shown"], false);
}

#[test]
fn a_clean_young_worktree_without_a_change_is_not_shown() {
    let fx = fixture();
    let dir = add_wt(&fx.path, "young", "topic");
    let repo = repo_json(&fx.path);
    let e = entry(&repo, &dir);
    assert_eq!(e["shown"], false, "{e}");
    assert_eq!(e["dirty_count"], 0);
    assert_eq!(e["age_days"], 0);
    assert_eq!(e["branch"], "topic");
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
    assert_eq!(entry(&repo, &six)["shown"], false);
    assert_eq!(entry(&repo, &six)["age_days"], 6);
    assert_eq!(entry(&repo, &seven)["shown"], true);
    assert_eq!(entry(&repo, &seven)["age_days"], 7);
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
    assert_eq!(e["shown"], true);
    assert_eq!(e["dirty_count"], 1);
    assert!(
        !repo["reasons"]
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
    assert_eq!(trash[0]["shown"], true);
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
    assert_eq!(e["change_id"], id.as_str());
    assert_eq!(e["shown"], true);
}

#[test]
fn a_worktree_whose_directory_is_gone_is_kind_missing_and_shown() {
    let fx = fixture();
    let dir = add_wt(&fx.path, "gone", "gone");
    fs::remove_dir_all(&dir).unwrap();
    let repo = repo_json(&fx.path);
    let e = entry(&repo, &dir);
    assert_eq!(e["kind"], "missing");
    assert_eq!(e["shown"], true);
    assert!(e["dirty_count"].is_null());
}

#[test]
fn a_worktree_on_a_branch_that_contains_the_base_of_a_change_is_kind_integration() {
    let fx = fixture();
    let (_, _) = saved_change(&fx.path);
    let dir = add_wt(&fx.path, "int", "integ");
    let repo = repo_json(&fx.path);
    assert_eq!(entry(&repo, &dir)["kind"], "integration");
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
