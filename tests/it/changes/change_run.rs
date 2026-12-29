//! `stw undo` and `stw redo` of a run: one journal record that moved several refs. The records are written here in
//! their documented form, since no command of this build writes one with saved stands yet.
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{json, Value};

use super::change::{commit, fixture, git, record, reference, start};
use crate::common::Fx;

const RUN: &str = "restack-20260101T000000Z-0123456789ab";

/// `stw <args> --json` in `dir`; asserts the exit code, unless the process is to be killed at `kill`.
fn run(dir: &Path, args: &[&str], kill: Option<&str>, exit: i32) -> Value {
    assert!(dir.is_absolute(), "unconfined");
    let mut command = Command::new(env!("CARGO_BIN_EXE_stw"));
    command
        .current_dir(dir)
        .stdin(Stdio::null())
        .env("STW_AGENT", "author-1")
        .env_remove("STW_MODEL")
        .args(args)
        .arg("--json");
    if let Some(step) = kill {
        command.env("STW_UNDO_KILL_AT", step);
    }
    let out = command.output().unwrap();
    if kill.is_some() {
        assert_eq!(out.status.code(), None, "{args:?} {kill:?}: {out:?}");
        return Value::Null;
    }
    assert_eq!(out.status.code(), Some(exit), "{args:?}: {out:?}");
    serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("{e}: {out:?}"))
}

fn rev(dir: &Path, what: &str) -> String {
    git(dir, &["rev-parse", what])
}

/// A change with two saved stands.
struct Stands {
    id: String,
    ws: PathBuf,
    first: String,
    second: String,
}

fn stands(fx: &Fx, file: &str) -> Stands {
    let (id, ws) = start(&fx.path);
    let first = commit(&ws, file, "one\n", "first");
    run(&fx.path, &["change", "save", &id], None, 0);
    let second = commit(&ws, &format!("{file}2"), "two\n", "second");
    run(&fx.path, &["change", "save", &id], None, 0);
    Stands {
        id,
        ws,
        first,
        second,
    }
}

/// A run that moved the saved heads of two changes, the record of a third one and a branch.
struct Fixture {
    fx: Fx,
    a: Stands,
    b: Stands,
    other: String,
    meta: [String; 2],
    branch: [String; 2],
}

fn journal(fx: &Fx) -> PathBuf {
    fx.path.join(".git/stw/journal")
}

fn entry(n: u32, kind: &str, name: &str, before: &str, after: &str, ws: &str) -> Value {
    let moved = matches!(kind, "stand" | "head");
    json!({"n": n, "kind": kind, "ref": name, "before": before, "after": after, "state": "completed",
           "files": if moved {"moved"} else {"untouched"}, "worktree": ws})
}

/// Write the record and its holds.
fn write_run(fx: &Fx, entries: &[Value]) {
    for e in entries {
        let n = e["n"].as_u64().unwrap();
        for (suffix, key) in [("", "before"), ("-after", "after")] {
            let hold = format!("refs/stw/op/{RUN}/{n}{suffix}");
            git(&fx.path, &["update-ref", &hold, e[key].as_str().unwrap()]);
        }
    }
    let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let now = since.unwrap().as_micros() as u64;
    let record = json!({"type": "operation", "schema_version": 2, "id": RUN, "command": "restack", "args": [],
                        "started": "2026-01-01T00:00:00Z", "started_us": now,
                        "version": "test", "worktree": fx.path.canonicalize().unwrap(), "change": "",
                        "state": "completed", "refs": entries, "notes": [], "undo_of": "", "undone_by": ""});
    fs::create_dir_all(journal(fx)).unwrap();
    fs::write(
        journal(fx).join(format!("{RUN}.refs.json")),
        record.to_string(),
    )
    .unwrap();
}

fn meta_ref(id: &str) -> String {
    format!("refs/stw/changes/{id}/meta")
}

fn setup() -> Fixture {
    let fx = fixture();
    let a = stands(&fx, "a1");
    let b = stands(&fx, "b1");
    let other = stands(&fx, "c1").id;
    // the record of the third change gets one more fact
    let before = rev(&fx.path, &meta_ref(&other));
    let mut facts = record(&fx, &other);
    facts["facts"]
        .as_array_mut()
        .unwrap()
        .push(json!({"k": "label", "v": "run", "at": 1}));
    let file = fx.path.join(".git/next-meta");
    fs::write(&file, facts.to_string()).unwrap();
    let after = git(&fx.path, &["hash-object", "-w", file.to_str().unwrap()]);
    git(&fx.path, &["update-ref", &meta_ref(&other), &after]);
    let start_of = rev(&fx.path, "HEAD");
    let tip = commit(&fx.path, "m", "m\n", "main moves");
    git(&fx.path, &["branch", "extra", &tip]);
    // the saves of the changes are part of the run, not records of their own
    for one in fs::read_dir(journal(&fx)).unwrap() {
        let path = one.unwrap().path();
        if path.to_string_lossy().ends_with(".stand.json") {
            fs::remove_file(path).unwrap();
        }
    }
    let place = |s: &Stands| s.ws.canonicalize().unwrap().to_str().unwrap().to_string();
    let head = |s: &Stands| format!("refs/stw/changes/{}/head", s.id);
    write_run(
        &fx,
        &[
            entry(1, "stand", &head(&a), &a.first, &a.second, &place(&a)),
            entry(2, "stand", &head(&b), &b.first, &b.second, &place(&b)),
            entry(3, "meta", &meta_ref(&other), &before, &after, ""),
            entry(4, "branch", "refs/heads/extra", &start_of, &tip, ""),
        ],
    );
    Fixture {
        meta: [before, after],
        branch: [start_of, tip],
        fx,
        a,
        b,
        other,
    }
}

/// Every ref and worktree as before (`old`) or after the run. A stand that comes back is a new commit.
fn assert_at(t: &Fixture, old: bool) {
    let side = usize::from(!old);
    for s in [&t.a, &t.b] {
        let now = rev(&s.ws, "HEAD");
        let like = if old { &s.first } else { &s.second };
        assert_eq!(reference(&t.fx, &s.id, "head"), now);
        assert_eq!(
            rev(&s.ws, "HEAD^{tree}"),
            rev(&s.ws, &format!("{like}^{{tree}}"))
        );
        assert_eq!(git(&s.ws, &["status", "--porcelain"]), "");
    }
    assert_eq!(rev(&t.fx.path, &meta_ref(&t.other)), t.meta[side]);
    assert_eq!(rev(&t.fx.path, "refs/heads/extra"), t.branch[side]);
}

/// What a refused command may not change.
fn state(t: &Fixture) -> Vec<String> {
    let mut out = vec![git(&t.fx.path, &["for-each-ref"])];
    out.extend([&t.a.ws, &t.b.ws].map(|ws| rev(ws, "HEAD")));
    out
}

#[test]
fn undo_takes_back_every_ref_of_a_run_and_redo_puts_them_back() {
    let t = setup();
    let plan = run(&t.fx.path, &["undo", "--dry-run"], None, 0);
    assert_eq!(plan["outcome"], "planned", "{plan}");
    assert_at(&t, false);
    let done = run(&t.fx.path, &["undo"], None, 0);
    let undo = done["operation"].as_str().unwrap().to_string();
    assert_at(&t, true);
    assert!(journal(&t.fx).join(format!("{undo}.refs.json")).exists());
    let listed = run(&t.fx.path, &["oplog", "operations"], None, 0);
    let listed = listed["data"]["items"].as_array().unwrap();
    for kind in ["stand", "meta", "branch"] {
        assert!(
            listed.iter().any(|op| op["refs"]
                .as_array()
                .unwrap()
                .iter()
                .any(|entry| entry["kind"] == kind)),
            "{listed:?}"
        );
    }
    run(&t.fx.path, &["doctor", "records"], None, 0);
    run(&t.fx.path, &["redo"], None, 0);
    assert_at(&t, false);
    run(&t.fx.path, &["undo"], None, 0);
    assert_at(&t, true);
    run(&t.fx.path, &["doctor", "records"], None, 0);
    // holds of blobs survive a garbage collection
    git(&t.fx.path, &["gc", "-q", "--prune=now"]);
    git(&t.fx.path, &["fsck"]);
    run(&t.fx.path, &["redo"], None, 0);
    assert_at(&t, false);
}

#[test]
fn a_ref_that_moved_since_leaves_every_ref_of_the_run() {
    let t = setup();
    git(&t.fx.path, &["branch", "-f", "extra", &t.a.first]);
    let before = state(&t);
    let no = run(&t.fx.path, &["undo"], None, 2);
    assert_eq!(no["error"]["code"], "moved-since", "{no}");
    assert_eq!(state(&t), before);
}

#[test]
fn one_dirty_worktree_leaves_every_ref_of_the_run() {
    let t = setup();
    fs::write(t.b.ws.join("b1"), "changed\n").unwrap();
    let before = state(&t);
    let no = run(&t.fx.path, &["undo"], None, 2);
    assert_eq!(no["error"]["code"], "dirty-worktree", "{no}");
    assert_eq!(state(&t), before);
}

#[test]
fn a_run_belongs_to_the_worktree_it_ran_in() {
    let t = setup();
    let before = state(&t);
    let no = run(&t.a.ws, &["undo", RUN], None, 2);
    assert_eq!(no["error"]["code"], "foreign-operation", "{no}");
    assert_eq!(state(&t), before);
    run(&t.a.ws, &["undo", RUN, "--force"], None, 0);
    assert_at(&t, true);
}

#[test]
fn an_undo_of_a_run_that_was_killed_is_finished_by_the_next_one() {
    for step in [
        "after-prepare",
        "before-refs",
        "run-after-refs",
        "run-between-worktrees",
        "before-finish",
        "after-finish",
    ] {
        let t = setup();
        run(&t.fx.path, &["undo"], Some(step), 0);
        run(&t.fx.path, &["undo"], None, 0);
        assert_at(&t, true);
        run(&t.fx.path, &["redo"], None, 0);
        assert_at(&t, false);
    }
}

#[test]
fn abort_closes_a_run_of_which_nothing_moved_and_finishes_one_that_moved() {
    let t = setup();
    run(&t.fx.path, &["undo"], Some("after-prepare"), 0);
    run(&t.fx.path, &["undo", "--abort"], None, 0);
    assert_at(&t, false);
    run(&t.fx.path, &["undo"], Some("run-after-refs"), 0);
    run(&t.fx.path, &["undo", "--abort"], None, 0);
    assert_at(&t, true);
}

#[test]
fn a_record_of_a_run_that_does_not_fit_is_damaged_and_moves_nothing() {
    let t = setup();
    let file = journal(&t.fx).join(format!("{RUN}.refs.json"));
    let good: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    let before = state(&t);
    let cases: [(&str, Value); 5] = [
        ("unknown kind", json!({"kind": "tag"})),
        ("ref of another kind", json!({"kind": "meta"})),
        (
            "a change twice",
            json!({"kind": "meta", "ref": meta_ref(&t.a.id), "files": "untouched"}),
        ),
        (
            "a head that a saved stand moves already",
            json!({"kind": "head", "ref": "HEAD", "files": "moved",
                   "worktree": good["refs"][0]["worktree"]}),
        ),
        (
            "a tag as branch",
            json!({"kind": "branch", "ref": "refs/tags/v1", "files": "untouched"}),
        ),
    ];
    for (what, change) in cases {
        let mut bad = good.clone();
        for (key, value) in change.as_object().unwrap() {
            bad["refs"][1][key] = value.clone();
        }
        fs::write(&file, bad.to_string()).unwrap();
        let no = run(&t.fx.path, &["undo", RUN], None, 2);
        assert_eq!(no["error"]["code"], "not-found", "{what}: {no}");
        assert_eq!(state(&t), before, "{what}");
    }
}

#[test]
fn a_run_moves_the_head_of_a_worktree_and_a_checked_out_branch_with_their_files() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    let saved = commit(&ws, "h", "one\n", "first");
    run(&fx.path, &["change", "save", &id], None, 0);
    let moved = commit(&ws, "h2", "two\n", "second");
    let start_of = rev(&fx.path, "HEAD");
    let tip = commit(&fx.path, "m", "m\n", "main moves");
    for one in fs::read_dir(journal(&fx)).unwrap() {
        let path = one.unwrap().path();
        if path.to_string_lossy().ends_with(".stand.json") {
            fs::remove_file(path).unwrap();
        }
    }
    let place = |p: &Path| p.canonicalize().unwrap().to_str().unwrap().to_string();
    let mut branch = entry(
        2,
        "branch",
        "refs/heads/main",
        &start_of,
        &tip,
        &place(&fx.path),
    );
    branch["files"] = json!("moved");
    write_run(
        &fx,
        &[
            entry(1, "head", "HEAD", &saved, &moved, &place(&ws)),
            branch,
        ],
    );
    let at = |ws_at: &str, main_at: &str| {
        assert_eq!(rev(&ws, "HEAD"), ws_at);
        assert_eq!(rev(&fx.path, "refs/heads/main"), main_at);
        assert_eq!(git(&ws, &["status", "--porcelain"]), "");
    };
    for step in [None, Some("before-reset"), Some("after-reset")] {
        if step.is_some() {
            run(&fx.path, &["undo"], step, 0);
        }
        run(&fx.path, &["undo"], None, 0);
        at(&saved, &start_of);
        assert!(!ws.join("h2").exists() && !fx.path.join("m").exists());
        run(&fx.path, &["redo"], None, 0);
        at(&moved, &tip);
        assert!(ws.join("h2").exists() && fx.path.join("m").exists());
    }
    // the commits made in the worktree before the run are part of it, not offered on their own
    run(&fx.path, &["undo"], None, 0);
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&ws)
        .env("STW_AGENT", "author-1")
        .args(["undo", "--dry-run", "--json"])
        .output()
        .unwrap();
    let offered = String::from_utf8_lossy(&out.stdout);
    assert!(!offered.contains("commit-2"), "{offered}");
}

/// The hold refs of the operation `id`, below either prefix.
fn holds(fx: &Fx, id: &str) -> Vec<String> {
    let all = git(&fx.path, &["for-each-ref", "--format=%(refname)"]);
    let part = format!("/{id}/");
    all.lines()
        .filter(|name| name.starts_with("refs/stw/op") && name.contains(&part))
        .map(String::from)
        .collect()
}

#[test]
fn an_undo_of_a_run_holds_the_old_and_the_new_value_of_every_ref() {
    let t = setup();
    let done = run(&t.fx.path, &["undo"], None, 0);
    let undo = done["operation"].as_str().unwrap();
    assert_eq!(holds(&t.fx, undo).len(), 8, "{:?}", holds(&t.fx, undo));
}

#[test]
fn a_ref_that_moves_while_the_undo_runs_leaves_every_ref_of_the_run() {
    let t = setup();
    let pause = t.fx.path.join(".git/pause");
    let reached = t.fx.path.join(".git/pause.reached");
    let child = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&t.fx.path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("STW_AGENT", "author-1")
        .env("STW_UNDO_PAUSE_AT", "before-refs")
        .env("STW_UNDO_PAUSE_FILE", &pause)
        .args(["undo", "--json"])
        .spawn()
        .unwrap();
    let start = std::time::Instant::now();
    while !reached.exists() {
        assert!(start.elapsed().as_secs() < 60, "the pause was not reached");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    git(&t.fx.path, &["branch", "-f", "extra", &t.a.first]);
    let before = state(&t);
    fs::write(&pause, "").unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let no: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(no["error"]["code"], "moved-since", "{no}");
    assert_eq!(state(&t), before);
}

#[test]
fn a_run_takes_back_the_stand_of_a_change_that_another_agent_holds() {
    let t = setup();
    let subject = format!("change:{}", t.a.id);
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&t.fx.path)
        .env("STW_AGENT", "author-2")
        .args(["claim", &subject])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    run(&t.fx.path, &["undo"], None, 0);
    assert_at(&t, true);
}

#[test]
fn the_holds_of_a_run_go_with_its_record_and_stay_with_a_damaged_one() {
    let fx = fixture();
    let (_, ws) = start(&fx.path);
    let tip = rev(&fx.path, "HEAD");
    let place = ws.canonicalize().unwrap();
    write_run(
        &fx,
        &[entry(
            1,
            "head",
            "HEAD",
            &tip,
            &tip,
            place.to_str().unwrap(),
        )],
    );
    let file = journal(&fx).join(format!("{RUN}.refs.json"));
    let mut old: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    old["started_us"] = json!(1_000_000u64);
    fs::write(&file, old.to_string()).unwrap();
    // a record that cannot be read still owns its holds
    let damaged = "restack-20200101T000000Z-bbbbbbbbbbbb";
    git(
        &fx.path,
        &["update-ref", &format!("refs/stw/op/{damaged}/1"), &tip],
    );
    fs::write(journal(&fx).join(format!("{damaged}.refs.json")), "{").unwrap();
    for n in 0..stw::journal::RETAIN_MIN {
        let id = format!("restack-20260101T000000Z-{n:012x}");
        let mut other = old.clone();
        other["id"] = json!(id);
        other["started_us"] = json!(stw::journal::now_secs() * 1_000_000);
        fs::write(
            journal(&fx).join(format!("{id}.refs.json")),
            other.to_string(),
        )
        .unwrap();
    }
    let repo = fx.repo();
    let gone = stw::journal::retain(&repo, stw::journal::now_secs());
    assert_eq!(gone, [RUN]);
    assert!(holds(&fx, RUN).is_empty(), "{:?}", holds(&fx, RUN));
    assert_eq!(holds(&fx, damaged).len(), 1);
}

/// The record of the run of `t`, changed by `change`.
fn rewrite(fx: &Fx, change: impl FnOnce(&mut Value)) {
    let file = journal(fx).join(format!("{RUN}.refs.json"));
    let mut record: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    change(&mut record);
    fs::write(&file, record.to_string()).unwrap();
}

#[test]
fn a_record_never_moves_a_worktree_of_another_repository() {
    for kind in ["head", "stand"] {
        let t = setup();
        let clone = t.fx.path.parent().unwrap().join(format!("other-{kind}"));
        git(
            &t.fx.path,
            &["clone", "-q", "--no-local", ".", clone.to_str().unwrap()],
        );
        let tip = rev(&clone, "HEAD");
        rewrite(&t.fx, |record| {
            let entry = &mut record["refs"][1];
            entry["worktree"] = json!(clone.canonicalize().unwrap());
            if kind == "head" {
                entry["kind"] = json!("head");
                entry["ref"] = json!("HEAD");
                entry["after"] = json!(tip);
            }
        });
        let before = state(&t);
        let no = run(&t.fx.path, &["undo", RUN], None, 2);
        assert_eq!(no["error"]["code"], "foreign-worktree", "{kind}: {no}");
        assert_eq!(state(&t), before, "{kind}");
        assert_eq!(rev(&clone, "HEAD"), tip, "{kind}");
    }
}

#[test]
fn a_ref_that_moved_after_an_interrupted_run_refuses_the_whole_run() {
    let t = setup();
    rewrite(&t.fx, |record| {
        record["state"] = json!("prepared");
        for entry in record["refs"].as_array_mut().unwrap() {
            entry["state"] = json!("prepared");
        }
    });
    git(&t.fx.path, &["branch", "-f", "extra", &t.a.first]);
    let before = state(&t);
    let no = run(&t.fx.path, &["undo", RUN], None, 2);
    assert_eq!(no["error"]["code"], "moved-since", "{no}");
    let message = no["error"]["message"].as_str().unwrap();
    assert!(message.contains("extra"), "{message}");
    assert_eq!(state(&t), before);
}

#[test]
fn an_object_of_the_wrong_kind_is_a_damaged_record() {
    let t = setup();
    let tip = rev(&t.fx.path, "HEAD");
    rewrite(&t.fx, |record| record["refs"][2]["before"] = json!(tip));
    let before = state(&t);
    let no = run(&t.fx.path, &["undo", RUN], None, 1);
    assert_eq!(no["error"]["code"], "damaged-record", "{no}");
    assert_eq!(state(&t), before);
}

#[test]
fn a_record_under_the_name_of_another_kind_is_not_read() {
    let t = setup();
    let file = journal(&t.fx).join(format!("{RUN}.refs.json"));
    fs::rename(&file, journal(&t.fx).join(format!("{RUN}.json"))).unwrap();
    let before = state(&t);
    let no = run(&t.fx.path, &["undo", RUN], None, 2);
    assert_eq!(no["error"]["code"], "not-found", "{no}");
    assert_eq!(state(&t), before);
}

/// What happens between the kill of an undo or redo after its ref transaction and the rerun.
fn disturb(t: &Fixture, what: &str) {
    match what {
        "branch" => {
            git(&t.fx.path, &["branch", "-f", "extra", &t.a.first]);
        }
        // as a label or a new name would: the record moves, the stands do not
        "record" => {
            let mut facts = record(&t.fx, &t.other);
            facts["facts"]
                .as_array_mut()
                .unwrap()
                .push(json!({"k": "label", "v": "later", "at": 2}));
            let file = t.fx.path.join(".git/later-meta");
            fs::write(&file, facts.to_string()).unwrap();
            let blob = git(&t.fx.path, &["hash-object", "-w", file.to_str().unwrap()]);
            git(&t.fx.path, &["update-ref", &meta_ref(&t.other), &blob]);
        }
        "worktree" => {
            git(
                &t.fx.path,
                &["worktree", "remove", "--force", t.b.ws.to_str().unwrap()],
            );
        }
        _ => unreachable!(),
    }
}

#[test]
fn a_rerun_after_the_refs_moved_only_has_the_worktrees_left() {
    for way in ["undo", "redo"] {
        for what in ["branch", "record", "worktree"] {
            for again in ["rerun", "abort", "named"] {
                let t = setup();
                if way == "redo" {
                    run(&t.fx.path, &["undo"], None, 0);
                }
                run(&t.fx.path, &[way], Some("run-after-refs"), 0);
                disturb(&t, what);
                let side = [rev(&t.fx.path, "refs/heads/extra")];
                let args: Vec<&str> = match again {
                    "rerun" => vec![way],
                    "abort" => vec![way, "--abort"],
                    // the operation that the interrupted record is about
                    _ if way == "undo" => vec![way, RUN],
                    _ => vec![way],
                };
                let done = run(&t.fx.path, &args, None, 0);
                assert_eq!(done["outcome"], "done", "{way} {what} {again}: {done}");
                assert_eq!([rev(&t.fx.path, "refs/heads/extra")], side);
                if what == "worktree" && again == "rerun" {
                    let said = done["data"]["items"][0]["not_undone"].to_string();
                    assert!(said.contains("its worktree is gone"), "{way}: {said}");
                    assert!(!done.to_string().contains("already there"), "{done}");
                    assert!(!done["next"].to_string().contains("stw redo"), "{done}");
                }
                // the stand of the first change has its worktree with it
                let like = if way == "undo" {
                    &t.a.first
                } else {
                    &t.a.second
                };
                assert_eq!(rev(&t.a.ws, "HEAD"), reference(&t.fx, &t.a.id, "head"));
                assert_eq!(
                    rev(&t.a.ws, "HEAD^{tree}"),
                    rev(&t.a.ws, &format!("{like}^{{tree}}")),
                    "{way} {what} {again}"
                );
                assert_eq!(git(&t.a.ws, &["status", "--porcelain"]), "");
            }
        }
    }
}

#[test]
fn an_interrupted_record_is_checked_like_its_target() {
    for way in ["undo", "redo"] {
        for (change, code) in [
            ("head", "foreign-worktree"),
            ("stand", "foreign-worktree"),
            ("ref", "damaged-record"),
        ] {
            let t = setup();
            if way == "redo" {
                run(&t.fx.path, &["undo"], None, 0);
            }
            run(&t.fx.path, &[way], Some("after-prepare"), 0);
            let clone = t.fx.path.parent().unwrap().join(format!("{way}-{change}"));
            git(
                &t.fx.path,
                &["clone", "-q", "--no-local", ".", clone.to_str().unwrap()],
            );
            let tip = rev(&clone, "HEAD");
            let path = fs::read_dir(journal(&t.fx))
                .unwrap()
                .map(|one| one.unwrap().path())
                .find(|p| {
                    let name = p.file_name().unwrap().to_string_lossy();
                    name.starts_with(&format!("{way}-"))
                        && fs::read_to_string(p).unwrap().contains("prepared")
                })
                .unwrap();
            let mut record: Value =
                serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
            let entry = &mut record["refs"][if change == "ref" { 3 } else { 1 }];
            match change {
                "ref" => entry["ref"] = json!("refs/heads/another"),
                _ => entry["worktree"] = json!(clone.canonicalize().unwrap()),
            }
            if change == "head" {
                entry["kind"] = json!("head");
                entry["ref"] = json!("HEAD");
                entry["before"] = json!(tip);
            }
            fs::write(&path, record.to_string()).unwrap();
            let before = state(&t);
            let exit = if code == "damaged-record" { 1 } else { 2 };
            let no = run(&t.fx.path, &[way], None, exit);
            assert_eq!(no["error"]["code"], code, "{way} {change}: {no}");
            assert_eq!(state(&t), before, "{way} {change}");
            assert_eq!(rev(&clone, "HEAD"), tip, "{way} {change}");
        }
    }
}

#[test]
fn a_rerun_leaves_refs_that_all_moved_on_and_says_so() {
    let fx = fixture();
    let start_of = rev(&fx.path, "HEAD");
    let tip = commit(&fx.path, "m", "m\n", "main moves");
    git(&fx.path, &["branch", "extra", &tip]);
    write_run(
        &fx,
        &[entry(1, "branch", "refs/heads/extra", &start_of, &tip, "")],
    );
    run(&fx.path, &["undo"], Some("run-after-refs"), 0);
    let later = commit(&fx.path, "n", "n\n", "later");
    git(&fx.path, &["branch", "-f", "extra", &later]);
    let done = run(&fx.path, &["undo"], None, 0);
    assert_eq!(done["outcome"], "done", "{done}");
    assert_eq!(rev(&fx.path, "refs/heads/extra"), later);
    assert_eq!(
        done["data"]["items"][0]["refs"][0]["left"], "moved on",
        "{done}"
    );
    assert_eq!(
        done["data"]["items"][0]["refs"][0]["already"], false,
        "{done}"
    );
    assert_eq!(
        done["data"]["items"][0]["refs"][0]["to"],
        later.as_str(),
        "{done}"
    );
    let said = done["data"]["items"][0]["not_undone"].to_string();
    assert!(said.contains("extra is left as it is: moved on"), "{said}");
    assert!(!done["next"].to_string().contains("stw redo"), "{done}");
}

#[test]
fn a_rerun_leaves_a_head_and_a_checked_out_branch_that_moved_on() {
    for moved in ["head", "branch"] {
        let fx = fixture();
        let (id, ws) = start(&fx.path);
        let saved = commit(&ws, "h", "one\n", "first");
        run(&fx.path, &["change", "save", &id], None, 0);
        let second = commit(&ws, "h2", "two\n", "second");
        let start_of = rev(&fx.path, "HEAD");
        let tip = commit(&fx.path, "m", "m\n", "main moves");
        for one in fs::read_dir(journal(&fx)).unwrap() {
            let path = one.unwrap().path();
            if path.to_string_lossy().ends_with(".stand.json") {
                fs::remove_file(path).unwrap();
            }
        }
        let place = |p: &Path| p.canonicalize().unwrap().to_str().unwrap().to_string();
        let mut branch = entry(
            2,
            "branch",
            "refs/heads/main",
            &start_of,
            &tip,
            &place(&fx.path),
        );
        branch["files"] = json!("moved");
        // a ref of the transaction, so the rerun knows that it happened
        git(&fx.path, &["branch", "extra", &tip]);
        write_run(
            &fx,
            &[
                entry(1, "head", "HEAD", &saved, &second, &place(&ws)),
                branch,
                entry(3, "branch", "refs/heads/extra", &start_of, &tip, ""),
            ],
        );
        run(&fx.path, &["undo"], Some("before-reset"), 0);
        let (there, other) = if moved == "head" {
            (&ws, &fx.path)
        } else {
            (&fx.path, &ws)
        };
        let later = commit(there, "later", "later\n", "later");
        let done = run(&fx.path, &["undo"], None, 0);
        assert_eq!(done["outcome"], "done", "{moved}: {done}");
        assert_eq!(rev(there, "HEAD"), later, "{moved}");
        let back = if moved == "head" { &start_of } else { &saved };
        assert_eq!(&rev(other, "HEAD"), back, "{moved}");
        let said = done["data"]["items"][0]["not_undone"].to_string();
        assert!(
            said.contains("is left as it is: moved on"),
            "{moved}: {said}"
        );
    }
}

/// `stw <way>` in the worktree of the run, whatever it answers.
fn attempt(t: &Fixture, args: &[&str]) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&t.fx.path)
        .stdin(Stdio::null())
        .env("STW_AGENT", "author-1")
        .env_remove("STW_MODEL")
        .args(args)
        .arg("--json")
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stdout).into_owned();
    (out.status.success(), said)
}

/// Is every ref and worktree as before the run (`old`) or as after it? Nothing in between.
fn is_at(t: &Fixture, old: bool) -> bool {
    let side = usize::from(!old);
    let stands = [&t.a, &t.b].iter().all(|s| {
        let now = rev(&s.ws, "HEAD");
        let like = if old { &s.first } else { &s.second };
        reference(&t.fx, &s.id, "head") == now
            && rev(&s.ws, "HEAD^{tree}") == rev(&s.ws, &format!("{like}^{{tree}}"))
            && git(&s.ws, &["status", "--porcelain"]).is_empty()
    });
    stands
        && rev(&t.fx.path, &meta_ref(&t.other)) == t.meta[side]
        && rev(&t.fx.path, "refs/heads/extra") == t.branch[side]
}

/// Whatever point of whatever undo or redo of a chain is killed, the rerun or `--abort` leads to one of the two
/// valid states, and the chain goes on from there.
#[test]
fn no_kill_in_a_chain_of_undo_and_redo_leaves_a_run_without_a_way_out() {
    let ways = ["undo", "redo", "undo", "redo"];
    let points = [
        "start",
        "after-prepare",
        "before-refs",
        "run-after-refs",
        "run-between-worktrees",
        "before-finish",
        "after-finish",
        "after-undone-by",
    ];
    for at in 0..ways.len() {
        for point in points {
            for first in ["rerun", "abort"] {
                let t = setup();
                for way in &ways[..at] {
                    run(&t.fx.path, &[way], None, 0);
                }
                let way = ways[at];
                run(&t.fx.path, &[way], Some(point), 0);
                let case = format!("{way} number {} killed at {point}, {first}", at + 1);
                let again: &[&str] = if first == "rerun" {
                    &[way]
                } else {
                    &[way, "--abort"]
                };
                let (_, said) = attempt(&t, again);
                let target = way == "undo";
                if !is_at(&t, target) {
                    // --abort of a run of which nothing moved closes the record and leaves the run as it was
                    assert!(is_at(&t, !target), "{case}: half a state: {said}");
                    let (done, said) = attempt(&t, &[way]);
                    assert!(done && is_at(&t, target), "{case}: no way out: {said}");
                }
                let next = if target { "redo" } else { "undo" };
                let (done, said) = attempt(&t, &[next]);
                assert!(done && is_at(&t, !target), "{case}: then {next}: {said}");
            }
        }
    }
}

#[test]
fn an_interrupted_record_cannot_give_a_stand_another_content() {
    let t = setup();
    run(&t.fx.path, &["undo"], Some("after-prepare"), 0);
    let path = fs::read_dir(journal(&t.fx))
        .unwrap()
        .map(|one| one.unwrap().path())
        .find(|p| {
            p.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("undo-")
        })
        .unwrap();
    let mut record: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    record["refs"][0]["after"] = json!(rev(&t.fx.path, "HEAD"));
    fs::write(&path, record.to_string()).unwrap();
    let before = state(&t);
    let no = run(&t.fx.path, &["undo"], None, 1);
    assert_eq!(no["error"]["code"], "damaged-record", "{no}");
    assert_eq!(state(&t), before);
}

#[test]
fn undo_reports_the_first_copy_when_a_later_signer_is_invalid() {
    let t = setup();
    git(&t.fx.path, &["config", "extensions.worktreeConfig", "true"]);
    git(&t.b.ws, &["config", "--worktree", "commit.gpgsign", "true"]);
    git(&t.b.ws, &["config", "--worktree", "gpg.format", "invalid"]);
    let before = state(&t);
    let count = || git(&t.fx.path, &["count-objects", "-v"]);
    let old = count();
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&t.fx.path)
        .stdin(Stdio::null())
        .env("STW_AGENT", "author-1")
        .env_remove("STW_MODEL")
        .args(["undo", RUN, "--json"])
        .output()
        .unwrap();
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["error"]["code"], "signing-failed", "{doc}");
    assert_eq!(state(&t), before);
    let new = count();
    assert_ne!(old, new, "first stand wrote no object! {doc}");
    assert_eq!(out.status.code(), Some(1), "{doc} {old} -> {new}");
    assert_eq!(doc["writes"], json!(["objects"]), "{doc}");
    assert_eq!(doc["data"]["items"][0]["changes"], json!([]), "{doc}");
    assert_eq!(doc["data"]["items"][0]["refs"], json!([]), "{doc}");
}

#[test]
#[cfg(unix)]
fn undo_journal_failure_after_writing_objects() {
    use std::os::unix::fs::PermissionsExt;
    let t = setup();
    let before = state(&t);
    let count = || git(&t.fx.path, &["count-objects", "-v"]);
    let old = count();
    let dir = t.fx.path.join(".git/refs/stw/op");
    let perms = fs::metadata(&dir).unwrap().permissions();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o555)).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&t.fx.path)
        .stdin(Stdio::null())
        .env("STW_AGENT", "author-1")
        .env_remove("STW_MODEL")
        .args(["undo", RUN, "--json"])
        .output();
    fs::set_permissions(&dir, perms).unwrap();
    let out = output.unwrap();
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(1), "{doc}");
    assert_eq!(doc["error"]["code"], "journal-failed", "{doc}");
    assert_eq!(state(&t), before);
    let new = count();
    assert_ne!(old, new, "no objects written {doc}");
    assert_eq!(doc["writes"], json!(["objects"]), "{doc} {old} -> {new}");
    assert!(
        !doc["error"]["message"]
            .as_str()
            .unwrap()
            .contains("nothing was changed"),
        "{doc}"
    );
    assert_eq!(doc["data"]["items"][0]["changes"], json!([]), "{doc}");
    assert_eq!(doc["data"]["items"][0]["refs"], json!([]), "{doc}");
}

#[test]
#[cfg(unix)]
fn undo_reports_objects_when_a_ref_transaction_fails_after_preparation() {
    use std::os::unix::fs::PermissionsExt;
    let t = setup();
    let before_a = rev(&t.a.ws, "HEAD");
    let before_b = rev(&t.b.ws, "HEAD");
    let before_branch = rev(&t.fx.path, "refs/heads/extra");
    let count = || git(&t.fx.path, &["count-objects", "-v"]);
    let old = count();
    let dir = t.fx.path.join(".git/refs/heads");
    let perms = fs::metadata(&dir).unwrap().permissions();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o555)).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&t.fx.path)
        .stdin(Stdio::null())
        .env("STW_AGENT", "author-1")
        .env_remove("STW_MODEL")
        .args(["undo", RUN, "--json"])
        .output()
        .unwrap();
    fs::set_permissions(&dir, perms).unwrap();
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(1), "{doc}");
    assert_ne!(old, count(), "no objects written: {doc}");
    assert_eq!(rev(&t.a.ws, "HEAD"), before_a);
    assert_eq!(rev(&t.b.ws, "HEAD"), before_b);
    assert_eq!(rev(&t.fx.path, "refs/heads/extra"), before_branch);
    let writes = doc["writes"].as_array().unwrap();
    assert!(writes.contains(&json!("objects")), "{doc}");
    assert!(writes.contains(&json!("local-ref")), "{doc}");
    assert!(writes.contains(&json!("file")), "{doc}");
}

#[test]
fn undo_autostash_refusal_does_not_report_moves_that_never_happened() {
    let t = setup();
    git(&t.fx.path, &["config", "extensions.worktreeConfig", "true"]);
    git(&t.a.ws, &["config", "--worktree", "commit.gpgsign", "true"]);
    git(&t.a.ws, &["config", "--worktree", "gpg.format", "invalid"]);
    fs::write(t.b.ws.join("b1"), "changed\n").unwrap();
    let before = state(&t);
    let doc = run(&t.fx.path, &["undo", RUN, "--autostash"], None, 1);
    assert_eq!(doc["error"]["code"], "signing-failed", "{doc}");
    assert_eq!(state(&t), before);
    assert_eq!(fs::read_to_string(t.b.ws.join("b1")).unwrap(), "changed\n");
    assert_eq!(doc["data"]["items"][0]["refs"], json!([]), "{doc}");
    assert_eq!(doc["data"]["items"][0]["changes"], json!([]), "{doc}");
}

#[test]
fn undo_autostash_late_failure_preserves_both_write_reports() {
    let t = setup();
    git(&t.fx.path, &["config", "extensions.worktreeConfig", "true"]);
    git(&t.b.ws, &["config", "--worktree", "commit.gpgsign", "true"]);
    git(&t.b.ws, &["config", "--worktree", "gpg.format", "invalid"]);
    fs::write(t.b.ws.join("b1"), "changed\n").unwrap();
    let before = state(&t);
    let doc = run(&t.fx.path, &["undo", RUN, "--autostash"], None, 1);
    assert_eq!(doc["error"]["code"], "signing-failed", "{doc}");
    assert_eq!(state(&t), before);
    assert_eq!(fs::read_to_string(t.b.ws.join("b1")).unwrap(), "changed\n");
    assert_eq!(doc["data"]["items"][0]["refs"], json!([]), "{doc}");
    let w = doc["writes"].as_array().unwrap();
    assert!(
        w.contains(&json!("objects")) && w.contains(&json!("local-ref")),
        "{doc}"
    );
    assert_unknown(&doc);
}

#[test]
fn undo_autostash_retained_recovery_pin_is_reported_with_objects() {
    let t = setup();
    git(&t.fx.path, &["config", "extensions.worktreeConfig", "true"]);
    git(&t.b.ws, &["config", "--worktree", "commit.gpgsign", "true"]);
    git(&t.b.ws, &["config", "--worktree", "gpg.format", "invalid"]);
    fs::write(t.b.ws.join("b1"), "changed\n").unwrap();
    let dir = crate::common::tempdir();
    let path = super::change::fake_git(dir.path(), "case \"$*\" in *stash*apply*) exit 1;; esac");
    assert_eq!(
        git(&t.fx.path, &["for-each-ref", "refs/stw/autostash/"]),
        ""
    );
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&t.fx.path)
        .env("STW_AGENT", "author-1")
        .env_remove("STW_MODEL")
        .env("PATH", path)
        .args(["undo", RUN, "--autostash", "--json"])
        .output()
        .unwrap();
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(1), "{doc}");
    assert_eq!(doc["error"]["code"], "signing-failed", "{doc}");
    assert!(
        !git(&t.fx.path, &["for-each-ref", "refs/stw/autostash/"]).is_empty(),
        "{doc}"
    );
    let w = doc["writes"].as_array().unwrap();
    assert!(
        w.contains(&json!("objects")) && w.contains(&json!("local-ref")),
        "{doc}"
    );
    assert_unknown(&doc);
}

#[test]
#[cfg(unix)]
fn undo_autostash_pin_failure_reports_unknown_object_writes() {
    use std::os::unix::fs::PermissionsExt;
    let t = setup();
    fs::write(t.b.ws.join("b1"), "changed\n").unwrap();
    let before = state(&t);
    let count = || git(&t.fx.path, &["count-objects", "-v"]);
    let old = count();
    let dir = t.fx.path.join(".git/refs/stw/autostash");
    fs::create_dir_all(&dir).unwrap();
    let perms = fs::metadata(&dir).unwrap().permissions();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o555)).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&t.fx.path)
        .stdin(Stdio::null())
        .env("STW_AGENT", "author-1")
        .env_remove("STW_MODEL")
        .args(["undo", RUN, "--autostash", "--json"])
        .output();
    fs::set_permissions(&dir, perms).unwrap();
    let out = output.unwrap();
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(1), "{doc}");
    assert_eq!(state(&t), before);
    assert_ne!(old, count(), "no objects written: {doc}");
    assert_eq!(doc["writes"], json!([]), "{doc}");
    assert!(doc["data"].is_null(), "{doc}");
    assert_unknown(&doc);
}

#[test]
#[cfg(unix)]
fn undo_autostash_captures_partial_objects_on_a_failed_stash_create() {
    use std::os::unix::fs::PermissionsExt;
    let t = setup();
    fs::write(t.b.ws.join("b1"), "new content for a failed stash create\n").unwrap();
    let oid = git(&t.b.ws, &["hash-object", "b1"]);
    let dir = t.fx.path.join(".git/objects").join(&oid[..2]);
    fs::create_dir_all(&dir).unwrap();
    let perms = fs::metadata(&dir).unwrap().permissions();
    let count = || git(&t.fx.path, &["count-objects", "-v"]);
    let before = state(&t);
    let old = count();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o555)).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&t.fx.path)
        .env("STW_AGENT", "author-1")
        .env_remove("STW_MODEL")
        .args(["undo", RUN, "--autostash", "--json"])
        .output();
    fs::set_permissions(&dir, perms).unwrap();
    let out = out.unwrap();
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(1), "{doc}");
    assert_eq!(state(&t), before);
    let new = count();
    assert_ne!(old, new, "no new objects {doc}");
    assert_eq!(doc["writes"], json!([]), "{doc} {old} -> {new}");
    assert_unknown(&doc);
}
#[test]
fn undo_autostash_failed_stash_create_without_writes_does_not_claim_objects() {
    let t = setup();
    fs::write(t.b.ws.join("b1"), "changed\n").unwrap();
    let dir = crate::common::tempdir();
    let path = super::change::fake_git(dir.path(), "case \"$*\" in *stash*create*) exit 1;; esac");
    let before = state(&t);
    let count = || git(&t.fx.path, &["count-objects", "-v"]);
    let old = count();
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&t.fx.path)
        .env("STW_AGENT", "author-1")
        .env_remove("STW_MODEL")
        .env("PATH", path)
        .args(["undo", RUN, "--autostash", "--json"])
        .output()
        .unwrap();
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(1), "{doc}");
    assert_eq!(state(&t), before);
    assert_eq!(old, count(), "{doc}");
    assert_eq!(doc["writes"], json!([]), "{doc}");
    assert_unknown(&doc);
}
#[test]
fn undo_autostash_second_capture_refused_reports_unknown_objects() {
    let t = setup();
    fs::write(t.a.ws.join("a1"), "changed\n").unwrap();
    fs::write(t.b.ws.join("b1"), "changed\n").unwrap();
    let dir = crate::common::tempdir();
    let marker = dir.path().join("captured");
    let path = super::change::fake_git(
        dir.path(),
        &format!(
            "case \"$*\" in *stash*create*) if test -f '{}'; then exit 1; fi; touch '{}';; esac",
            marker.display(),
            marker.display()
        ),
    );
    let before = state(&t);
    let count = || git(&t.fx.path, &["count-objects", "-v"]);
    let old = count();
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&t.fx.path)
        .env("STW_AGENT", "author-1")
        .env_remove("STW_MODEL")
        .env("PATH", path)
        .args(["undo", RUN, "--autostash", "--json"])
        .output()
        .unwrap();
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(1), "{doc}");
    assert_eq!(state(&t), before);
    assert_ne!(old, count(), "{doc}");
    assert_eq!(doc["writes"], json!([]), "{doc}");
    assert_unknown(&doc);
}

fn assert_unknown(doc: &Value) {
    assert!(
        doc["notices"]
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n["code"] == "object-writes-unknown"
                && n["message"].as_str().unwrap().contains("may have written")),
        "{doc}"
    );
}

#[test]
fn undo_autostash_failure_before_capture_has_no_unknown_notice() {
    let t = setup();
    fs::write(t.b.ws.join("b1"), "changed\n").unwrap();
    let dir = crate::common::tempdir();
    let path = super::change::fake_git(
        dir.path(),
        "case \"$*\" in *status*--porcelain*) exit 1;; esac",
    );
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&t.fx.path)
        .env("STW_AGENT", "author-1")
        .env_remove("STW_MODEL")
        .env("PATH", path)
        .args(["undo", RUN, "--autostash", "--json"])
        .output()
        .unwrap();
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(1), "{doc}");
    assert_eq!(doc["writes"], json!([]), "{doc}");
    assert!(
        !doc["notices"]
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n["code"] == "object-writes-unknown"),
        "{doc}"
    );
}

#[test]
fn undo_autostash_does_not_attribute_other_writers_objects() {
    let t = setup();
    fs::write(t.b.ws.join("b1"), "changed\n").unwrap();
    let dir = crate::common::tempdir();
    let real_git = super::change::real_git();
    let body = format!("case \"$*\" in *stash*create*) printf foreign-writer | '{}' hash-object -w --stdin >/dev/null; exit 1;; esac", real_git.display());
    let path = super::change::fake_git(dir.path(), &body);
    let count = || git(&t.fx.path, &["count-objects", "-v"]);
    let before = count();
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&t.fx.path)
        .env("STW_AGENT", "author-1")
        .env_remove("STW_MODEL")
        .env("PATH", path)
        .args(["undo", RUN, "--autostash", "--json"])
        .output()
        .unwrap();
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(1), "{doc}");
    assert_ne!(before, count(), "{doc}");
    assert_eq!(doc["writes"], json!([]), "{doc}");
    assert_unknown(&doc);
}

#[test]
fn undo_autostash_capture_failure_prints_unknown_notice_in_text() {
    let t = setup();
    fs::write(t.b.ws.join("b1"), "changed\n").unwrap();
    let dir = crate::common::tempdir();
    let path = super::change::fake_git(dir.path(), "case \"$*\" in *stash*create*) exit 1;; esac");
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&t.fx.path)
        .env("STW_AGENT", "author-1")
        .env_remove("STW_MODEL")
        .env("PATH", path)
        .args(["undo", RUN, "--autostash"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("object-writes-unknown") && stderr.contains("may have written"),
        "{stderr}"
    );
}

#[test]
fn undo_autostash_failed_park_capture_reports_unknown_and_prior_writes() {
    let t = setup();
    fs::write(t.b.ws.join("b1"), "changed\n").unwrap();
    let dir = crate::common::tempdir();
    let marker = dir.path().join("first-capture");
    let body = format!("case \"$*\" in *stash*create*) if test -f '{}'; then rm '{}'; exit 1; fi; touch '{}';; esac", marker.display(), marker.display(), marker.display());
    let path = super::change::fake_git(dir.path(), &body);
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&t.fx.path)
        .env("STW_AGENT", "author-1")
        .env_remove("STW_MODEL")
        .env("PATH", path)
        .args(["undo", RUN, "--autostash", "--json"])
        .output()
        .unwrap();
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(1), "{doc}");
    assert_eq!(doc["writes"], json!(["local-ref"]), "{doc}");
    assert_unknown(&doc);
}

#[test]
fn undo_autostash_success_has_no_unknown_notice() {
    let t = setup();
    fs::write(t.b.ws.join("b1"), "changed\n").unwrap();
    let doc = run(&t.fx.path, &["undo", RUN, "--autostash"], None, 0);
    assert!(
        !doc["notices"]
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n["code"] == "object-writes-unknown"),
        "{doc}"
    );
}

#[test]
#[cfg(unix)]
fn undo_autostash_reused_objects_are_not_new_writes() {
    use std::os::unix::fs::PermissionsExt;
    let t = setup();
    fs::write(t.b.ws.join("b1"), "fixed content\n").unwrap();
    let real_git = super::change::real_git();
    let time = "2001-02-03T04:05:06Z";
    let pre = Command::new(&real_git)
        .current_dir(&t.b.ws)
        .env("GIT_AUTHOR_DATE", time)
        .env("GIT_COMMITTER_DATE", time)
        .args(["stash", "create"])
        .output()
        .unwrap();
    assert!(pre.status.success(), "{pre:?}");
    assert!(!pre.stdout.is_empty());
    let count = || git(&t.fx.path, &["count-objects", "-v"]);
    let before = count();
    let dir = crate::common::tempdir();
    let path = super::change::fake_git(
        dir.path(),
        &format!("export GIT_AUTHOR_DATE='{time}' GIT_COMMITTER_DATE='{time}'"),
    );
    let refs = t.fx.path.join(".git/refs/stw/autostash");
    fs::create_dir_all(&refs).unwrap();
    let perms = fs::metadata(&refs).unwrap().permissions();
    fs::set_permissions(&refs, fs::Permissions::from_mode(0o555)).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&t.fx.path)
        .env("STW_AGENT", "author-1")
        .env_remove("STW_MODEL")
        .env("PATH", path)
        .args(["undo", RUN, "--autostash", "--json"])
        .output();
    fs::set_permissions(&refs, perms).unwrap();
    let out = out.unwrap();
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(1), "{doc}");
    assert_eq!(
        before,
        count(),
        "fixture must reuse existing objects: {doc}"
    );
    assert_eq!(doc["writes"], json!([]), "{doc}");
    assert_unknown(&doc);
}

#[test]
fn undo_autostash_failed_rollback_capture_reports_unknown() {
    let t = setup();
    git(&t.fx.path, &["config", "extensions.worktreeConfig", "true"]);
    git(&t.b.ws, &["config", "--worktree", "commit.gpgsign", "true"]);
    git(&t.b.ws, &["config", "--worktree", "gpg.format", "invalid"]);
    fs::write(t.b.ws.join("b1"), "changed\n").unwrap();
    let dir = crate::common::tempdir();
    let counter = dir.path().join("captures");
    let body = format!("case \"$*\" in *stash*create*) n=0; test ! -f '{}' || n=$(cat '{}'); n=$((n+1)); printf %s \"$n\" > '{}'; test \"$n\" -ne 3 || exit 1;; esac", counter.display(), counter.display(), counter.display());
    let path = super::change::fake_git(dir.path(), &body);
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&t.fx.path)
        .env("STW_AGENT", "author-1")
        .env_remove("STW_MODEL")
        .env("PATH", path)
        .args(["undo", RUN, "--autostash", "--json"])
        .output()
        .unwrap();
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(1), "{doc}");
    assert_eq!(doc["error"]["code"], "signing-failed", "{doc}");
    assert!(
        !git(&t.fx.path, &["for-each-ref", "refs/stw/autostash/"]).is_empty(),
        "{doc}"
    );
    let writes = doc["writes"].as_array().unwrap();
    assert!(
        writes.contains(&json!("objects")) && writes.contains(&json!("local-ref")),
        "{doc}"
    );
    assert_unknown(&doc);
}
