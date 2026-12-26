//! A commit that a rebase rewrote is no second work head, and a kept commit that another head took over is none either.
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

use super::change::{commit, fixture, git, json, start};
use crate::common::Fx;

const TEN: &str = "l01\nl02\nl03\nl04\nl05\nl06\nl07\nl08\nl09\nl10\n";

fn with_line(text: &str, n: usize, new: &str) -> String {
    let mut lines: Vec<&str> = text.lines().collect();
    lines[n - 1] = new;
    lines.join("\n") + "\n"
}

fn own(ws: &Path, content: &str, message: &str) -> String {
    fs::write(ws.join("f"), content).unwrap();
    git(ws, &["add", "-A"]);
    json(ws, &["commit", "-m", message], 0);
    git(ws, &["rev-parse", "HEAD"])
}

/// `f` has ten lines on main; the change has one saved commit (line 3). Returns (fixture, id, worktree, base).
fn saved_change() -> (Fx, String, PathBuf, String) {
    let fx = fixture();
    let base = commit(&fx.path, "f", TEN, "main: f");
    let (id, ws) = start(&fx.path);
    own(&ws, &with_line(TEN, 3, "l03 own"), "own1");
    json(&ws, &["save"], 0);
    (fx, id, ws, base)
}

fn predecessors(fx: &Fx, id: &str) -> String {
    json(&fx.path, &["show", id], 0)["change"]["predecessors"].to_string()
}

fn land_plans(fx: &Fx, id: &str) {
    let landed = json(&fx.path, &["land", id, "--dry-run"], 0);
    assert_eq!(landed["outcome"], "planned", "{landed}");
}

fn rebase_i(ws: &Path, base: &str, editor: &str, autosquash: bool) {
    let mut args = vec!["rebase", "-q", "-i"];
    if autosquash {
        args.push("--autosquash");
    }
    args.push(base);
    let out = Command::new("git")
        .current_dir(ws)
        .env("GIT_SEQUENCE_EDITOR", editor)
        .env("GIT_EDITOR", "true")
        .args(&args)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
}

/// Two unsaved commits on top of the saved one; returns their ids.
fn two_unsaved(ws: &Path) -> (String, String) {
    let first = own(
        ws,
        &with_line(&fs::read_to_string(ws.join("f")).unwrap(), 5, "l05 own"),
        "own2",
    );
    let second = own(
        ws,
        &with_line(&fs::read_to_string(ws.join("f")).unwrap(), 8, "l08 own"),
        "own3",
    );
    (first, second)
}

#[test]
fn a_fixup_that_autosquash_folded_is_no_second_work_head() {
    let (fx, id, ws, base) = saved_change();
    let (first, _second) = two_unsaved(&ws);
    let text = with_line(&fs::read_to_string(ws.join("f")).unwrap(), 5, "l05 fixed");
    fs::write(ws.join("f"), text).unwrap();
    git(&ws, &["commit", "-q", "-a", &format!("--fixup={first}")]);
    let fixup = git(&ws, &["rev-parse", "HEAD"]);
    rebase_i(&ws, &base, "true", true);
    json(&ws, &["save"], 0);
    let kept = predecessors(&fx, &id);
    assert!(!kept.contains(&fixup), "{kept}");
    assert!(!kept.contains(&first), "{kept}");
    land_plans(&fx, &id);
}

#[test]
fn a_squash_and_a_reword_leave_no_second_work_head() {
    for (name, editor) in [
        ("squash", "sed -i -e 3s/^pick/squash/"),
        ("reword", "sed -i -e 2s/^pick/reword/"),
    ] {
        let (fx, id, ws, base) = saved_change();
        let (first, second) = two_unsaved(&ws);
        rebase_i(&ws, &base, editor, false);
        json(&ws, &["save"], 0);
        let kept = predecessors(&fx, &id);
        assert!(
            !kept.contains(&first) && !kept.contains(&second),
            "{name}: {kept}"
        );
        land_plans(&fx, &id);
    }
}

/// A sequence editor that puts a `break` after the pick of `own2` (awk and mv behave alike on GNU and BSD systems).
const BREAK_AFTER_OWN2: &str = r#"sh -c 'awk "{print} /own2/{print \"break\"}" "$1" >"$1.stw-tmp" && mv "$1.stw-tmp" "$1"' sh"#;

/// The commits that the rebase did not replay are not rewritten work: a `drop` and a rebase that was quit at a
/// `break` look the same in the log of a detached HEAD, so both keep the commit and the Change is not landable
/// until the owner decides.
#[test]
fn a_commit_that_a_rebase_did_not_replay_stays_a_second_work_head() {
    for (name, editor, quit) in [
        ("drop", "sed -i -e 3s/^pick/drop/", false),
        ("break and quit", BREAK_AFTER_OWN2, true),
    ] {
        let (fx, id, ws, base) = saved_change();
        let (_first, second) = two_unsaved(&ws);
        let out = Command::new("git")
            .current_dir(&ws)
            .env("GIT_SEQUENCE_EDITOR", editor)
            .env("GIT_EDITOR", "true")
            .args(["rebase", "-q", "-i", &base])
            .output()
            .unwrap();
        assert!(out.status.success(), "{name}: rebase: {out:?}");
        if quit {
            let todo = git(
                &ws,
                &["rev-parse", "--git-path", "rebase-merge/git-rebase-todo"],
            );
            assert!(
                fs::read_to_string(ws.join(todo)).is_ok_and(|todo| todo.contains("own3")),
                "{name}: the rebase did not stop before own3: {out:?}"
            );
            git(&ws, &["rebase", "--quit"]);
        }
        json(&ws, &["save"], 0);
        let kept = predecessors(&fx, &id);
        assert!(kept.contains(&second), "{name}: {kept}");
        // refused: the second commit is work that no head has, so the Change does not land as it is
        let refused = json(&fx.path, &["land", &id, "--dry-run"], 1);
        assert_eq!(refused["outcome"], "refused", "{name}: {refused}");
        assert_eq!(
            refused["error"]["code"], "worktree-not-at-work-head",
            "{name}: {refused}"
        );
    }
}

/// A commit that the worktree made, then reset away. With `same` its change goes into the saved commit by an amend
/// (the file is then what the kept commit has, the patch of the amended commit is another one); else the head gets
/// another commit. The reset leaves the first commit as a kept one.
fn kept_after_reset(same: bool) -> (Fx, String, String) {
    let (fx, id, ws, _base) = saved_change();
    let text = with_line(&fs::read_to_string(ws.join("f")).unwrap(), 8, "l08 own");
    let kept = own(&ws, &text, "own2");
    git(&ws, &["reset", "-q", "--hard", "HEAD~1"]);
    if same {
        fs::write(ws.join("f"), &text).unwrap();
        git(&ws, &["add", "-A"]);
        json(&ws, &["commit", "--amend", "-m", "own1"], 0);
    } else {
        let other = with_line(&fs::read_to_string(ws.join("f")).unwrap(), 5, "l05 other");
        own(&ws, &other, "other");
    }
    json(&ws, &["save"], 0);
    (fx, id, kept)
}

#[test]
fn a_kept_commit_that_the_head_took_over_is_no_second_work_head() {
    let (fx, id, kept) = kept_after_reset(true);
    assert!(
        predecessors(&fx, &id).contains(&kept),
        "the commit is still kept"
    );
    land_plans(&fx, &id);
}

#[test]
fn a_kept_commit_with_other_content_stays_a_second_work_head() {
    let (fx, id, kept) = kept_after_reset(false);
    assert!(predecessors(&fx, &id).contains(&kept));
    let refused: Value = json(&fx.path, &["land", &id, "--dry-run"], 1);
    assert_eq!(refused["error"]["code"], "several-work-heads", "{refused}");
}
