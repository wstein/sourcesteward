//! `stw redo`: the undo of an `undo` record with the compare-and-swap reversed. Refusals before any write, the
//! operations that undo covers, foreign operations, interrupted redos (SIGKILL at every step of the redo itself),
//! parallel processes, values that are gone and retention. Every repository is a throwaway one under the temp
//! directory (`absorb_fx::Fx`); `stw` runs with a cleared environment.
use std::path::Path;

use serde_json::Value;

use super::undo::{
    absorb, behind, edit_record, holds, journal_dir, json, leftover, records, restack,
    restack_repo, rev, sync, tidy_two, undo, undo_in, wait_all, with_linked_worktree,
};
use crate::absorption::absorb_fx::{Fx, Out};

fn redo_in(fx: &Fx, cwd: &Path, args: &[&str]) -> Out {
    let mut a = vec!["redo"];
    a.extend_from_slice(args);
    fx.stw_at(cwd, &a, &[])
}

fn redo(fx: &Fx, args: &[&str]) -> Out {
    redo_in(fx, &fx.r, args)
}

fn ok(o: &Out) {
    assert_eq!(o.rc, 0, "{}\n{}", o.out, o.err);
}

fn refused(o: &Out, code: &str) {
    assert_eq!(o.rc, 2, "{}\n{}", o.out, o.err);
    assert!(
        o.err.contains(&format!("error: {code}:")),
        "wanted {code}: {}",
        o.err
    );
}

/// The id of the newest record of `command`.
fn newest(fx: &Fx, command: &str) -> String {
    records(fx)
        .iter()
        .rev()
        .find(|r| r["command"] == command)
        .unwrap_or_else(|| panic!("no {command} record"))["id"]
        .as_str()
        .unwrap()
        .to_string()
}

fn record(fx: &Fx, id: &str) -> Value {
    records(fx)
        .into_iter()
        .find(|r| r["id"] == id)
        .unwrap_or_else(|| panic!("no record {id}"))
}

/// A repository where an absorb was done and undone. Returns (fx, commit before, commit after, operation, undo).
fn undone_absorb() -> (Fx, String, String, String, String) {
    let (fx, before) = leftover();
    let op = absorb(&fx, &fx.r)["operation"]
        .as_str()
        .unwrap()
        .to_string();
    let after = rev(&fx, "HEAD");
    ok(&undo(&fx, &[]));
    assert_eq!(rev(&fx, "HEAD"), before);
    let u = newest(&fx, "undo");
    (fx, before, after, op, u)
}

// ---------------------------------------------------------------------------------------------------------------
// the plain way: undo, redo, undo again
// ---------------------------------------------------------------------------------------------------------------

#[test]
fn a_redo_puts_the_undone_operation_back_and_the_operation_can_be_undone_again() {
    let (fx, before, after, op, u) = undone_absorb();
    let index = std::fs::read(fx.r.join(".git/index")).unwrap();
    let o = redo(&fx, &[]);
    ok(&o);
    assert!(o.out.contains(&op) && o.out.contains("redone"), "{}", o.out);
    assert!(o.out.contains("redo-"), "{}", o.out);
    assert!(o.out.contains("index and files unchanged"), "{}", o.out);
    assert_eq!(
        rev(&fx, "HEAD"),
        after,
        "the branch is where the absorb left it"
    );
    assert_eq!(std::fs::read(fx.r.join(".git/index")).unwrap(), index);
    let r = newest(&fx, "redo");
    for id in [&op, &u, &r] {
        assert_eq!(id.rsplit_once("Z-").unwrap().1.len(), 12);
    }
    let rec = record(&fx, &r);
    assert_eq!(rec["undo_of"], u.as_str());
    assert_eq!(rec["state"], "completed");
    assert_eq!(record(&fx, &u)["undone_by"], r.as_str());
    // the entry runs in the direction of the absorb: from the old value to the new one
    assert_eq!(rec["refs"][0]["before"], before.as_str());
    assert_eq!(rec["refs"][0]["after"], after.as_str());
    // both values stay held
    let held = |n: &str| fx.g(&["rev-parse", &format!("refs/stw/op/{r}/{n}")]);
    assert_eq!(held("1"), before);
    assert_eq!(held("1-after"), after);
    // nothing left to redo; the operation is a candidate for undo again
    refused(&redo(&fx, &[]), "nothing-to-redo");
    let o = undo(&fx, &[]);
    ok(&o);
    assert!(o.out.contains(&op), "{}", o.out);
    assert_eq!(rev(&fx, "HEAD"), before);
    // and redo again, the new undo
    ok(&redo(&fx, &[]));
    assert_eq!(rev(&fx, "HEAD"), after);
    assert_eq!(
        records(&fx)
            .iter()
            .filter(|r| r["command"] == "redo")
            .count(),
        2
    );
}

#[test]
fn redo_names_the_undo_and_is_refused_once_it_was_redone() {
    let (fx, _before, after, _op, u) = undone_absorb();
    ok(&redo(&fx, &[&u]));
    assert_eq!(rev(&fx, "HEAD"), after);
    let r = newest(&fx, "redo");
    let o = redo(&fx, &[&u]);
    refused(&o, "already-redone");
    assert!(o.err.contains(&r), "{}", o.err);
    assert!(o.err.contains("next:  stw oplog operations"), "{}", o.err);
    assert_eq!(rev(&fx, "HEAD"), after);
}

#[test]
fn redo_with_nothing_undone_is_refused() {
    let fx = Fx::new();
    fx.commit1("a.txt", "one\n", "feat: one");
    let o = redo(&fx, &[]);
    refused(&o, "nothing-to-redo");
    assert!(o.err.contains("next:  stw oplog operations"), "{}", o.err);
    // an operation that is not undone is nothing to redo either
    let (fx, _) = leftover();
    absorb(&fx, &fx.r);
    refused(&redo(&fx, &[]), "nothing-to-redo");
}

#[test]
fn redo_with_an_id_that_is_no_undo_names_the_right_command() {
    let (fx, _before, _after, op, u) = undone_absorb();
    // the operation itself: it is undone by `u`, so the way is `stw redo u`
    let o = redo(&fx, &[&op]);
    refused(&o, "not-an-undo");
    assert!(o.err.contains(&format!("next:  stw redo {u}")), "{}", o.err);
    let o = redo(&fx, &["nosuch"]);
    refused(&o, "not-found");
    ok(&redo(&fx, &[&u]));
    // a redo is no undo; and an operation that is not undone is taken back by undo
    let r = newest(&fx, "redo");
    refused(&redo(&fx, &[&r]), "not-an-undo");
    let o = redo(&fx, &[&op]);
    refused(&o, "not-an-undo");
    assert!(
        o.err.contains(&format!("next:  stw undo {op}")),
        "{}",
        o.err
    );
}

#[test]
fn undo_of_an_undo_points_to_redo_and_a_redo_to_its_operation() {
    let (fx, _before, _after, _op, u) = undone_absorb();
    let o = undo(&fx, &[&u]);
    refused(&o, "undo-of-undo");
    assert!(o.err.contains(&format!("stw redo {u}")), "{}", o.err);
    assert!(
        !o.err.contains("not built") && !o.err.contains("does not exist"),
        "{}",
        o.err
    );
    assert!(o.err.contains(&format!("next:  stw redo {u}")), "{}", o.err);
    ok(&redo(&fx, &[]));
    let r = newest(&fx, "redo");
    let o = undo(&fx, &[&r]);
    refused(&o, "undo-of-undo");
    assert!(!o.err.contains("not built"), "{}", o.err);
}

#[test]
fn the_redo_dry_run_shows_the_plan_and_writes_nothing() {
    let (fx, before, _after, _op, u) = undone_absorb();
    let (recs, h) = (records(&fx).len(), holds(&fx));
    let o = redo(&fx, &["--dry-run"]);
    ok(&o);
    assert!(
        o.out.contains("would redo") && o.out.contains(&u),
        "{}",
        o.out
    );
    assert!(o.out.contains(&format!("stw redo {u}")), "{}", o.out);
    let j = json(&redo(&fx, &["--dry-run", "--json"]));
    assert_eq!(j["command"], "redo");
    assert_eq!(j["schema_version"], 5);
    assert_eq!(j["outcome"], "planned");
    assert_eq!(j["data"]["items"][0]["dry_run"], true);
    assert_eq!(j["data"]["items"][0]["target"], u.as_str());
    assert_eq!(j["writes"].as_array().unwrap().len(), 0);
    assert_eq!(j["next"][0]["command"], format!("stw redo {u}"));
    assert_eq!(rev(&fx, "HEAD"), before);
    assert_eq!(records(&fx).len(), recs);
    assert_eq!(holds(&fx), h);
    // a refused dry run is refused the same way
    let j = json(&redo(&fx, &["--json", "nosuch"]));
    assert_eq!(j["command"], "redo");
    assert_eq!(j["error"]["code"], "not-found");
}

#[test]
fn a_bare_redo_goes_back_through_the_undos_newest_first() {
    let fx = restack_repo();
    let (t1, t2) = (rev(&fx, "topic"), rev(&fx, "topic2"));
    restack(&fx, "topic");
    let (n1, n2) = (rev(&fx, "topic"), {
        restack(&fx, "topic2");
        rev(&fx, "topic2")
    });
    ok(&undo(&fx, &[])); // topic2
    ok(&undo(&fx, &[])); // topic
    assert_eq!(
        (rev(&fx, "topic"), rev(&fx, "topic2")),
        (t1.clone(), t2.clone())
    );
    ok(&redo(&fx, &[])); // the newest undo: topic
    assert_eq!(
        (rev(&fx, "topic"), rev(&fx, "topic2")),
        (n1.clone(), t2.clone())
    );
    ok(&redo(&fx, &[]));
    assert_eq!((rev(&fx, "topic"), rev(&fx, "topic2")), (n1, n2));
    refused(&redo(&fx, &[]), "nothing-to-redo");
}

// ---------------------------------------------------------------------------------------------------------------
// refusals: a new operation after the undo, foreign, gone values
// ---------------------------------------------------------------------------------------------------------------

#[test]
fn a_commit_after_the_undo_makes_the_redo_refuse_and_nothing_is_overwritten() {
    let (fx, _before, _after, _op, u) = undone_absorb();
    fx.commit1("c.txt", "c\n", "feat: by git");
    let head = rev(&fx, "HEAD");
    let (recs, h) = (records(&fx).len(), holds(&fx));
    for args in [vec![], vec![u.as_str()]] {
        let o = redo(&fx, &args);
        refused(&o, "moved-since");
        assert!(o.err.contains("next:  stw oplog operations"), "{}", o.err);
        assert_eq!(rev(&fx, "HEAD"), head, "the commit is not overwritten");
        assert_eq!(records(&fx).len(), recs);
        assert_eq!(holds(&fx), h);
    }
    let j = json(&redo(&fx, &["--json"]));
    assert_eq!(j["outcome"], "refused");
    assert_eq!(j["error"]["code"], "moved-since");
    // a dry run is refused too, and the undone mark is not touched
    refused(&redo(&fx, &["--dry-run"]), "moved-since");
    assert_eq!(record(&fx, &u)["undone_by"], "");
}

#[test]
fn a_redo_of_another_worktree_is_foreign_and_only_force_overrides_that() {
    let (fx, wt, before) = with_linked_worktree();
    absorb(&fx, &wt);
    let after = rev(&fx, "other");
    ok(&undo_in(&fx, &wt, &[]));
    assert_eq!(rev(&fx, "other"), before);
    let u = newest(&fx, "undo");
    let o = redo_in(&fx, &fx.r, &[&u]);
    refused(&o, "foreign-operation");
    assert!(!o.err.contains("--force"), "{}", o.err);
    let o = redo_in(&fx, &fx.r, &[]);
    refused(&o, "nothing-to-redo");
    assert!(o.err.contains("other worktrees"), "{}", o.err);
    assert_eq!(rev(&fx, "other"), before);
    // the checked-out branch stays refused with --force
    let o = redo_in(&fx, &fx.r, &[&u, "--force"]);
    refused(&o, "checked-out-elsewhere");
    assert_eq!(rev(&fx, "other"), before);
    fx.g_in(&wt, &["checkout", "-q", "--detach"], &[]);
    ok(&redo_in(&fx, &fx.r, &[&u, "--force"]));
    assert_eq!(rev(&fx, "other"), after);
}

#[test]
fn the_worktree_that_undid_it_redoes_it() {
    let (fx, wt, before) = with_linked_worktree();
    absorb(&fx, &wt);
    let after = rev(&fx, "other");
    ok(&undo_in(&fx, &wt, &[]));
    assert_eq!(rev(&fx, "other"), before);
    let index = |fx: &Fx| fx.g_in(&wt, &["ls-files", "--stage"], &[]).out;
    let staged = index(&fx);
    ok(&redo_in(&fx, &wt, &[]));
    assert_eq!(rev(&fx, "other"), after);
    assert_eq!(
        index(&fx),
        staged,
        "index and files are not touched by the redo of an absorb"
    );
    assert_eq!(
        std::fs::read_to_string(wt.join("b.txt")).unwrap(),
        "b\nbb\n"
    );
}

#[test]
fn values_that_are_gone_stop_the_redo_before_any_change() {
    let (fx, _before, after, _op, u) = undone_absorb();
    // nothing holds the commit of the absorb any more: no hold, no reflog, collected
    for h in holds(&fx) {
        fx.g(&["update-ref", "-d", &h]);
    }
    fx.g(&[
        "reflog",
        "expire",
        "--expire=now",
        "--expire-unreachable=now",
        "--all",
    ]);
    let g = fx.g_ok(&["gc", "-q", "--prune=now"]);
    assert_eq!(g.rc, 0, "{}", g.err);
    assert!(
        fx.g_ok(&["cat-file", "-e", &after]).rc != 0,
        "the commit is gone from the throwaway repository"
    );
    let head = rev(&fx, "HEAD");
    let o = redo(&fx, &[]);
    refused(&o, "values-gone");
    assert!(o.err.contains("next:  stw oplog operations"), "{}", o.err);
    assert_eq!(rev(&fx, "HEAD"), head);
    assert_eq!(record(&fx, &u)["undone_by"], "");
    assert_eq!(
        records(&fx)
            .iter()
            .filter(|r| r["command"] == "redo")
            .count(),
        0
    );
}

// ---------------------------------------------------------------------------------------------------------------
// the covered operations: tidy, sync, restack
// ---------------------------------------------------------------------------------------------------------------

#[test]
fn tidy_is_redone_the_branches_go_again_and_a_changed_branch_stops_it() {
    let (fx, _tidy, c0) = tidy_two();
    ok(&undo(&fx, &[]));
    assert_eq!(rev(&fx, "merged-a"), c0);
    assert_eq!(rev(&fx, "merged-b"), c0);
    // one recreated branch moved: the whole redo is refused, the other branch stays
    fx.g(&["checkout", "-q", "merged-a"]);
    fx.commit1("x.txt", "x\n", "feat: on a");
    fx.g(&["checkout", "-q", "main"]);
    let o = redo(&fx, &[]);
    refused(&o, "moved-since");
    assert!(o.err.contains("merged-a"), "{}", o.err);
    assert_eq!(rev(&fx, "merged-b"), c0);
    // back to the recreated value: the redo deletes both again
    fx.g(&["branch", "-q", "-f", "merged-a", &c0]);
    ok(&redo(&fx, &[]));
    for b in ["merged-a", "merged-b"] {
        assert!(
            fx.g_ok(&["rev-parse", "--verify", "-q", &format!("refs/heads/{b}")])
                .rc
                != 0,
            "{b} is deleted again"
        );
    }
    // and the deletion can be undone again
    ok(&undo(&fx, &[]));
    assert_eq!(rev(&fx, "merged-a"), c0);
}

#[test]
fn a_recreated_branch_that_is_checked_out_cannot_be_deleted_by_the_redo() {
    let (fx, _tidy, c0) = tidy_two();
    ok(&undo(&fx, &[]));
    fx.g(&["checkout", "-q", "merged-a"]);
    let o = redo(&fx, &[]);
    refused(&o, "checked-out-elsewhere");
    assert_eq!(rev(&fx, "merged-a"), c0);
    assert_eq!(rev(&fx, "merged-b"), c0);
}

#[test]
fn a_sync_is_redone_with_its_files_and_a_changed_file_stops_it() {
    let (fx, old, new) = behind();
    sync(&fx);
    ok(&undo(&fx, &[]));
    assert_eq!(rev(&fx, "HEAD"), old);
    assert!(!fx.r.join("b.txt").exists());
    std::fs::write(fx.r.join("a.txt"), "edited\n").unwrap();
    let o = redo(&fx, &[]);
    refused(&o, "dirty-worktree");
    assert_eq!(rev(&fx, "HEAD"), old);
    fx.g(&["checkout", "--", "a.txt"]);
    let o = redo(&fx, &["--dry-run"]);
    ok(&o);
    assert!(o.out.contains("index and files of"), "{}", o.out);
    assert_eq!(rev(&fx, "HEAD"), old, "a dry run moves nothing");
    ok(&redo(&fx, &[]));
    assert_eq!(rev(&fx, "HEAD"), new);
    assert!(fx.r.join("b.txt").exists(), "the file came with the branch");
    assert_eq!(fx.g(&["status", "--porcelain"]), "");
    ok(&undo(&fx, &[]));
    assert_eq!(rev(&fx, "HEAD"), old);
}

#[test]
fn a_restack_is_redone_and_a_branch_checked_out_here_follows_with_its_files() {
    let fx = restack_repo();
    let t1 = rev(&fx, "topic");
    restack(&fx, "topic");
    let n1 = rev(&fx, "topic");
    ok(&undo(&fx, &[]));
    assert_eq!(rev(&fx, "topic"), t1);
    fx.g(&["checkout", "-q", "topic"]);
    ok(&redo(&fx, &[]));
    assert_eq!(rev(&fx, "HEAD"), n1);
    assert_eq!(fx.g(&["status", "--porcelain"]), "", "no staged leftover");
    assert!(fx.r.join("upstream").exists());
    // a changed file stops the next round
    ok(&undo(&fx, &[]));
    std::fs::write(fx.r.join("upstream"), "edited\n").ok();
    std::fs::write(fx.r.join("topic.txt"), "edited\n").unwrap();
    refused(&redo(&fx, &[]), "dirty-worktree");
}

// ---------------------------------------------------------------------------------------------------------------
// interruption: SIGKILL at every step of the redo itself
// ---------------------------------------------------------------------------------------------------------------

const STEPS: [&str; 6] = [
    "after-prepare",
    "before-refs",
    "after-refs",
    "before-finish",
    "after-finish",
    "after-undone-by",
];

fn killed_redo(fx: &Fx, step: &str, args: &[&str]) {
    let mut a = vec!["redo"];
    a.extend_from_slice(args);
    let o = fx.stw_at(&fx.r, &a, &[("STW_UNDO_KILL_AT", step)]);
    assert_eq!(
        o.rc, -1,
        "killed at {step}: the process ended with a status: {}\n{}",
        o.out, o.err
    );
}

#[test]
fn a_kill_at_any_step_of_a_redo_leaves_a_state_that_the_next_redo_finishes() {
    for step in STEPS {
        let (fx, before, after, _op, u) = undone_absorb();
        killed_redo(&fx, step, &[]);
        // the record of the redo exists, both values are held
        let r = newest(&fx, "redo");
        let held = |n: &str| fx.g(&["rev-parse", &format!("refs/stw/op/{r}/{n}")]);
        assert_eq!(held("1"), before, "{step}");
        assert_eq!(
            fx.g(&["rev-parse", &format!("refs/stw/op/{u}/1-after")]),
            before,
            "{step}"
        );
        let o = redo(&fx, &[]);
        if step == "after-undone-by" {
            refused(&o, "nothing-to-redo");
        } else {
            ok(&o);
        }
        assert_eq!(
            rev(&fx, "HEAD"),
            after,
            "{step}: the branch is back at the absorb"
        );
        assert_eq!(record(&fx, &u)["undone_by"], r.as_str(), "{step}");
        let redos: Vec<Value> = records(&fx)
            .into_iter()
            .filter(|x| x["command"] == "redo")
            .collect();
        assert_eq!(redos.len(), 1, "{step}: one redo record, not a second one");
        assert_eq!(redos[0]["state"], "completed", "{step}");
        assert_eq!(redo(&fx, &[]).rc, 2, "{step}");
        // the operation is undoable again after a finished redo
        ok(&undo(&fx, &[]));
        assert_eq!(rev(&fx, "HEAD"), before, "{step}");
    }
}

#[test]
fn a_kill_before_the_redo_wrote_anything_changes_nothing() {
    let (fx, before, after, _op, _u) = undone_absorb();
    let (recs, h) = (records(&fx).len(), holds(&fx));
    killed_redo(&fx, "start", &[]);
    assert_eq!(rev(&fx, "HEAD"), before);
    assert_eq!(records(&fx).len(), recs);
    assert_eq!(holds(&fx), h);
    ok(&redo(&fx, &[]));
    assert_eq!(rev(&fx, "HEAD"), after);
}

#[test]
fn a_redo_killed_at_any_step_can_be_aborted_and_planned_again() {
    for step in ["after-prepare", "before-refs", "after-refs"] {
        let (fx, before, after, _op, u) = undone_absorb();
        killed_redo(&fx, step, &[]);
        let r = newest(&fx, "redo");
        // the other command waits for the interrupted redo
        let o = undo(&fx, &[]);
        refused(&o, "unfinished-redo");
        assert!(o.err.contains("next:  stw redo"), "{step}: {}", o.err);
        let at_kill = rev(&fx, "HEAD");
        let o = redo(&fx, &["--abort"]);
        ok(&o);
        assert!(o.out.contains(&r), "{step}: {}", o.out);
        assert_eq!(rev(&fx, "HEAD"), at_kill, "{step}: abort changes no ref");
        // the ref stands at its value already: the redo is completed, else closed as failed
        let done = at_kill == after;
        assert_eq!(
            record(&fx, &r)["state"],
            if done { "completed" } else { "failed" },
            "{step}"
        );
        assert_eq!(
            record(&fx, &u)["undone_by"],
            if done { r.as_str() } else { "" },
            "{step}"
        );
        refused(&redo(&fx, &["--abort"]), "nothing-to-abort");
        // both values stay held
        assert_eq!(
            fx.g(&["rev-parse", &format!("refs/stw/op/{r}/1")]),
            before,
            "{step}"
        );
        // planned again: it finishes when the branch is where the abort left it, else it is refused whole
        if at_kill == after {
            // the kill came after the ref moved: the redo was completed by the abort, nothing is left
            refused(&redo(&fx, &[]), "nothing-to-redo");
            ok(&undo(&fx, &[]));
            assert_eq!(rev(&fx, "HEAD"), before, "{step}");
        } else {
            ok(&redo(&fx, &[]));
            assert_eq!(rev(&fx, "HEAD"), after, "{step}");
        }
    }
}

#[test]
fn a_ref_that_moved_after_an_interrupted_redo_is_refused_and_nothing_is_lost() {
    let (fx, before, _after, _op, u) = undone_absorb();
    killed_redo(&fx, "after-prepare", &[]);
    fx.commit1("c.txt", "c\n", "feat: by git");
    let head = rev(&fx, "HEAD");
    // nothing of the redo was done and the ref moved: the redo is closed, the journal is free again
    let o = redo(&fx, &[]);
    assert_eq!(o.rc, 1, "{}\n{}", o.out, o.err);
    assert!(o.err.contains("error: moved-since:"), "{}", o.err);
    assert!(o.err.contains("closed as failed"), "{}", o.err);
    assert_eq!(rev(&fx, "HEAD"), head);
    assert_eq!(record(&fx, &u)["undone_by"], "");
    let r = newest(&fx, "redo");
    assert_eq!(record(&fx, &r)["state"], "failed");
    assert_eq!(fx.g(&["rev-parse", &format!("refs/stw/op/{r}/1")]), before);
}

#[test]
fn the_kill_of_a_sync_redo_between_the_reset_and_the_ref_is_finished_too() {
    for step in [
        "before-reset",
        "after-reset",
        "before-finish",
        "after-finish",
    ] {
        let (fx, old, new) = behind();
        sync(&fx);
        ok(&undo(&fx, &[]));
        assert_eq!(rev(&fx, "HEAD"), old);
        killed_redo(&fx, step, &[]);
        let o = redo(&fx, &[]);
        assert!(
            o.rc == 0 || o.err.contains("nothing-to-redo"),
            "{step}: {}\n{}",
            o.out,
            o.err
        );
        assert_eq!(rev(&fx, "HEAD"), new, "{step}: {}\n{}", o.out, o.err);
        assert!(fx.r.join("b.txt").exists(), "{step}");
        assert_eq!(fx.g(&["status", "--porcelain"]), "", "{step}");
    }
}

#[test]
fn a_tidy_redo_killed_between_its_steps_is_finished() {
    for step in [
        "after-prepare",
        "before-refs",
        "after-refs",
        "before-finish",
    ] {
        let (fx, _tidy, c0) = tidy_two();
        ok(&undo(&fx, &[]));
        killed_redo(&fx, step, &[]);
        let o = redo(&fx, &[]);
        assert!(
            o.rc == 0 || o.err.contains("nothing-to-redo"),
            "{step}: {}",
            o.err
        );
        for b in ["merged-a", "merged-b"] {
            assert!(
                fx.g_ok(&["rev-parse", "--verify", "-q", &format!("refs/heads/{b}")])
                    .rc
                    != 0,
                "{step}: {b} is deleted again"
            );
        }
        // the way back stays open
        ok(&undo(&fx, &[]));
        assert_eq!(rev(&fx, "merged-a"), c0, "{step}");
    }
}

#[test]
fn an_interrupted_undo_is_finished_by_undo_and_redo_waits_for_it() {
    let (fx, before) = leftover();
    absorb(&fx, &fx.r);
    let o = fx.stw_at(&fx.r, &["undo"], &[("STW_UNDO_KILL_AT", "after-prepare")]);
    assert_eq!(o.rc, -1);
    let o = redo(&fx, &[]);
    refused(&o, "unfinished-undo");
    assert!(o.err.contains("next:  stw undo"), "{}", o.err);
    ok(&undo(&fx, &[]));
    assert_eq!(rev(&fx, "HEAD"), before);
    ok(&redo(&fx, &[]));
}

// ---------------------------------------------------------------------------------------------------------------
// parallel processes
// ---------------------------------------------------------------------------------------------------------------

#[test]
fn parallel_redos_of_one_undo_apply_it_once() {
    for _ in 0..4 {
        let (fx, _before, after, _op, u) = undone_absorb();
        let children = (0..4).map(|_| fx.stw_spawn(&fx.r, &["redo", &u])).collect();
        let outs = wait_all(children);
        let done = outs.iter().filter(|o| o.rc == 0).count();
        assert_eq!(
            done,
            1,
            "exactly one redo goes through: {:?}",
            outs.iter()
                .map(|o| (o.rc, o.err.clone()))
                .collect::<Vec<_>>()
        );
        for o in outs.iter().filter(|o| o.rc != 0) {
            assert!(
                o.err.contains("busy") || o.err.contains("already-redone"),
                "{}",
                o.err
            );
        }
        assert_eq!(rev(&fx, "HEAD"), after);
        assert_eq!(
            records(&fx)
                .iter()
                .filter(|r| r["command"] == "redo")
                .count(),
            1
        );
    }
}

#[test]
fn a_parallel_undo_and_redo_never_run_at_the_same_time() {
    for _ in 0..4 {
        let (fx, before, after, _op, u) = undone_absorb();
        let outs = wait_all(vec![
            fx.stw_spawn(&fx.r, &["redo", &u]),
            fx.stw_spawn(&fx.r, &["undo"]),
            fx.stw_spawn(&fx.r, &["redo"]),
        ]);
        for o in &outs {
            assert!(o.rc == 0 || o.rc == 2, "{}\n{}", o.out, o.err);
        }
        let head = rev(&fx, "HEAD");
        assert!(head == before || head == after, "{head}");
        // whatever the order was, the journal is consistent: no interrupted record is left
        assert!(
            records(&fx).iter().all(|r| r["state"] != "prepared"),
            "{:?}",
            records(&fx)
        );
    }
}

#[test]
fn the_ref_transaction_of_a_redo_checks_the_expected_value_when_a_ref_moves_during_it() {
    let (fx, before, _after, _op, u) = undone_absorb();
    let mark = fx.s.join("go");
    let mut child = fx.stw_spawn_env(
        &fx.r,
        &["redo"],
        &[
            ("STW_UNDO_PAUSE_AT", "before-refs"),
            ("STW_UNDO_PAUSE_FILE", mark.to_str().unwrap()),
        ],
    );
    crate::absorption::absorb_fx::wait_for_file(&fx.s.join("go.reached"), &mut child, "the pause");
    fx.commit1("c.txt", "c\n", "feat: by git");
    let head = rev(&fx, "HEAD");
    std::fs::write(&mark, "").unwrap();
    let o = crate::absorption::absorb_fx::wait_bounded(child, "redo after the pause");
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
    let _ = (before, u);
}

// ---------------------------------------------------------------------------------------------------------------
// retention: what a redo needs stays
// ---------------------------------------------------------------------------------------------------------------

/// `n` records of the command `fill` between the given times (microseconds), copied from `template`.
fn fill_journal(fx: &Fx, template: &str, n: usize, from_us: u64) {
    let src: Value = serde_json::from_slice(
        &std::fs::read(journal_dir(fx).join(format!("{template}.json"))).unwrap(),
    )
    .unwrap();
    for i in 0..n {
        let id = format!("sync-20260101T0000{:02}Z-{:04x}", i % 60, i);
        let mut v = src.clone();
        v["id"] = id.clone().into();
        v["command"] = "sync".into();
        v["refs"] = Value::Array(Vec::new());
        v["undone_by"] = "".into();
        v["undo_of"] = "".into();
        v["started_us"] = (from_us + i as u64).into();
        std::fs::write(
            journal_dir(fx).join(format!("{id}.json")),
            serde_json::to_vec(&v).unwrap(),
        )
        .unwrap();
    }
}

fn now_us() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_micros() as u64
}

#[test]
fn retention_keeps_what_a_pending_redo_needs_and_the_redo_still_works() {
    let (fx, _before, after, op, u) = undone_absorb();
    let day = 86_400u64 * 1_000_000;
    // the operation is 40 days old; 60 newer records sit between it and the undo, the undo is the newest
    edit_record(&fx, &op, |v| v["started_us"] = (now_us() - 40 * day).into());
    fill_journal(&fx, &op, 60, now_us() - 35 * day);
    edit_record(&fx, &u, |v| v["started_us"] = (now_us() - day / 2).into());
    ok(&redo(&fx, &[]));
    assert_eq!(rev(&fx, "HEAD"), after);
    let ids: Vec<String> = records(&fx)
        .iter()
        .map(|r| r["id"].as_str().unwrap().to_string())
        .collect();
    assert!(
        ids.contains(&op),
        "the operation of a kept undo stays: {ids:?}"
    );
    assert!(ids.contains(&u));
    // the holds of the kept undo stay
    let h = holds(&fx);
    assert!(
        h.iter()
            .any(|x| x.starts_with(&format!("refs/stw/op/{u}/"))),
        "{h:?}"
    );
    // the oldest filler records are gone: the rule still applies to everything else
    assert!(
        records(&fx).len() < 60 + 4,
        "old records beyond the newest 50 were dropped: {}",
        records(&fx).len()
    );
}

#[test]
fn an_undo_that_retention_removed_leaves_nothing_to_redo_and_no_hold_behind() {
    let (fx, _before, _after, op, u) = undone_absorb();
    let day = 86_400u64 * 1_000_000;
    edit_record(&fx, &op, |v| v["started_us"] = (now_us() - 60 * day).into());
    edit_record(&fx, &u, |v| v["started_us"] = (now_us() - 59 * day).into());
    fill_journal(&fx, &op, 55, now_us() - 10 * day);
    // any operation that finishes runs the retention
    absorb(&fx, &fx.r);
    let ids: Vec<String> = records(&fx)
        .iter()
        .map(|r| r["id"].as_str().unwrap().to_string())
        .collect();
    assert!(!ids.contains(&u), "{ids:?}");
    assert!(
        !holds(&fx).iter().any(|x| x.contains(&u)),
        "the holds of the removed undo went with it"
    );
    refused(&redo(&fx, &[&u]), "not-found");
}

// ---------------------------------------------------------------------------------------------------------------
// follow-up of #74: a redo refuses after a later operation; the nits of the review
// ---------------------------------------------------------------------------------------------------------------

/// A copy of the record `template` as a later operation: `id`, start time, state of the record and its entries.
fn fabricate(fx: &Fx, template: &str, id: &str, started_us: u64, state: &str, entries: &str) {
    let src: Value = serde_json::from_slice(
        &std::fs::read(journal_dir(fx).join(format!("{template}.json"))).unwrap(),
    )
    .unwrap();
    let mut v = src;
    v["id"] = id.into();
    v["started_us"] = started_us.into();
    v["state"] = state.into();
    v["undone_by"] = "".into();
    v["undo_of"] = "".into();
    if entries == "none" {
        v["refs"] = Value::Array(Vec::new());
    } else {
        for e in v["refs"].as_array_mut().unwrap() {
            e["state"] = entries.into();
        }
    }
    std::fs::write(
        journal_dir(fx).join(format!("{id}.json")),
        serde_json::to_vec(&v).unwrap(),
    )
    .unwrap();
}

#[test]
fn a_later_operation_makes_a_bare_redo_and_a_named_redo_refuse_before_any_write() {
    let fx = restack_repo();
    let t1 = rev(&fx, "topic");
    let first = restack(&fx, "topic")["operation"]
        .as_str()
        .unwrap()
        .to_string();
    ok(&undo(&fx, &[]));
    assert_eq!(rev(&fx, "topic"), t1);
    let u = newest(&fx, "undo");
    // a new operation of another branch after the undo
    let second = restack(&fx, "topic2")["operation"]
        .as_str()
        .unwrap()
        .to_string();
    let (head, recs, h) = (rev(&fx, "topic2"), records(&fx).len(), holds(&fx));
    for args in [vec![], vec![u.as_str()]] {
        let o = redo(&fx, &args);
        refused(&o, "moved-since");
        assert!(o.err.contains(&second), "{}", o.err);
        assert!(o.err.contains("next:  stw oplog operations"), "{}", o.err);
        assert_eq!(rev(&fx, "topic"), t1);
        assert_eq!(rev(&fx, "topic2"), head);
        assert_eq!(records(&fx).len(), recs);
        assert_eq!(holds(&fx), h);
    }
    refused(&redo(&fx, &["--dry-run"]), "moved-since");
    let j = json(&redo(&fx, &["--json"]));
    assert_eq!(j["error"]["code"], "moved-since");
    assert_eq!(record(&fx, &u)["undone_by"], "");
    let _ = first;
}

#[test]
fn a_second_tidy_after_the_undo_makes_the_redo_refuse_although_the_refs_would_fit() {
    // the review repro in short: the refs stand where the redo wants them, but a later operation exists
    let (fx, _tidy, c0) = tidy_two();
    ok(&undo(&fx, &[]));
    assert_eq!(rev(&fx, "merged-a"), c0);
    let md = fx.s.join("manifests2");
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
    let recs = records(&fx).len();
    for args in [vec![], vec![newest(&fx, "undo")]] {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let o = redo(&fx, &args);
        refused(&o, "moved-since");
        assert!(o.err.contains("tidy-"), "{}", o.err);
    }
    assert_eq!(records(&fx).len(), recs);
}

#[test]
fn only_an_operation_that_changed_a_ref_counts_as_a_later_operation() {
    let (fx, _before, after, op, _u) = undone_absorb();
    let later = now_us_plus();
    // an operation without entries, and one whose entries failed: nothing moved, the redo stays possible
    fabricate(
        &fx,
        &op,
        "absorb-20300101T000000Z-aaaa",
        later,
        "completed",
        "none",
    );
    fabricate(
        &fx,
        &op,
        "absorb-20300101T000001Z-aaab",
        later + 1,
        "failed",
        "failed",
    );
    // read-only commands are no operations
    let root = fx.r.to_str().unwrap().to_string();
    ok(&fx.stw_at(&fx.r, &["status", "--offline", "--root", &root], &[]));
    ok(&fx.stw_at(&fx.r, &["oplog", "operations"], &[]));
    ok(&redo(&fx, &["--dry-run"]));
    ok(&redo(&fx, &[]));
    assert_eq!(rev(&fx, "HEAD"), after);
}

fn now_us_plus() -> u64 {
    now_us() + 60_000_000
}

#[test]
fn a_later_undo_of_another_operation_does_not_block_the_redo_of_an_older_undo() {
    let fx = restack_repo();
    let (t1, t2) = (rev(&fx, "topic"), rev(&fx, "topic2"));
    restack(&fx, "topic");
    restack(&fx, "topic2");
    ok(&undo(&fx, &[]));
    ok(&undo(&fx, &[]));
    assert_eq!((rev(&fx, "topic"), rev(&fx, "topic2")), (t1, t2));
    ok(&redo(&fx, &[]));
    ok(&redo(&fx, &[]));
}

#[test]
fn abort_completes_an_undo_whose_refs_stand_at_their_values_and_the_redo_works() {
    for step in ["after-refs", "before-finish"] {
        let (fx, before) = leftover();
        let op = absorb(&fx, &fx.r)["operation"]
            .as_str()
            .unwrap()
            .to_string();
        let after = rev(&fx, "HEAD");
        super::undo::killed(&fx, step, &[]);
        assert_eq!(rev(&fx, "HEAD"), before, "{step}");
        let o = undo(&fx, &["--abort"]);
        ok(&o);
        let u = newest(&fx, "undo");
        assert_eq!(record(&fx, &u)["state"], "completed", "{step}");
        assert_eq!(record(&fx, &op)["undone_by"], u.as_str(), "{step}");
        assert!(
            record(&fx, &u)["refs"][0]["state"] == "completed",
            "{step}: {}",
            record(&fx, &u)
        );
        // the redo sees the undo
        ok(&redo(&fx, &["--dry-run"]));
        ok(&redo(&fx, &[&u]));
        assert_eq!(rev(&fx, "HEAD"), after, "{step}");
    }
}

#[test]
fn after_a_redo_that_was_aborted_the_undo_of_its_operation_names_the_redo() {
    let (fx, _before, _after, op, u) = undone_absorb();
    killed_redo(&fx, "before-refs", &[]);
    ok(&redo(&fx, &["--abort"]));
    let o = undo(&fx, &[&op]);
    refused(&o, "already-undone");
    assert!(o.err.contains(&format!("next:  stw redo {u}")), "{}", o.err);
}

#[test]
fn a_damaged_record_of_the_operation_of_the_newest_undo_stops_a_bare_redo() {
    let fx = restack_repo();
    let (t1, t2) = (rev(&fx, "topic"), rev(&fx, "topic2"));
    let a = restack(&fx, "topic")["operation"]
        .as_str()
        .unwrap()
        .to_string();
    // the damaged record is older (by its time stamp) than the undo that is offered instead
    std::thread::sleep(std::time::Duration::from_millis(1100));
    restack(&fx, "topic2");
    ok(&undo(&fx, &[])); // topic2 (U_B)
    let n1 = rev(&fx, "topic");
    ok(&undo(&fx, &[])); // topic (U_A, the newest undo)
    assert_eq!(
        (rev(&fx, "topic"), rev(&fx, "topic2")),
        (t1.clone(), t2.clone())
    );
    std::fs::write(journal_dir(&fx).join(format!("{a}.json")), "not json").unwrap();
    let o = redo(&fx, &[]);
    assert_eq!(o.rc, 1, "{}\n{}", o.out, o.err);
    assert!(
        o.err.contains(&a),
        "the missing operation is named: {}",
        o.err
    );
    assert_eq!(
        (rev(&fx, "topic"), rev(&fx, "topic2")),
        (t1, t2),
        "no older undo is offered instead"
    );
    let _ = n1;
}

#[test]
fn an_untracked_or_ignored_file_in_the_way_stops_the_redo_of_a_sync_before_it_is_recorded() {
    for ignored in [false, true] {
        let (fx, old, new) = behind();
        sync(&fx);
        ok(&undo(&fx, &[]));
        assert_eq!(rev(&fx, "HEAD"), old);
        if ignored {
            std::fs::write(fx.r.join(".git/info/exclude"), "b.txt\n").unwrap();
        }
        std::fs::write(fx.r.join("b.txt"), "mine\n").unwrap();
        let recs = records(&fx).len();
        let h = holds(&fx);
        let o = redo(&fx, &[]);
        refused(&o, "file-in-the-way");
        assert!(o.err.contains("b.txt"), "{}", o.err);
        assert!(o.err.contains("next:  stw status"), "{}", o.err);
        assert_eq!(rev(&fx, "HEAD"), old, "ignored={ignored}");
        assert_eq!(
            fs_read(&fx, "b.txt"),
            "mine\n",
            "ignored={ignored}: the file is kept"
        );
        assert_eq!(records(&fx).len(), recs, "no record, nothing is blocked");
        assert_eq!(holds(&fx), h);
        // the file moved away: the redo goes through
        std::fs::remove_file(fx.r.join("b.txt")).unwrap();
        ok(&redo(&fx, &[]));
        assert_eq!(rev(&fx, "HEAD"), new);
    }
}

#[test]
fn a_continued_undo_or_redo_of_a_sync_overwrites_no_ignored_file() {
    for (cmd, file) in [("undo", "a.txt"), ("redo", "b.txt")] {
        let (fx, old, _) = behind();
        // upstream also removes `a.txt`: the undo writes it again, the redo writes `b.txt`
        let other = fx.s.join("work/other");
        fx.g_in(&other, &["rm", "-q", "a.txt"], &[]);
        let c = fx.g_in(&other, &["commit", "-q", "-m", "feat: drop a"], &[]);
        assert_eq!(c.rc, 0, "{}", c.err);
        fx.g_in(&other, &["push", "-q", "origin", "main"], &[]);
        fx.g(&["fetch", "-q", "origin"]);
        let new = rev(&fx, "origin/main");
        sync(&fx);
        let (from, to) = if cmd == "redo" {
            ok(&undo(&fx, &[]));
            (old, new)
        } else {
            (new, old)
        };
        let o = fx.stw_at(&fx.r, &[cmd], &[("STW_UNDO_KILL_AT", "before-reset")]);
        assert_eq!(o.rc, -1, "{}\n{}", o.out, o.err);
        std::fs::write(fx.r.join(".git/info/exclude"), format!("{file}\n")).unwrap();
        std::fs::write(fx.r.join(file), "mine\n").unwrap();
        let o = fx.stw_at(&fx.r, &[cmd], &[]);
        refused(&o, "file-in-the-way");
        assert!(o.err.contains(file), "{}", o.err);
        assert_eq!(rev(&fx, "HEAD"), from, "{cmd}");
        assert_eq!(fs_read(&fx, file), "mine\n", "{cmd}: the file is kept");
        std::fs::remove_file(fx.r.join(file)).unwrap();
        ok(&fx.stw_at(&fx.r, &[cmd], &[]));
        assert_eq!(rev(&fx, "HEAD"), to, "{cmd}");
    }
}

#[test]
fn a_continued_undo_or_redo_of_a_sync_refuses_a_changed_tracked_file() {
    for cmd in ["undo", "redo"] {
        let (fx, old, new) = behind();
        sync(&fx);
        let from = if cmd == "redo" {
            ok(&undo(&fx, &[]));
            old
        } else {
            new
        };
        let o = fx.stw_at(&fx.r, &[cmd], &[("STW_UNDO_KILL_AT", "before-reset")]);
        assert_eq!(o.rc, -1, "{}\n{}", o.out, o.err);
        // `reset --keep` alone would carry this change over
        std::fs::write(fx.r.join("a.txt"), "changed\n").unwrap();
        refused(&fx.stw_at(&fx.r, &[cmd], &[]), "dirty-worktree");
        assert_eq!(rev(&fx, "HEAD"), from, "{cmd}");
        assert_eq!(fs_read(&fx, "a.txt"), "changed\n", "{cmd}");
    }
}

fn fs_read(fx: &Fx, p: &str) -> String {
    std::fs::read_to_string(fx.r.join(p)).unwrap()
}

#[test]
fn a_named_undo_that_did_not_complete_is_not_redone() {
    let (fx, _before, _after, _op, u) = undone_absorb();
    edit_record(&fx, &u, |v| v["state"] = "failed".into());
    let o = redo(&fx, &[&u]);
    refused(&o, "nothing-to-redo");
    assert!(o.err.contains("did not complete"), "{}", o.err);
}

#[test]
fn messages_name_the_operation_not_the_undo() {
    let (fx, _before, _after, op, _u) = undone_absorb();
    let o = redo(&fx, &["--dry-run"]);
    ok(&o);
    assert!(
        o.out.starts_with(&format!("would redo {op} (absorb")),
        "{}",
        o.out
    );
    fx.commit1("c.txt", "c\n", "feat: by git");
    let o = redo(&fx, &[]);
    refused(&o, "moved-since");
    assert!(o.err.contains(&op) && o.err.contains("absorb"), "{}", o.err);
}

#[test]
fn the_redo_help_names_both_unfinished_codes_and_the_later_operation() {
    let fx = Fx::new();
    let h = fx.stw_at(&fx.r, &["redo", "--help"], &[]);
    for word in ["unfinished-redo", "unfinished-undo", "file-in-the-way"] {
        assert!(h.out.contains(word), "{word}: {}", h.out);
    }
}

// ---------------------------------------------------------------------------------------------------------------
// review of #75: gaps the mutations of the review found
// ---------------------------------------------------------------------------------------------------------------

#[test]
fn a_later_operation_that_is_still_prepared_blocks_the_redo() {
    let (fx, _before, _after, op, _u) = undone_absorb();
    // the record of a run that was killed: the outcome is unknown, so it counts
    fabricate(
        &fx,
        &op,
        "absorb-20300101T000000Z-cccc",
        now_us_plus(),
        "prepared",
        "prepared",
    );
    let o = redo(&fx, &[]);
    refused(&o, "moved-since");
    assert!(o.err.contains("absorb-20300101T000000Z-cccc"), "{}", o.err);
}

#[test]
fn abort_closes_an_interrupted_undo_without_live_entries_as_failed() {
    let (fx, _before) = leftover();
    let op = absorb(&fx, &fx.r)["operation"]
        .as_str()
        .unwrap()
        .to_string();
    super::undo::killed(&fx, "after-prepare", &[]);
    let u = newest(&fx, "undo");
    // every entry failed: nothing of it stands at a value, nothing is completed
    edit_record(&fx, &u, |v| {
        for e in v["refs"].as_array_mut().unwrap() {
            e["state"] = "failed".into();
        }
    });
    ok(&undo(&fx, &["--abort"]));
    assert_eq!(record(&fx, &u)["state"], "failed");
    assert_eq!(
        record(&fx, &op)["undone_by"],
        "",
        "the operation is not marked"
    );
    ok(&undo(&fx, &[]));
}

#[test]
fn abort_closes_an_interrupted_undo_as_failed_when_only_some_refs_stand_at_their_values() {
    let (fx, _tidy, c0) = tidy_two();
    let op = newest(&fx, "tidy");
    super::undo::killed(&fx, "after-prepare", &[]);
    let u = newest(&fx, "undo");
    // one of the two branches is back (by hand), the other is not
    fx.g(&["branch", "merged-a", &c0]);
    assert!(
        fx.g_ok(&["rev-parse", "--verify", "-q", "refs/heads/merged-b"])
            .rc
            != 0
    );
    ok(&undo(&fx, &["--abort"]));
    assert_eq!(record(&fx, &u)["state"], "failed");
    assert_eq!(
        record(&fx, &op)["undone_by"],
        "",
        "the operation is not marked"
    );
}

#[test]
fn a_tracked_file_that_a_restack_replaces_by_a_directory_is_not_in_the_way_either_way() {
    // main turned the file `d` into a directory; the topic branch (checked out here) follows the restack and the undo
    let fx = Fx::new();
    fx.commit1("d", "file\n", "base");
    fx.g(&["branch", "topic"]);
    fx.g(&["rm", "-q", "d"]);
    fx.commit1("d/x", "x\n", "up: d is a directory");
    fx.g(&["checkout", "-q", "topic"]);
    fx.commit1("topic.txt", "t\n", "feat: topic");
    fx.g(&["checkout", "-q", "main"]);
    let old = rev(&fx, "topic");
    restack(&fx, "topic");
    let new = rev(&fx, "topic");
    assert_ne!(old, new);
    fx.g(&["checkout", "-q", "topic"]);
    assert_eq!(fs_read(&fx, "d/x"), "x\n");
    // the undo puts the file `d` where the directory `d` is: its tracked entries go with the reset
    ok(&undo(&fx, &[]));
    assert_eq!(rev(&fx, "HEAD"), old);
    assert_eq!(fs_read(&fx, "d"), "file\n");
    // the redo puts `d/x` where the tracked file `d` is: the file goes with the reset
    ok(&redo(&fx, &[]));
    assert_eq!(rev(&fx, "HEAD"), new);
    assert_eq!(fs_read(&fx, "d/x"), "x\n");
    assert_eq!(fx.g(&["status", "--porcelain"]), "");
}

#[test]
fn an_undo_that_is_not_complete_is_no_way_back_to_name_as_next() {
    let (fx, _before, _after, op, u) = undone_absorb();
    edit_record(&fx, &u, |v| v["state"] = "failed".into());
    let o = undo(&fx, &[&op]);
    refused(&o, "already-undone");
    assert!(o.err.contains("next:  stw oplog operations"), "{}", o.err);
}

#[test]
fn a_redo_names_what_is_not_redone_and_the_undo_help_names_file_in_the_way() {
    let (fx, _tidy, _c0) = tidy_two();
    edit_record(&fx, &newest(&fx, "tidy"), |v| {
        v["notes"] = serde_json::json!(["worktree wt and its ignored files are gone"]);
    });
    let o = undo(&fx, &[]);
    ok(&o);
    assert!(o.out.contains("not undone: worktree wt"), "{}", o.out);
    let o = redo(&fx, &[]);
    ok(&o);
    assert!(o.out.contains("not redone: worktree wt"), "{}", o.out);
    assert!(!o.out.contains("not undone"), "{}", o.out);
    let h = fx.stw_at(&fx.r, &["undo", "--help"], &[]);
    assert!(h.out.contains("file-in-the-way"), "{}", h.out);
}

// ---------------------------------------------------------------------------------------------------------------
// a directory is in the way unless every entry in it is a tracked one that the target deletes
// ---------------------------------------------------------------------------------------------------------------

/// A restack with `topic` checked out where main turned the directory `d` into a file (`dir_to_file`) or the file `d`
/// into a directory; `nested` adds `d/sub/y`. Returns (fx, old tip, new tip).
fn restack_dir_fx(dir_to_file: bool, nested: bool) -> (Fx, String, String) {
    let fx = Fx::new();
    if dir_to_file {
        fx.commit1("d/x", "x\n", "base");
        if nested {
            fx.commit1("d/sub/y", "y\n", "base nested");
        }
    } else {
        fx.commit1("d", "file\n", "base");
    }
    fx.g(&["branch", "topic"]);
    if dir_to_file {
        fx.g(&["rm", "-q", "-r", "d"]);
        fx.commit1("d", "file\n", "up: d is a file");
    } else {
        fx.g(&["rm", "-q", "d"]);
        fx.commit1("d/x", "x\n", "up: d is a directory");
        if nested {
            fx.commit1("d/sub/y", "y\n", "up: nested");
        }
    }
    fx.g(&["checkout", "-q", "topic"]);
    fx.commit1("topic.txt", "t\n", "feat: topic");
    fx.g(&["checkout", "-q", "main"]);
    let old = rev(&fx, "topic");
    restack(&fx, "topic");
    let new = rev(&fx, "topic");
    assert_ne!(old, new);
    fx.g(&["checkout", "-q", "topic"]);
    (fx, old, new)
}

/// Put `extras` into the directory `d`, run the command that has to put a file there, and expect the refusal.
fn directory_with_foreign_files_stops(dir_to_file: bool, nested: bool, extras: &[(&str, &str)]) {
    let (fx, old, new) = restack_dir_fx(dir_to_file, nested);
    if dir_to_file {
        // the new tip has the file `d`; the undo brings the directory back, the redo has to remove it again
        ok(&undo(&fx, &[]));
        assert_eq!(rev(&fx, "HEAD"), old);
    }
    std::fs::write(fx.r.join(".git/info/exclude"), "*.env\n").unwrap();
    for (p, content) in extras {
        let path = fx.r.join(p);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }
    let recs = records(&fx).len();
    let o = if dir_to_file {
        redo(&fx, &[])
    } else {
        undo(&fx, &[])
    };
    refused(&o, "file-in-the-way");
    assert_eq!(rev(&fx, "HEAD"), if dir_to_file { old } else { new });
    for (p, content) in extras {
        assert_eq!(fs_read(&fx, p), *content, "{p} is kept");
    }
    assert_eq!(records(&fx).len(), recs, "nothing was recorded");
}

#[test]
fn an_ignored_file_in_a_directory_that_becomes_a_file_stops_undo_and_redo_of_a_restack() {
    for dir_to_file in [false, true] {
        directory_with_foreign_files_stops(dir_to_file, false, &[("d/secret.env", "PRECIOUS\n")]);
    }
}

#[test]
fn an_untracked_file_in_a_directory_that_becomes_a_file_stops_undo_and_redo_of_a_restack() {
    for dir_to_file in [false, true] {
        directory_with_foreign_files_stops(dir_to_file, false, &[("d/notes.txt", "mine\n")]);
    }
}

#[test]
fn a_file_in_a_nested_directory_that_becomes_a_file_stops_undo_and_redo_of_a_restack() {
    for dir_to_file in [false, true] {
        directory_with_foreign_files_stops(dir_to_file, true, &[("d/sub/deep.txt", "mine\n")]);
    }
}

#[test]
fn tracked_and_foreign_files_mixed_stop_undo_and_redo_of_a_restack() {
    for dir_to_file in [false, true] {
        directory_with_foreign_files_stops(
            dir_to_file,
            true,
            &[
                ("d/sub/secret.env", "PRECIOUS\n"),
                ("d/other.txt", "mine\n"),
            ],
        );
    }
}

#[test]
fn a_nested_directory_of_tracked_files_goes_with_the_undo_and_the_redo_of_a_restack() {
    for dir_to_file in [false, true] {
        let (fx, old, new) = restack_dir_fx(dir_to_file, true);
        ok(&undo(&fx, &[]));
        assert_eq!(rev(&fx, "HEAD"), old);
        ok(&redo(&fx, &[]));
        assert_eq!(rev(&fx, "HEAD"), new);
        assert_eq!(fx.g(&["status", "--porcelain"]), "");
    }
}

#[test]
fn redo_help_lists_change_operations() {
    let fx = Fx::new();
    let help = redo(&fx, &["--help"]);
    ok(&help);
    for command in ["change save", "change rebase", "change resolve"] {
        assert!(help.out.contains(command), "{}", help.out);
    }
}
