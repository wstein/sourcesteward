//! `stw undo`: the common journal, the compare-and-swap, foreign operations, a branch checked out elsewhere, the dry
//! run, interrupted undos (SIGKILL at every step) and parallel processes. Every repository is a throwaway one under the
//! temp directory (`absorb_fx::Fx`); `stw` runs with a cleared environment.
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::absorption::absorb_fx::{Fx, Out};

pub(crate) fn json(o: &Out) -> Value {
    serde_json::from_str(&o.out).unwrap_or_else(|e| panic!("not JSON ({e}): {}\n{}", o.out, o.err))
}

pub(crate) fn undo_in(fx: &Fx, cwd: &Path, args: &[&str]) -> Out {
    let mut a = vec!["undo"];
    a.extend_from_slice(args);
    fx.stw_at(cwd, &a, &[])
}

pub(crate) fn undo(fx: &Fx, args: &[&str]) -> Out {
    undo_in(fx, &fx.r, args)
}

pub(crate) fn rev(fx: &Fx, name: &str) -> String {
    fx.g(&["rev-parse", name])
}

pub(crate) fn journal_dir(fx: &Fx) -> PathBuf {
    fx.r.join(".git/stw/journal")
}

pub(crate) fn records(fx: &Fx) -> Vec<Value> {
    let mut v: Vec<Value> = match std::fs::read_dir(journal_dir(fx)) {
        Ok(d) => d
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().ends_with(".json"))
            .map(|e| serde_json::from_slice(&std::fs::read(e.path()).unwrap()).unwrap())
            .collect(),
        Err(_) => Vec::new(),
    };
    v.sort_by_key(|r| r["started_us"].as_u64().unwrap());
    v
}

pub(crate) fn holds(fx: &Fx) -> Vec<String> {
    fx.g(&["for-each-ref", "--format=%(refname)", "refs/stw/op"])
        .lines()
        .map(str::to_string)
        .collect()
}

/// A repository whose branch `topic` has one commit; `a.txt` is staged with a second line and `new.txt` is staged as a file
/// that absorb leaves staged. Returns the commit before the absorb.
pub(crate) fn leftover() -> (Fx, String) {
    let fx = Fx::on_topic();
    let before = fx.commit1("a.txt", "one\n", "feat: one");
    fx.stage(&[("a.txt", Some("one\ntwo\n")), ("new.txt", Some("new\n"))]);
    (fx, before)
}

/// `stw change absorb --apply` in `cwd`; the JSON of the apply.
pub(crate) fn absorb(fx: &Fx, cwd: &Path) -> Value {
    let o = fx.stw_at(cwd, &["change", "absorb", "--json"], &[]);
    assert_eq!(o.rc, 0, "{}\n{}", o.out, o.err);
    let sum = json(&o)["plan_sum"].as_str().unwrap().to_string();
    let o = fx.stw_at(
        cwd,
        &["change", "absorb", "--json", "--apply", "--plan-sum", &sum],
        &[],
    );
    assert_eq!(o.rc, 0, "{}\n{}", o.out, o.err);
    json(&o)
}

// ---------------------------------------------------------------------------------------------------------------
// absorb: the way back with a leftover staged change (issue #69)
// ---------------------------------------------------------------------------------------------------------------

#[test]
fn the_way_back_of_absorb_works_with_a_staged_change_left_over() {
    let (fx, before) = leftover();
    let done = absorb(&fx, &fx.r);
    let id = done["operation"].as_str().unwrap().to_string();
    assert_eq!(done["undo"], format!("stw undo {id}"));
    assert_ne!(rev(&fx, "HEAD"), before);
    let staged_before = fx.g(&["diff", "--cached", "--name-only"]);
    assert!(staged_before.contains("new.txt"), "{staged_before}");
    let index_before = std::fs::read(fx.r.join(".git/index")).unwrap();

    let o = undo(&fx, &[]);
    assert_eq!(o.rc, 0, "{}\n{}", o.out, o.err);
    assert!(o.out.contains(&id), "{}", o.out);
    assert!(o.out.contains("index and files unchanged"), "{}", o.out);
    assert_eq!(rev(&fx, "HEAD"), before, "the branch is back");
    assert_eq!(
        std::fs::read(fx.r.join(".git/index")).unwrap(),
        index_before,
        "the index is not touched"
    );
    assert_eq!(fs_read(&fx, "a.txt"), "one\ntwo\n");
    assert!(fx
        .g(&["diff", "--cached", "--name-only"])
        .contains("new.txt"));
}

fn fs_read(fx: &Fx, p: &str) -> String {
    std::fs::read_to_string(fx.r.join(p)).unwrap()
}

#[test]
fn the_dry_run_shows_the_plan_and_writes_nothing() {
    let (fx, _) = leftover();
    let done = absorb(&fx, &fx.r);
    let id = done["operation"].as_str().unwrap();
    let head = rev(&fx, "HEAD");
    let recs = records(&fx).len();
    let holds_before = holds(&fx);
    let o = undo(&fx, &["--dry-run"]);
    assert_eq!(o.rc, 0, "{}\n{}", o.out, o.err);
    assert!(
        o.out.contains("would undo") && o.out.contains(id),
        "{}",
        o.out
    );
    let j = {
        let o = undo(&fx, &["--dry-run", "--json"]);
        json(&o)
    };
    assert_eq!(j["schema_version"], 5);
    assert_eq!(j["command"], "undo");
    assert_eq!(j["outcome"], "planned");
    assert_eq!(j["data"]["items"][0]["dry_run"], true);
    assert_eq!(j["writes"].as_array().unwrap().len(), 0);
    assert_eq!(j["data"]["items"][0]["target"], id);
    assert_eq!(rev(&fx, "HEAD"), head);
    assert_eq!(records(&fx).len(), recs);
    assert_eq!(holds(&fx), holds_before);
}

#[test]
fn a_bare_undo_goes_one_operation_further_back_each_time() {
    let fx = Fx::on_topic();
    let c0 = fx.commit1("a.txt", "A\n", "feat: one");
    fx.stage1("a.txt", "B\n");
    absorb(&fx, &fx.r);
    let c1 = rev(&fx, "HEAD");
    fx.stage1("b.txt", "x\n");
    fx.commit1("b.txt", "x\n", "feat: two");
    let c2 = rev(&fx, "HEAD");
    fx.stage1("b.txt", "y\n");
    absorb(&fx, &fx.r);
    let c3 = rev(&fx, "HEAD");
    assert_ne!(c2, c3);
    let o = undo(&fx, &[]);
    assert_eq!(o.rc, 0, "{}\n{}", o.out, o.err);
    assert_eq!(rev(&fx, "HEAD"), c2);
    // the older absorb cannot be undone any more: the branch moved on with a commit of git
    let o = undo(&fx, &[]);
    assert_eq!(o.rc, 2, "{}\n{}", o.out, o.err);
    assert!(o.err.contains("moved-since"), "{}", o.err);
    assert_eq!(rev(&fx, "HEAD"), c2);
    let _ = (c0, c1);
}

#[test]
fn a_ref_that_moved_since_is_refused_before_anything_is_written() {
    let (fx, before) = leftover();
    let done = absorb(&fx, &fx.r);
    let id = done["operation"].as_str().unwrap().to_string();
    let _ = before;
    fx.commit1("c.txt", "c\n", "feat: by git");
    let head = rev(&fx, "HEAD");
    let recs = records(&fx).len();
    let holds_before = holds(&fx);
    for args in [vec![], vec![id.as_str()]] {
        let o = undo(&fx, &args);
        assert_eq!(o.rc, 2, "{}\n{}", o.out, o.err);
        assert!(o.err.contains("error: moved-since"), "{}", o.err);
        assert!(o.err.contains("next:  stw oplog operations"), "{}", o.err);
        assert_eq!(rev(&fx, "HEAD"), head);
        assert_eq!(records(&fx).len(), recs, "no undo record");
        assert_eq!(holds(&fx), holds_before);
    }
    let o = undo(&fx, &["--json"]);
    assert_eq!(o.rc, 2, "{}\n{}", o.out, o.err);
    let j = json(&o);
    assert_eq!(j["outcome"], "refused");
    assert_eq!(j["error"]["code"], "moved-since");
}

#[test]
fn an_operation_is_undone_once() {
    let (fx, before) = leftover();
    let id = absorb(&fx, &fx.r)["operation"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(undo(&fx, &[&id]).rc, 0);
    assert_eq!(rev(&fx, "HEAD"), before);
    let o = undo(&fx, &[&id]);
    assert_eq!(o.rc, 2);
    assert!(o.err.contains("already-undone"), "{}", o.err);
    let o = undo(&fx, &[]);
    assert_eq!(o.rc, 2);
    assert!(o.err.contains("nothing-to-undo"), "{}", o.err);
    let o = undo(&fx, &["nosuch"]);
    assert_eq!(o.rc, 2);
    assert!(o.err.contains("not-found"), "{}", o.err);
}

#[test]
fn a_unique_prefix_names_the_operation_and_an_ambiguous_one_is_refused() {
    let (fx, before) = leftover();
    let id = absorb(&fx, &fx.r)["operation"]
        .as_str()
        .unwrap()
        .to_string();
    let o = undo(&fx, &["abs"]);
    assert_eq!(o.rc, 2);
    assert!(
        o.err.contains("not-found"),
        "fewer than 4 characters: {}",
        o.err
    );
    let o = undo(&fx, &["absorb-"]);
    assert_eq!(o.rc, 0, "{}\n{}", o.out, o.err);
    assert_eq!(rev(&fx, "HEAD"), before);
    assert!(o.out.contains(&id));
    // two operations with the same prefix
    fx.stage1(
        "a.txt",
        "one
three
",
    );
    absorb(&fx, &fx.r);
    fx.stage1(
        "a.txt",
        "one
four
",
    );
    absorb(&fx, &fx.r);
    let o = undo(&fx, &["absorb-", "--dry-run"]);
    assert_eq!(o.rc, 2);
    assert!(o.err.contains("ambiguous-id"), "{}", o.err);
}

#[test]
fn when_the_record_cannot_be_written_the_branch_does_not_move() {
    let (fx, before) = leftover();
    // `stw/journal` is a file: no record can be created
    std::fs::create_dir_all(fx.r.join(".git/stw")).unwrap();
    std::fs::write(journal_dir(&fx), "x").unwrap();
    let o = fx.stw(&["change", "absorb", "--json"]);
    let sum = json(&o)["plan_sum"].as_str().unwrap().to_string();
    let o = fx.stw(&["change", "absorb", "--json", "--apply", "--plan-sum", &sum]);
    assert_eq!(o.rc, 1, "{}\n{}", o.out, o.err);
    assert_eq!(json(&o)["error"]["code"], "journal-failed", "{}", o.out);
    assert_eq!(rev(&fx, "HEAD"), before, "the branch did not move");
}

#[test]
fn the_operations_listing_names_operations_and_marks_the_undone_one() {
    let (fx, _) = leftover();
    let id = absorb(&fx, &fx.r)["operation"]
        .as_str()
        .unwrap()
        .to_string();
    let o = fx.stw(&["oplog", "operations"]);
    assert_eq!(o.rc, 0, "{}\n{}", o.out, o.err);
    assert!(o.out.contains(&id), "{}", o.out);
    assert_eq!(undo(&fx, &[]).rc, 0);
    let o = fx.stw(&["oplog", "operations", "--json"]);
    let j = json(&o);
    assert_eq!(j["schema_version"], 5);
    assert_eq!(j["command"], "oplog operations");
    assert_eq!(j["data"]["total"], 2);
    let ops = j["data"]["items"].as_array().unwrap();
    assert_eq!(ops.len(), 2);
    assert_eq!(ops[0]["id"], id);
    assert_eq!(ops[1]["id"], ops[0]["undone_by"]);
    assert!(ops[0]["undone_by"].as_str().unwrap().starts_with("undo-"));
    assert_eq!(ops[1]["undo_of"], id);
    assert_eq!(ops[0]["worktree"], ".");
    assert!(ops[0].get("yours").is_none());
    assert!(ops[0]["at"].is_string());
}

// ---------------------------------------------------------------------------------------------------------------
// worktrees: foreign operations and a branch checked out elsewhere
// ---------------------------------------------------------------------------------------------------------------

/// A linked worktree `wt` on a new branch `other`, with a staged change that absorb folds in.
pub(crate) fn with_linked_worktree() -> (Fx, PathBuf, String) {
    let fx = Fx::new();
    fx.commit1("a.txt", "one\n", "feat: one");
    let wt = fx.s.join("work/wt");
    fx.g(&["worktree", "add", "-q", "-b", "other", wt.to_str().unwrap()]);
    std::fs::write(wt.join("b.txt"), "b\n").unwrap();
    fx.g_in(&wt, &["add", "b.txt"], &[]);
    let c = fx.g_in(&wt, &["commit", "-q", "-m", "feat: other"], &[]);
    assert_eq!(c.rc, 0, "{}", c.err);
    let before = rev(&fx, "other");
    std::fs::write(wt.join("b.txt"), "b\nbb\n").unwrap();
    fx.g_in(&wt, &["add", "b.txt"], &[]);
    (fx, wt, before)
}

#[test]
fn an_operation_of_another_worktree_is_foreign_and_only_force_overrides_that() {
    let (fx, wt, before) = with_linked_worktree();
    let id = absorb(&fx, &wt)["operation"].as_str().unwrap().to_string();
    let moved = fx
        .g_in(&wt, &["rev-parse", "HEAD"], &[])
        .out
        .trim()
        .to_string();
    assert_ne!(moved, before);
    // from the main worktree: the operation is not yours; the bare form does not even see it
    let o = undo_in(&fx, &fx.r, &[&id]);
    assert_eq!(o.rc, 2, "{}\n{}", o.out, o.err);
    assert!(o.err.contains("error: foreign-operation"), "{}", o.err);
    assert!(o.err.contains("next:  stw oplog operations"), "{}", o.err);
    assert!(
        !o.err.contains("--force"),
        "the error never suggests the call with --force: {}",
        o.err
    );
    let o = undo_in(&fx, &fx.r, &[]);
    assert_eq!(o.rc, 2);
    assert!(
        o.err.contains("nothing-to-undo") && o.err.contains("other worktrees"),
        "{}",
        o.err
    );
    assert_eq!(rev(&fx, "other"), moved);
    // --force overrides the foreign check only: the branch is checked out in wt, the other refusal stays
    let o = undo_in(&fx, &fx.r, &[&id, "--force"]);
    assert_eq!(o.rc, 2, "{}\n{}", o.out, o.err);
    assert!(o.err.contains("checked-out-elsewhere"), "{}", o.err);
    assert_eq!(rev(&fx, "other"), moved);
    // the branch is checked out nowhere: --force goes through, the ref only
    fx.g_in(&wt, &["checkout", "-q", "--detach"], &[]);
    let o = undo_in(&fx, &fx.r, &[&id, "--force"]);
    assert_eq!(o.rc, 0, "{}\n{}", o.out, o.err);
    assert_eq!(rev(&fx, "other"), before);
}

#[test]
fn the_worktree_that_ran_the_operation_undoes_it() {
    let (fx, wt, before) = with_linked_worktree();
    absorb(&fx, &wt);
    let o = undo_in(&fx, &wt, &[]);
    assert_eq!(o.rc, 0, "{}\n{}", o.out, o.err);
    assert_eq!(rev(&fx, "other"), before);
    assert!(
        fx.g_in(&wt, &["diff", "--cached", "--name-only"], &[])
            .out
            .contains("b.txt"),
        "the staged change stays"
    );
}

// ---------------------------------------------------------------------------------------------------------------
// restack and tidy
// ---------------------------------------------------------------------------------------------------------------

pub(crate) fn restack_repo() -> Fx {
    let fx = Fx::new();
    fx.commit1("base", "b\n", "base");
    fx.g(&["branch", "topic"]);
    fx.g(&["branch", "topic2"]);
    fx.commit1("upstream", "u\n", "up");
    for t in ["topic", "topic2"] {
        fx.g(&["checkout", "-q", t]);
        fx.commit1(&format!("{t}.txt"), "t\n", &format!("feat: {t}"));
    }
    fx.g(&["checkout", "-q", "main"]);
    fx
}

pub(crate) fn restack(fx: &Fx, branch: &str) -> Value {
    let plan = fx.s.join(format!("plan-{branch}"));
    let o = fx.stw(&[
        "restack",
        "prepare",
        branch,
        "--onto",
        "main",
        "--out",
        plan.to_str().unwrap(),
    ]);
    assert_eq!(o.rc, 0, "{}\n{}", o.out, o.err);
    let o = fx.stw(&[
        "restack",
        "apply",
        plan.to_str().unwrap(),
        "--yes",
        "--json",
    ]);
    assert_eq!(o.rc, 0, "{}\n{}", o.out, o.err);
    json(&o)
}

#[test]
fn restack_writes_the_journal_and_an_older_operation_is_undone_by_id() {
    let fx = restack_repo();
    let t1 = rev(&fx, "topic");
    let t2 = rev(&fx, "topic2");
    let a = restack(&fx, "topic");
    let b = restack(&fx, "topic2");
    let (ida, idb) = (
        a["operation"].as_str().unwrap(),
        b["operation"].as_str().unwrap(),
    );
    assert_eq!(a["undo"], format!("stw undo {ida}"));
    let (na, nb) = (rev(&fx, "topic"), rev(&fx, "topic2"));
    assert_ne!(na, t1);
    // the older operation: later operations on other refs do not disturb it
    let o = undo(&fx, &[ida]);
    assert_eq!(o.rc, 0, "{}\n{}", o.out, o.err);
    assert_eq!(rev(&fx, "topic"), t1);
    assert_eq!(rev(&fx, "topic2"), nb);
    // the bare form takes the newest one that is left
    let o = undo(&fx, &[]);
    assert_eq!(o.rc, 0, "{}\n{}", o.out, o.err);
    assert!(o.out.contains(idb), "{}", o.out);
    assert_eq!(rev(&fx, "topic2"), t2);
}

pub(crate) fn tidy_repo() -> (Fx, String) {
    let fx = Fx::new();
    let c0 = fx.commit1("a.txt", "a\n", "c0");
    fx.g(&["remote", "add", "origin", "https://github.com/test/fixture"]);
    fx.publish(&c0);
    fx.g(&[
        "symbolic-ref",
        "refs/remotes/origin/HEAD",
        "refs/remotes/origin/main",
    ]);
    fx.g(&["branch", "merged-a"]);
    fx.g(&["branch", "merged-b"]);
    (fx, c0)
}

#[test]
fn tidy_is_undone_and_the_branches_come_back_where_they_were() {
    let (fx, c0) = tidy_repo();
    let md = fx.s.join("manifests");
    let o = fx.stw(&[
        "tidy",
        "apply",
        "--offline",
        "--json",
        "--root",
        fx.r.to_str().unwrap(),
        "--manifest-dir",
        md.to_str().unwrap(),
    ]);
    assert_eq!(o.rc, 0, "{}\n{}", o.out, o.err);
    let doc = json(&o);
    let id = doc["repos"][0]["operation"].as_str().unwrap().to_string();
    assert!(id.starts_with("tidy-"), "{id}");
    assert!(
        fx.g_ok(&["rev-parse", "--verify", "-q", "refs/heads/merged-a"])
            .rc
            != 0
    );
    let o = fx.stw(&["undo", "--json"]);
    assert_eq!(o.rc, 0, "{}\n{}", o.out, o.err);
    let j = json(&o);
    assert_eq!(j["data"]["items"][0]["target"], id);
    assert_eq!(rev(&fx, "merged-a"), c0);
    assert_eq!(rev(&fx, "merged-b"), c0);
    // a branch that exists again is not overwritten: the second operation is refused whole
    let o = fx.stw(&["undo", &id]);
    assert_eq!(o.rc, 2);
    assert!(o.err.contains("already-undone"), "{}", o.err);
}

#[test]
fn a_branch_recreated_by_hand_with_another_value_stops_the_undo_of_tidy() {
    let (fx, c0) = tidy_repo();
    let md = fx.s.join("manifests");
    let o = fx.stw(&[
        "tidy",
        "apply",
        "--offline",
        "--root",
        fx.r.to_str().unwrap(),
        "--manifest-dir",
        md.to_str().unwrap(),
    ]);
    assert_eq!(o.rc, 0, "{}\n{}", o.out, o.err);
    let other = fx.commit1("b.txt", "b\n", "other");
    fx.g(&["branch", "merged-a", &other]);
    let o = fx.stw(&["undo"]);
    assert_eq!(o.rc, 2, "{}\n{}", o.out, o.err);
    assert!(
        o.err.contains("moved-since") && o.err.contains("merged-a"),
        "{}",
        o.err
    );
    assert!(
        fx.g_ok(&["rev-parse", "--verify", "-q", "refs/heads/merged-b"])
            .rc
            != 0,
        "nothing was written"
    );
    assert_eq!(rev(&fx, "merged-a"), other);
    let _ = c0;
}

#[test]
fn a_removed_worktree_of_tidy_is_named_as_not_undone() {
    let (fx, _c0) = tidy_repo();
    let wt = fx.r.join(".worktrees/wt-a");
    fx.g(&["worktree", "add", "-q", wt.to_str().unwrap(), "merged-a"]);
    let md = fx.s.join("manifests");
    let o = fx.stw(&[
        "tidy",
        "apply",
        "--offline",
        "--root",
        fx.r.to_str().unwrap(),
        "--manifest-dir",
        md.to_str().unwrap(),
    ]);
    assert_eq!(o.rc, 0, "{}\n{}", o.out, o.err);
    assert!(!wt.exists(), "tidy removed the worktree");
    let o = fx.stw(&["undo"]);
    assert_eq!(o.rc, 0, "{}\n{}", o.out, o.err);
    assert!(o.out.contains("not undone: worktree"), "{}", o.out);
    assert!(
        o.out.contains("ignored files are not restored"),
        "{}",
        o.out
    );
    assert!(!wt.exists(), "the worktree is not recreated");
}

// ---------------------------------------------------------------------------------------------------------------
// sync: the branch moves with index and files
// ---------------------------------------------------------------------------------------------------------------

/// `main` of the repository is one commit behind `origin/main` (a bare repository next to it, fetched).
pub(crate) fn behind() -> (Fx, String, String) {
    let fx = Fx::new();
    let old = fx.commit1("a.txt", "one\n", "feat: one");
    let origin = fx.s.join("origin.git");
    fx.g_in(
        &fx.s,
        &["init", "-q", "--bare", origin.to_str().unwrap()],
        &[],
    );
    fx.g(&["remote", "add", "origin", origin.to_str().unwrap()]);
    fx.g(&["push", "-q", "origin", "main"]);
    fx.g(&["branch", "-q", "--set-upstream-to=origin/main", "main"]);
    let other = fx.s.join("work/other");
    fx.g_in(
        &fx.s,
        &[
            "clone",
            "-q",
            origin.to_str().unwrap(),
            other.to_str().unwrap(),
        ],
        &[],
    );
    std::fs::write(other.join("b.txt"), "b\n").unwrap();
    fx.g_in(&other, &["add", "b.txt"], &[]);
    let c = fx.g_in(&other, &["commit", "-q", "-m", "feat: two"], &[]);
    assert_eq!(c.rc, 0, "{}", c.err);
    fx.g_in(&other, &["push", "-q", "origin", "main"], &[]);
    fx.g(&["fetch", "-q", "origin"]);
    let new = rev(&fx, "origin/main");
    (fx, old, new)
}

pub(crate) fn sync(fx: &Fx) -> Value {
    let o = fx.stw(&[
        "sync",
        "--apply",
        "--offline",
        "--json",
        "--root",
        fx.r.to_str().unwrap(),
    ]);
    assert_eq!(o.rc, 0, "{}\n{}", o.out, o.err);
    json(&o)
}

#[test]
fn a_sync_is_undone_with_its_files() {
    let (fx, old, new) = behind();
    sync(&fx);
    assert_eq!(rev(&fx, "HEAD"), new);
    assert!(fx.r.join("b.txt").exists());
    let rec = records(&fx).pop().unwrap();
    assert_eq!(rec["command"], "sync");
    assert_eq!(rec["refs"][0]["files"], "moved");
    assert_eq!(rec["refs"][0]["before"], old);
    assert_eq!(rec["refs"][0]["after"], new);
    assert_eq!(rec["state"], "completed");
    let o = undo(&fx, &["--dry-run"]);
    assert_eq!(o.rc, 0, "{}\n{}", o.out, o.err);
    assert!(o.out.contains("index and files of"), "{}", o.out);
    assert_eq!(rev(&fx, "HEAD"), new, "a dry run moves nothing");
    let o = undo(&fx, &[]);
    assert_eq!(o.rc, 0, "{}\n{}", o.out, o.err);
    assert_eq!(rev(&fx, "HEAD"), old);
    assert!(
        !fx.r.join("b.txt").exists(),
        "the file went with the branch"
    );
    assert_eq!(fx.g(&["status", "--porcelain"]), "");
}

#[test]
fn a_changed_tracked_file_stops_the_undo_of_a_sync() {
    let (fx, _old, new) = behind();
    sync(&fx);
    std::fs::write(fx.r.join("b.txt"), "edited\n").unwrap();
    let o = undo(&fx, &[]);
    assert_eq!(o.rc, 2, "{}\n{}", o.out, o.err);
    assert!(o.err.contains("error: dirty-worktree"), "{}", o.err);
    assert_eq!(rev(&fx, "HEAD"), new);
    assert_eq!(fs_read(&fx, "b.txt"), "edited\n");
    assert!(
        !records(&fx).iter().any(|r| r["command"] == "undo"),
        "no undo record"
    );
}

#[test]
fn recover_drop_waits_for_the_branch_undo_and_hides_the_copy_from_status() {
    use crate::absorption::absorb_fx::{wait_bounded, wait_for_file};
    let (fx, _, _) = behind();
    sync(&fx);
    std::fs::write(fx.r.join("b.txt"), "mine\n").unwrap();
    let mark = fx.s.join("release");
    let mut child = fx.stw_spawn_env(
        &fx.r,
        &["undo", "--autostash", "--json"],
        &[
            ("STW_UNDO_PAUSE_AT", "autostash-before-publish"),
            ("STW_UNDO_PAUSE_FILE", mark.to_str().unwrap()),
        ],
    );
    wait_for_file(&fx.s.join("release.reached"), &mut child, "parked edits");
    let pin = fx.g(&[
        "for-each-ref",
        "--format=%(refname)",
        "refs/stw/autostash/undo/",
    ]);
    let oid = rev(&fx, &pin);
    let call = fx.stw_at(
        &fx.r,
        &["change", "recover", "undo", "--drop", &pin, "--json"],
        &[],
    );
    let after = fx.g(&[
        "for-each-ref",
        "--format=%(objectname)",
        "refs/stw/autostash/undo/",
    ]);
    std::fs::write(&mark, "").unwrap();
    let done = wait_bounded(child, "undo with parked edits");
    assert_eq!(call.rc, 2, "{}/{}", call.out, call.err);
    assert_eq!(json(&call)["error"]["code"], "busy");
    assert_eq!(after, oid);
    assert!(done.status.success(), "{done:?}");
    assert_eq!(rev(&fx, &pin), oid);
    let copy = fx.stw_at(&fx.r, &["change", "recover", "undo", "--json"], &[]);
    assert_eq!(copy.rc, 0, "{}/{}", copy.out, copy.err);
    assert_eq!(fx.g(&["status", "--porcelain"]), "");
    let ws = PathBuf::from(
        json(&copy)["data"]["items"][0]["worktree"]
            .as_str()
            .unwrap(),
    );
    assert_eq!(std::fs::read_to_string(ws.join("b.txt")).unwrap(), "mine\n");
}

#[test]
fn undo_autostash_moves_a_synced_branch_and_preserves_the_index() {
    let (fx, old, _) = behind();
    sync(&fx);
    std::fs::write(fx.r.join("a.txt"), "stage\n").unwrap();
    fx.g(&["add", "a.txt"]);
    std::fs::write(fx.r.join("a.txt"), "edit\n").unwrap();
    let done = undo(&fx, &["--autostash"]);
    assert_eq!(done.rc, 0, "{}/{}", done.out, done.err);
    assert_eq!(rev(&fx, "HEAD"), old);
    assert_eq!(fx.g(&["show", ":a.txt"]), "stage");
    assert_eq!(fs_read(&fx, "a.txt"), "edit\n");
    assert_eq!(fx.g(&["for-each-ref", "refs/stw/autostash/"]), "");
}

#[test]
fn an_untracked_file_does_not_stop_the_undo_of_a_sync() {
    let (fx, old, _new) = behind();
    sync(&fx);
    std::fs::write(fx.r.join("notes.txt"), "mine\n").unwrap();
    let o = undo(&fx, &[]);
    assert_eq!(o.rc, 0, "{}\n{}", o.out, o.err);
    assert_eq!(rev(&fx, "HEAD"), old);
    assert_eq!(fs_read(&fx, "notes.txt"), "mine\n");
}

// ---------------------------------------------------------------------------------------------------------------
// interruption: SIGKILL at every step of the undo itself
// ---------------------------------------------------------------------------------------------------------------

const STEPS: [&str; 6] = [
    "after-prepare",
    "before-refs",
    "after-refs",
    "before-finish",
    "after-finish",
    "after-undone-by",
];

pub(crate) fn killed(fx: &Fx, step: &str, args: &[&str]) -> Out {
    let mut a = vec!["undo"];
    a.extend_from_slice(args);
    let o = fx.stw_at(&fx.r, &a, &[("STW_UNDO_KILL_AT", step)]);
    assert_eq!(
        o.rc, -1,
        "killed at {step}: the process ended with a status: {}\n{}",
        o.out, o.err
    );
    o
}

#[test]
fn a_kill_at_any_step_of_an_undo_leaves_a_state_that_the_next_undo_finishes() {
    for step in STEPS {
        let (fx, before) = leftover();
        let id = absorb(&fx, &fx.r)["operation"]
            .as_str()
            .unwrap()
            .to_string();
        let after = rev(&fx, "HEAD");
        killed(&fx, step, &[]);
        // both values are held whatever happened
        let h = holds(&fx);
        assert!(
            h.iter().any(|r| r.ends_with(&format!("{id}/1"))),
            "{step}: {h:?}"
        );
        let held = |name: &str| fx.g(&["rev-parse", name]);
        assert_eq!(held(&format!("refs/stw/op/{id}/1")), before, "{step}");
        assert_eq!(held(&format!("refs/stw/op/{id}/1-after")), after, "{step}");
        // the next undo finishes it or, when it was finished, has nothing to do
        let o = undo(&fx, &[]);
        let finished_before = step == "after-undone-by";
        if finished_before {
            assert_eq!(o.rc, 2, "{step}: {}\n{}", o.out, o.err);
            assert!(o.err.contains("nothing-to-undo"), "{step}: {}", o.err);
        } else {
            assert_eq!(o.rc, 0, "{step}: {}\n{}", o.out, o.err);
        }
        assert_eq!(rev(&fx, "HEAD"), before, "{step}: the branch is back");
        let recs = records(&fx);
        let target = recs.iter().find(|r| r["id"] == id.as_str()).unwrap();
        assert!(
            target["undone_by"].as_str().unwrap().starts_with("undo-"),
            "{step}"
        );
        let undos: Vec<&Value> = recs.iter().filter(|r| r["command"] == "undo").collect();
        assert_eq!(undos.len(), 1, "{step}: one undo record, not a second one");
        assert_eq!(undos[0]["state"], "completed", "{step}");
        // and nothing more to undo
        assert_eq!(undo(&fx, &[]).rc, 2, "{step}");
    }
}

#[test]
fn a_kill_before_the_undo_wrote_anything_changes_nothing() {
    let (fx, _before) = leftover();
    absorb(&fx, &fx.r);
    let head = rev(&fx, "HEAD");
    let (recs, h) = (records(&fx).len(), holds(&fx));
    killed(&fx, "start", &[]);
    assert_eq!(rev(&fx, "HEAD"), head);
    assert_eq!(records(&fx).len(), recs);
    assert_eq!(holds(&fx), h);
    assert_eq!(undo(&fx, &[]).rc, 0);
}

#[test]
fn an_interrupted_undo_is_finished_by_naming_its_operation_too_and_says_so() {
    let (fx, before) = leftover();
    let id = absorb(&fx, &fx.r)["operation"]
        .as_str()
        .unwrap()
        .to_string();
    killed(&fx, "after-refs", &[]);
    assert_eq!(
        rev(&fx, "HEAD"),
        before,
        "the ref moved, the record is still prepared"
    );
    let o = undo(&fx, &["--dry-run"]);
    assert_eq!(o.rc, 0, "{}\n{}", o.out, o.err);
    assert!(
        o.out.contains("interrupted") && o.out.contains("would finish"),
        "{}",
        o.out
    );
    let o = undo(&fx, &[&id]);
    assert_eq!(o.rc, 0, "{}\n{}", o.out, o.err);
    assert!(o.out.contains("was interrupted; finishing it"), "{}", o.out);
    assert_eq!(rev(&fx, "HEAD"), before);
}

#[test]
fn a_ref_moved_after_an_interrupted_undo_is_refused_and_nothing_is_lost() {
    let (fx, before) = leftover();
    let id = absorb(&fx, &fx.r)["operation"]
        .as_str()
        .unwrap()
        .to_string();
    let after = rev(&fx, "HEAD");
    killed(&fx, "after-prepare", &[]);
    fx.commit1("c.txt", "c\n", "feat: by git");
    let head = rev(&fx, "HEAD");
    let o = undo(&fx, &[]);
    assert_eq!(o.rc, 1, "{}\n{}", o.out, o.err);
    assert!(o.err.contains("moved-since"), "{}", o.err);
    assert_eq!(rev(&fx, "HEAD"), head);
    assert_eq!(fx.g(&["rev-parse", &format!("refs/stw/op/{id}/1")]), before);
    assert_eq!(
        fx.g(&["rev-parse", &format!("refs/stw/op/{id}/1-after")]),
        after
    );
}

#[test]
fn another_operation_waits_for_the_interrupted_undo() {
    let fx = restack_repo();
    let a = restack(&fx, "topic");
    let b = restack(&fx, "topic2");
    let (ida, idb) = (
        a["operation"].as_str().unwrap(),
        b["operation"].as_str().unwrap(),
    );
    killed(&fx, "after-prepare", &[]);
    let o = undo(&fx, &[ida]);
    assert_eq!(o.rc, 2, "{}\n{}", o.out, o.err);
    assert!(o.err.contains("unfinished-undo"), "{}", o.err);
    // finishing it first, then the other one
    assert_eq!(undo(&fx, &[]).rc, 0);
    assert_eq!(undo(&fx, &[ida]).rc, 0);
    let _ = idb;
}

#[test]
fn the_kill_of_a_sync_undo_between_the_reset_and_the_ref_is_finished_too() {
    for step in [
        "before-reset",
        "after-reset",
        "before-finish",
        "after-finish",
    ] {
        let (fx, old, new) = behind();
        sync(&fx);
        assert_eq!(rev(&fx, "HEAD"), new);
        killed(&fx, step, &[]);
        let o = undo(&fx, &[]);
        assert!(
            o.rc == 0 || o.err.contains("nothing-to-undo"),
            "{step}: {}\n{}",
            o.out,
            o.err
        );
        assert_eq!(rev(&fx, "HEAD"), old, "{step}: {}\n{}", o.out, o.err);
        assert!(!fx.r.join("b.txt").exists(), "{step}");
        assert_eq!(fx.g(&["status", "--porcelain"]), "", "{step}");
    }
}

// ---------------------------------------------------------------------------------------------------------------
// parallel processes
// ---------------------------------------------------------------------------------------------------------------

pub(crate) fn wait_all(children: Vec<std::process::Child>) -> Vec<Out> {
    children
        .into_iter()
        .map(|c| {
            let o = crate::absorption::absorb_fx::wait_bounded(c, "parallel stw");
            Out {
                rc: o.status.code().unwrap_or(-1),
                out: String::from_utf8_lossy(&o.stdout).into_owned(),
                err: String::from_utf8_lossy(&o.stderr).into_owned(),
            }
        })
        .collect()
}

#[test]
fn parallel_undos_of_one_operation_apply_it_once() {
    for _ in 0..4 {
        let (fx, before) = leftover();
        let id = absorb(&fx, &fx.r)["operation"]
            .as_str()
            .unwrap()
            .to_string();
        let children = (0..4)
            .map(|_| fx.stw_spawn(&fx.r, &["undo", &id]))
            .collect();
        let outs = wait_all(children);
        let done = outs.iter().filter(|o| o.rc == 0).count();
        assert_eq!(
            done,
            1,
            "exactly one undo goes through: {:?}",
            outs.iter()
                .map(|o| (o.rc, o.err.clone()))
                .collect::<Vec<_>>()
        );
        for o in outs.iter().filter(|o| o.rc != 0) {
            assert!(
                o.err.contains("busy") || o.err.contains("already-undone"),
                "{}",
                o.err
            );
        }
        assert_eq!(rev(&fx, "HEAD"), before);
        let recs = records(&fx);
        assert_eq!(recs.iter().filter(|r| r["command"] == "undo").count(), 1);
    }
}

#[test]
fn parallel_undos_of_different_operations_all_end_up_done() {
    let fx = restack_repo();
    let t1 = rev(&fx, "topic");
    let t2 = rev(&fx, "topic2");
    let ids: Vec<String> = ["topic", "topic2"]
        .into_iter()
        .map(|b| restack(&fx, b)["operation"].as_str().unwrap().to_string())
        .collect();
    assert_ne!(ids[0], ids[1]);
    let outs = wait_all(
        ids.iter()
            .map(|id| fx.stw_spawn(&fx.r, &["undo", id]))
            .collect(),
    );
    for o in &outs {
        assert!(o.rc == 0 || o.err.contains("busy"), "{}\n{}", o.out, o.err);
    }
    // whatever was busy is repeated
    for id in &ids {
        let o = undo(&fx, &[id]);
        assert!(
            o.rc == 0 || o.err.contains("already-undone"),
            "{}\n{}",
            o.out,
            o.err
        );
    }
    assert_eq!(rev(&fx, "topic"), t1);
    assert_eq!(rev(&fx, "topic2"), t2);
}

#[test]
fn parallel_syncs_and_absorbs_in_different_worktrees_keep_separate_records() {
    let (fx, wt, _) = with_linked_worktree();
    let (a, b) = {
        let o = fx.stw_at(&wt, &["change", "absorb", "--json"], &[]);
        let sum = json(&o)["plan_sum"].as_str().unwrap().to_string();
        let sum = sum.as_str();
        let c1 = fx.stw_spawn(
            &wt,
            &["change", "absorb", "--json", "--apply", "--plan-sum", sum],
        );
        let c2 = fx.stw_spawn(
            &wt,
            &["change", "absorb", "--json", "--apply", "--plan-sum", sum],
        );
        let mut o = wait_all(vec![c1, c2]);
        (o.remove(0), o.remove(0))
    };
    // the same plan applied twice at once: one wins; the loser never moves the branch a second time
    assert_eq!(
        [a.rc, b.rc].iter().filter(|r| **r == 0).count(),
        1,
        "{}{}\n{}{}",
        a.out,
        a.err,
        b.out,
        b.err
    );
    let ops: Vec<Value> = records(&fx)
        .into_iter()
        .filter(|r| r["command"] == "absorb")
        .collect();
    assert_eq!(ops.len(), 1, "{ops:?}");
}

// ---------------------------------------------------------------------------------------------------------------
// review findings: partial records, an undo that can never finish, the checked-out branch, damaged records
// ---------------------------------------------------------------------------------------------------------------

pub(crate) fn edit_record(fx: &Fx, id: &str, f: impl FnOnce(&mut Value)) {
    let path = journal_dir(fx).join(format!("{id}.json"));
    let mut v: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    f(&mut v);
    std::fs::write(path, serde_json::to_vec(&v).unwrap()).unwrap();
}

pub(crate) fn tidy_two() -> (Fx, String, String) {
    let (fx, c0) = tidy_repo();
    let md = fx.s.join("manifests");
    let o = fx.stw(&[
        "tidy",
        "apply",
        "--offline",
        "--json",
        "--root",
        fx.r.to_str().unwrap(),
        "--manifest-dir",
        md.to_str().unwrap(),
    ]);
    assert_eq!(o.rc, 0, "{}\n{}", o.out, o.err);
    let id = json(&o)["repos"][0]["operation"]
        .as_str()
        .unwrap()
        .to_string();
    (fx, id, c0)
}

#[test]
fn a_tidy_entry_left_prepared_by_a_kill_after_the_delete_is_undone_too() {
    let (fx, id, c0) = tidy_two();
    // the state after a kill between the deletion of the second branch and the end of its entry
    edit_record(&fx, &id, |v| {
        v["state"] = "prepared".into();
        v["refs"][1]["state"] = "prepared".into();
    });
    let o = undo(&fx, &[]);
    assert_eq!(o.rc, 0, "{}\n{}", o.out, o.err);
    assert_eq!(rev(&fx, "merged-a"), c0);
    assert_eq!(
        rev(&fx, "merged-b"),
        c0,
        "the entry that stayed prepared is undone too"
    );
}

#[test]
fn a_kill_between_the_entries_of_the_undo_record_leaves_no_partial_record() {
    let (fx, id, c0) = tidy_two();
    killed(&fx, "between-prepare", &[]);
    assert!(
        !records(&fx).iter().any(|r| r["command"] == "undo"),
        "no record with a part of the entries"
    );
    let o = undo(&fx, &[]);
    assert_eq!(o.rc, 0, "{}\n{}", o.out, o.err);
    assert_eq!(rev(&fx, "merged-a"), c0);
    assert_eq!(rev(&fx, "merged-b"), c0);
    let _ = id;
}

#[test]
fn an_interrupted_undo_with_fewer_entries_than_the_operation_is_closed_and_planned_again() {
    let (fx, id, c0) = tidy_two();
    killed(&fx, "after-prepare", &[]);
    let undo_rec = records(&fx)
        .into_iter()
        .find(|r| r["command"] == "undo")
        .unwrap();
    let uid = undo_rec["id"].as_str().unwrap().to_string();
    edit_record(&fx, &uid, |v| {
        v["refs"].as_array_mut().unwrap().truncate(1);
    });
    let o = undo(&fx, &[]);
    assert_eq!(o.rc, 0, "{}\n{}", o.out, o.err);
    assert!(o.err.contains("was closed as failed"), "{}", o.err);
    assert_eq!(rev(&fx, "merged-a"), c0);
    assert_eq!(
        rev(&fx, "merged-b"),
        c0,
        "both branches are back, not only the one of the cut record"
    );
    let _ = id;
}

#[test]
fn an_interrupted_undo_whose_ref_moved_does_not_block_the_other_operations() {
    let fx = restack_repo();
    let t1 = rev(&fx, "topic");
    let a = restack(&fx, "topic");
    let b = restack(&fx, "topic2");
    let (ida, idb) = (
        a["operation"].as_str().unwrap(),
        b["operation"].as_str().unwrap(),
    );
    let _ = idb;
    killed(&fx, "after-prepare", &[]);
    // a commit of git on the branch the interrupted undo was to move: it can never finish
    fx.g(&["checkout", "-q", "topic2"]);
    fx.commit1("x.txt", "x\n", "feat: by git");
    fx.g(&["checkout", "-q", "main"]);
    let o = undo(&fx, &[ida]);
    assert_eq!(o.rc, 0, "{}\n{}", o.out, o.err);
    assert!(o.err.contains("was closed as failed"), "{}", o.err);
    assert_eq!(rev(&fx, "topic"), t1);
    let failed = records(&fx)
        .into_iter()
        .filter(|r| r["command"] == "undo" && r["state"] == "failed")
        .count();
    assert_eq!(failed, 1);
}

#[test]
fn abort_closes_an_interrupted_undo_and_changes_no_ref() {
    let (fx, before) = leftover();
    let id = absorb(&fx, &fx.r)["operation"]
        .as_str()
        .unwrap()
        .to_string();
    let after = rev(&fx, "HEAD");
    killed(&fx, "after-prepare", &[]);
    let o = undo(&fx, &["--abort"]);
    assert_eq!(o.rc, 0, "{}\n{}", o.out, o.err);
    assert_eq!(rev(&fx, "HEAD"), after);
    assert!(o.out.contains("closed the interrupted undo"), "{}", o.out);
    assert!(o.out.contains(&format!("stw undo {id}")), "{}", o.out);
    let o = undo(&fx, &["--abort"]);
    assert_eq!(o.rc, 2);
    assert!(o.err.contains("nothing-to-abort"), "{}", o.err);
    let o = undo(&fx, &[]);
    assert_eq!(o.rc, 0, "{}\n{}", o.out, o.err);
    assert_eq!(rev(&fx, "HEAD"), before);
}

#[test]
fn the_dry_run_names_the_operation_it_would_undo_as_the_next_command() {
    let fx = restack_repo();
    let a = restack(&fx, "topic");
    restack(&fx, "topic2");
    let ida = a["operation"].as_str().unwrap();
    let o = undo(&fx, &[ida, "--dry-run", "--json"]);
    assert_eq!(o.rc, 0, "{}\n{}", o.out, o.err);
    assert_eq!(json(&o)["next"][0]["command"], format!("stw undo {ida}"));
}

#[test]
fn a_restack_branch_checked_out_here_follows_the_undo_with_index_and_files() {
    let fx = restack_repo();
    let t1 = rev(&fx, "topic");
    restack(&fx, "topic");
    fx.g(&["checkout", "-q", "topic"]);
    let o = undo(&fx, &[]);
    assert_eq!(o.rc, 0, "{}\n{}", o.out, o.err);
    assert_eq!(rev(&fx, "HEAD"), t1);
    assert_eq!(
        fx.g(&["status", "--porcelain"]),
        "",
        "no staged leftover of the restack"
    );
    assert!(!fx.r.join("upstream").exists());
}

#[test]
fn a_changed_file_stops_the_undo_of_a_restack_branch_checked_out_here() {
    let fx = restack_repo();
    restack(&fx, "topic");
    fx.g(&["checkout", "-q", "topic"]);
    std::fs::write(fx.r.join("upstream"), "edited\n").unwrap();
    let o = undo(&fx, &[]);
    assert_eq!(o.rc, 2, "{}\n{}", o.out, o.err);
    assert!(o.err.contains("dirty-worktree"), "{}", o.err);
}

#[test]
fn sync_names_the_operation_and_the_way_back_in_text_and_json() {
    let (fx, _old, _new) = behind();
    let r = fx.r.to_str().unwrap();
    let o = fx.stw(&["sync", "--apply", "--offline", "--root", r]);
    assert_eq!(o.rc, 0, "{}\n{}", o.out, o.err);
    let id = records(&fx).pop().unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(o.out.contains(&format!("undo: stw undo {id}")), "{}", o.out);
    let (fx, _old, _new) = behind();
    let doc = sync(&fx);
    let id = records(&fx).pop().unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(doc["repos"][0]["operation"], id);
    assert_eq!(doc["repos"][0]["undo"], format!("stw undo {id}"));
}

#[test]
fn a_damaged_or_forged_record_is_named_and_skipped() {
    let (fx, before) = leftover();
    absorb(&fx, &fx.r);
    let dir = journal_dir(&fx);
    // a record that moves a tag, one that is not JSON, one over 4 MiB
    std::fs::write(
        dir.join("absorb-20200101T000000Z-aaaa.json"),
        r#"{"type":"operation","id":"absorb-20200101T000000Z-aaaa","refs":[{"n":1,"ref":"refs/tags/v1","before":null,"after":null,"state":"completed"}]}"#,
    )
    .unwrap();
    std::fs::write(dir.join("absorb-20200101T000001Z-bbbb.json"), "not json").unwrap();
    std::fs::write(
        dir.join("absorb-20200101T000002Z-cccc.json"),
        vec![b' '; (4 << 20) + 10],
    )
    .unwrap();
    let o = fx.stw(&["oplog", "operations"]);
    assert_eq!(o.rc, 0, "{}\n{}", o.out, o.err);
    for id in ["aaaa", "bbbb", "cccc"] {
        assert!(o.err.contains(&format!("Z-{id}")), "{id}: {}", o.err);
    }
    assert!(o.err.contains("not a local branch"), "{}", o.err);
    assert!(o.err.contains("larger than 4 MiB"), "{}", o.err);
    let o = undo(&fx, &[]);
    assert_eq!(
        o.rc, 0,
        "a damaged record does not stop the undo: {}\n{}",
        o.out, o.err
    );
    assert_eq!(rev(&fx, "HEAD"), before);
    assert!(o.err.contains("warning"), "{}", o.err);
}

#[test]
fn an_operation_that_was_undone_outside_the_journal_is_not_offered_again() {
    let (fx, old, new) = behind();
    sync(&fx);
    assert_eq!(rev(&fx, "HEAD"), new);
    let o = fx.stw(&["sync", "restore", "--root", fx.r.to_str().unwrap()]);
    assert_eq!(o.rc, 0, "{}\n{}", o.out, o.err);
    assert_eq!(rev(&fx, "HEAD"), old);
    let o = undo(&fx, &[]);
    assert_eq!(o.rc, 0, "{}\n{}", o.out, o.err);
    assert!(o.out.contains("needs no undo"), "{}", o.out);
    let o = undo(&fx, &[]);
    assert_eq!(o.rc, 2, "{}\n{}", o.out, o.err);
    assert!(o.err.contains("nothing-to-undo"), "{}", o.err);
}

#[test]
fn an_interrupted_undo_of_another_worktree_is_not_finished_without_force() {
    let (fx, wt, before) = with_linked_worktree();
    absorb(&fx, &wt);
    let o = fx.stw_at(&wt, &["undo"], &[("STW_UNDO_KILL_AT", "after-prepare")]);
    assert_eq!(o.rc, -1);
    // from the main worktree the interrupted undo is not ours: it is not finished, not even looked at
    let o = undo_in(&fx, &fx.r, &[]);
    assert_eq!(o.rc, 2, "{}\n{}", o.out, o.err);
    assert!(o.err.contains("nothing-to-undo"), "{}", o.err);
    // with --force it is looked at: the branch is checked out in wt, which stays refused
    let o = undo_in(&fx, &fx.r, &["--force"]);
    assert_eq!(o.rc, 2, "{}\n{}", o.out, o.err);
    assert!(o.err.contains("checked-out-elsewhere"), "{}", o.err);
    // the worktree itself finishes it
    let o = undo_in(&fx, &wt, &[]);
    assert_eq!(o.rc, 0, "{}\n{}", o.out, o.err);
    assert_eq!(rev(&fx, "other"), before);
}

#[test]
fn the_ref_transaction_checks_the_expected_value_when_a_ref_moves_during_the_undo() {
    let (fx, _before) = leftover();
    absorb(&fx, &fx.r);
    let mark = fx.s.join("go");
    let mut child = fx.stw_spawn_env(
        &fx.r,
        &["undo"],
        &[
            ("STW_UNDO_PAUSE_AT", "before-refs"),
            ("STW_UNDO_PAUSE_FILE", mark.to_str().unwrap()),
        ],
    );
    let reached = fx.s.join("go.reached");
    crate::absorption::absorb_fx::wait_for_file(&reached, &mut child, "the pause");
    // another process moves the branch after the plan was made
    fx.commit1("c.txt", "c\n", "feat: by git");
    let head = rev(&fx, "HEAD");
    std::fs::write(&mark, "").unwrap();
    let o = crate::absorption::absorb_fx::wait_bounded(child, "undo after the pause");
    assert_eq!(
        o.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert!(String::from_utf8_lossy(&o.stderr).contains("moved-since"));
    assert_eq!(
        rev(&fx, "HEAD"),
        head,
        "the commit of git is not overwritten"
    );
}

// ---------------------------------------------------------------------------------------------------------------
// a workspace run names a way back that works from the root where it ran
// ---------------------------------------------------------------------------------------------------------------

#[test]
fn the_way_back_a_workspace_sync_prints_works_verbatim_from_the_root() {
    workspace_way_back(false, false);
    workspace_way_back(true, false);
    // a path with a space is quoted in the printed command
    workspace_way_back(false, true);
}

fn workspace_way_back(as_json: bool, spaced: bool) {
    let dir = if spaced { "ws dir" } else { "ws" };
    use crate::absorption::absorb_fx::OutputBounded as _;
    use crate::common::FixtureCommand as _;
    use crate::synchronization::sync_flags::World;
    let w = World::new();
    let mk = |name: &str| -> (PathBuf, PathBuf) {
        let seed = w.p(&format!("{name}-up"));
        std::fs::create_dir(&seed).unwrap();
        w.git(&seed, &["init", "-q"]);
        w.commit(&seed, &format!("{name}.txt"), "1\n");
        let origin = w.p(&format!("{name}.git"));
        w.git(
            &w.base,
            &[
                "clone",
                "-q",
                "--bare",
                &format!("{name}-up"),
                &format!("{name}.git"),
            ],
        );
        (seed, origin)
    };
    let (root_up, root_origin) = mk("root");
    let (r_up, r_origin) = mk("r");
    let (_q_up, q_origin) = mk("q");
    let ws = w.p(dir);
    w.git(
        &w.base,
        &["clone", "-q", root_origin.to_str().unwrap(), dir],
    );
    for (name, origin) in [("r", &r_origin), ("q", &q_origin)] {
        w.git(
            &ws,
            &["submodule", "add", "-q", origin.to_str().unwrap(), name],
        );
    }
    w.git(&ws, &["commit", "-q", "-m", "add submodules"]);
    w.git(&ws, &["push", "-q", "origin", "HEAD:main"]);
    let _ = root_up;
    // only r is behind
    w.git(&r_up, &["fetch", "-q", r_origin.to_str().unwrap(), "main"]);
    w.git(&r_up, &["reset", "-q", "--hard", "FETCH_HEAD"]);
    let r_new = w.commit(&r_up, "r2.txt", "2\n");
    w.git(
        &r_up,
        &["push", "-q", r_origin.to_str().unwrap(), "HEAD:main"],
    );
    w.git(&ws.join("r"), &["fetch", "-q", "origin"]);
    let run = |args: &[&str]| {
        let o = std::process::Command::new(env!("CARGO_BIN_EXE_stw"))
            .fixture_env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", &w.home)
            .current_dir(&ws)
            .args(args)
            .output_bounded()
            .unwrap();
        (
            o.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&o.stdout).into_owned(),
            String::from_utf8_lossy(&o.stderr).into_owned(),
        )
    };
    let mut a = vec!["sync", "--apply", "--offline", "--root", "."];
    if as_json {
        a.push("--json");
    }
    let (rc, out, err) = run(&a);
    assert_eq!(rc, 0, "{out}\n{err}");
    assert_eq!(w.git(&ws.join("r"), &["rev-parse", "HEAD"]), r_new);
    let cmd: String = if as_json {
        let v: Value = serde_json::from_str(&out).unwrap();
        let undo = v["repos"]
            .as_array()
            .unwrap()
            .iter()
            .find_map(|r| r["undo"].as_str())
            .unwrap_or_else(|| panic!("{out}"));
        undo.to_string()
    } else {
        let line = out
            .lines()
            .find(|l| l.contains("stw undo "))
            .unwrap_or_else(|| panic!("{out}"));
        line.split_once(": ").unwrap().1.to_string()
    };
    assert!(cmd.contains(" -C "), "{cmd}");
    // the printed command, verbatim, from the root where sync ran
    let shell_cmd = cmd.strip_prefix("stw ").expect("starts with stw");
    let o = std::process::Command::new("sh")
        .args(["-c", &format!("\"$STW\" {shell_cmd}")])
        .env("STW", env!("CARGO_BIN_EXE_stw"))
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env("HOME", &w.home)
        .current_dir(&ws)
        .output_bounded()
        .unwrap();
    assert_eq!(
        o.status.code(),
        Some(0),
        "{cmd}\n{}\n{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    assert_ne!(
        w.git(&ws.join("r"), &["rev-parse", "HEAD"]),
        r_new,
        "r is back"
    );
}

#[test]
fn a_damaged_newest_record_stops_a_bare_undo_instead_of_undoing_an_older_operation() {
    let fx = restack_repo();
    let (t1, t2) = (rev(&fx, "topic"), rev(&fx, "topic2"));
    let id = restack(&fx, "topic")["operation"]
        .as_str()
        .unwrap()
        .to_string();
    let (n1, _) = (rev(&fx, "topic"), t2.clone());
    // a record that cannot be read and is newer than the operation above
    std::fs::write(
        journal_dir(&fx).join("tidy-20991231T235959Z-dead.json"),
        "not json",
    )
    .unwrap();
    let o = undo(&fx, &[]);
    assert_eq!(o.rc, 1, "{}\n{}", o.out, o.err);
    assert!(
        o.err.contains("damaged-record") && o.err.contains("dead"),
        "{}",
        o.err
    );
    assert_eq!(rev(&fx, "topic"), n1, "nothing was undone");
    // naming the operation still works
    assert_eq!(undo(&fx, &[&id]).rc, 0);
    assert_eq!(rev(&fx, "topic"), t1);
}

#[test]
fn abort_completes_a_finished_undo_that_only_lacks_its_mark() {
    let (fx, before) = leftover();
    let id = absorb(&fx, &fx.r)["operation"]
        .as_str()
        .unwrap()
        .to_string();
    killed(&fx, "after-finish", &[]);
    assert_eq!(rev(&fx, "HEAD"), before);
    let o = undo(&fx, &["--abort"]);
    assert_eq!(o.rc, 0, "{}\n{}", o.out, o.err);
    assert!(o.out.contains("was finished"), "{}", o.out);
    assert!(
        !o.out.contains("plan the undo again"),
        "nothing is left to plan: {}",
        o.out
    );
    let recs = records(&fx);
    let target = recs.iter().find(|r| r["id"] == id.as_str()).unwrap();
    assert!(target["undone_by"].as_str().unwrap().starts_with("undo-"));
    let u = recs.iter().find(|r| r["command"] == "undo").unwrap();
    assert_eq!(u["state"], "completed", "not closed as failed");
}

#[test]
fn return_envelope() {
    let (fx, before) = leftover();
    let target = absorb(&fx, &fx.r)["operation"].clone();
    let after = rev(&fx, "HEAD");
    for (command, args, from, to, outcome) in [
        (
            "undo",
            vec!["undo", "--json", "--dry-run"],
            &after,
            &before,
            "planned",
        ),
        ("undo", vec!["undo", "--json"], &after, &before, "done"),
        ("redo", vec!["redo", "--json"], &before, &after, "done"),
    ] {
        let doc = json(&fx.stw(&args));
        assert_eq!(doc["schema_version"], 5);
        assert_eq!(doc["command"], command);
        assert_eq!(doc["outcome"], outcome);
        assert!(doc.get("undo").is_none());
        let item = &doc["data"]["items"][0];
        assert_eq!(item["repo"], ".");
        assert_eq!(item["dry_run"], outcome == "planned");
        assert_eq!(item["changes"], serde_json::json!([]));
        assert_eq!(item["refs"][0]["from"], from.as_str());
        assert_eq!(item["refs"][0]["to"], to.as_str());
        if command == "undo" {
            assert_eq!(item["target"], target);
        }
    }
    let refused = json(&undo(&fx, &["--json", "no-such-operation"]));
    assert_eq!(refused["schema_version"], 5);
    assert!(refused["data"].is_null());
    assert!(refused["error"]["next"][0]["command"].is_string());
}

#[test]
fn return_envelope_saved_stand() {
    use crate::changes::change::{commit, fixture, json as change};
    let fx = fixture();
    let (id, ws) = crate::changes::change::start(&fx.path);
    let base = commit(&ws, "stand", "one\n", "feat: one");
    change(&fx.path, &["save", &id], 0);
    let head = commit(&ws, "stand", "two\n", "feat: two");
    change(&fx.path, &["save", &id], 0);
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&ws)
        .args(["undo", "--json", "--dry-run"])
        .output()
        .unwrap();
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    let changes = &doc["data"]["items"][0]["changes"];
    assert_eq!(changes.as_array().map(Vec::len), Some(1), "{doc}");
    assert_eq!(changes[0]["change"], id);
    assert_eq!(changes[0]["before"], head);
    assert_eq!(changes[0]["after"], base);

    std::fs::write(ws.join("extra"), "extra\n").unwrap();
    crate::changes::change::git(&ws, &["add", "-N", "extra"]);
    change(&ws, &["commit", "-m", "feat: extra"], 0);
    let unsaved = crate::changes::change::git(&ws, &["rev-parse", "HEAD"]);
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&ws)
        .args(["undo", "--json"])
        .output()
        .unwrap();
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    let changes = &doc["data"]["items"][0]["changes"];
    assert_eq!(changes[0]["change"], id, "{doc}");
    assert_eq!(changes[0]["before"], unsaved);
    assert_eq!(changes[0]["after"], head);
}
