//! `save` never drops a commit that only another branch holds when it adds the missing `Stw-Id` lines.
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use super::change::{fixture, git, json as change, real, reference, start};
use crate::common::Fx;

const HELD: &str = "commits-held-by-a-branch";

/// A change and a second worktree on the branch `topic`, whose commits are fast-forwarded into the change.
struct Held {
    fx: Fx,
    id: String,
    ws: PathBuf,
    other: PathBuf,
    _tmp: tempfile::TempDir,
}

impl Held {
    fn new() -> Held {
        let fx = fixture();
        let (id, ws) = start(&fx.path);
        let tmp = tempfile::tempdir().unwrap();
        let other = real(&tmp.path().join("other"));
        git(
            &fx.path,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "topic",
                other.to_str().unwrap(),
                "HEAD",
            ],
        );
        Held {
            fx,
            id,
            ws,
            other,
            _tmp: tmp,
        }
    }

    fn write(dir: &Path, name: &str, message: &str, author: Option<&str>) -> String {
        let file = format!("f-{name}");
        fs::write(dir.join(&file), format!("{name}\n")).unwrap();
        git(dir, &["add", &file]);
        let mut args = vec!["commit", "-qm", message];
        let author = author.map(|a| format!("--author={a}"));
        args.extend(author.as_deref());
        git(dir, &args);
        git(dir, &["rev-parse", "HEAD"])
    }

    /// An own commit without a `Stw-Id` line.
    fn own(&self, name: &str) -> String {
        Self::write(&self.ws, name, &format!("own {name}"), None)
    }

    /// An own commit that has its line already.
    fn stamped(&self, name: &str) -> String {
        let message = format!("own {name}\n\nStw-Id: {}", self.id);
        Self::write(&self.ws, name, &message, None)
    }

    /// Commits of a colleague on `topic`, then taken into the change by a fast-forward.
    fn foreign(&self, names: &[&str], trailer: Option<&str>) -> Vec<String> {
        let head = git(&self.ws, &["rev-parse", "HEAD"]);
        git(&self.other, &["merge", "-q", "--ff-only", &head]);
        let out = names
            .iter()
            .map(|name| {
                let mut message = format!("foreign {name}");
                if let Some(id) = trailer {
                    message.push_str(&format!("\n\nStw-Id: {id}"));
                }
                Self::write(
                    &self.other,
                    name,
                    &message,
                    Some("Col League <col@example.com>"),
                )
            })
            .collect();
        git(&self.ws, &["merge", "-q", "--ff-only", "topic"]);
        out
    }

    /// Everything a refused command must leave as it was.
    fn state(&self) -> [String; 4] {
        [
            git(&self.ws, &["rev-parse", "HEAD"]),
            git(&self.ws, &["status", "--porcelain"]),
            git(
                &self.fx.path,
                &[
                    "for-each-ref",
                    "--format=%(refname) %(objectname)",
                    "refs/heads",
                    "refs/remotes",
                    "refs/stw/backup",
                    "refs/stw/changes",
                    "refs/stw/review",
                ],
            ),
            git(&self.fx.path, &["worktree", "list", "--porcelain"]),
        ]
    }

    fn head_ref(&self) -> String {
        reference(&self.fx, &self.id, "head")
    }
}

fn stw(dir: &Path, args: &[&str]) -> Output {
    assert!(dir.is_absolute(), "unconfined");
    Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(dir)
        .env("STW_AGENT", "author-1")
        .stdin(Stdio::null())
        .args(args)
        .arg("--json")
        .output()
        .unwrap()
}

/// The error code of a refused command, of `change` and of `review`.
fn refused(dir: &Path, args: &[&str]) -> (String, String) {
    let out = stw(dir, args);
    assert_eq!(out.status.code(), Some(2), "{args:?}: {out:?}");
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let error = if doc["error"].is_object() {
        &doc["error"]
    } else {
        &doc
    };
    let text = |key: &str| error[key].as_str().unwrap_or_default().to_string();
    (text("code"), text("message"))
}

/// The shapes of a line in which `save` would have to write a commit anew above one of another branch.
const SHAPES: [&str; 6] = [
    "middle",
    "top",
    "several",
    "remote-tracking",
    "foreign-stw-id",
    "below-a-stamped",
];

/// The shapes in which the commit of another branch is not touched.
const ALLOWED: [&str; 2] = ["bottom", "missing-only-above"];

/// The line of `shape` and the commits of others that the refusal names first.
fn shaped(shape: &str) -> (Held, Vec<String>) {
    let held = Held::new();
    let named = match shape {
        "middle" => {
            held.own("a");
            let x = held.foreign(&["x"], None);
            held.own("b");
            x
        }
        "top" => {
            held.own("a");
            held.foreign(&["x"], None)
        }
        "several" => {
            held.own("a");
            held.foreign(&["x"], None);
            held.own("b");
            let z = held.foreign(&["y", "z"], None);
            held.own("c");
            z
        }
        "remote-tracking" => {
            held.own("a");
            let x = held.foreign(&["x"], None);
            held.own("b");
            git(
                &held.fx.path,
                &["update-ref", "refs/remotes/origin/topic", &x[0]],
            );
            git(
                &held.fx.path,
                &[
                    "worktree",
                    "remove",
                    "--force",
                    held.other.to_str().unwrap(),
                ],
            );
            git(&held.fx.path, &["branch", "-qD", "topic"]);
            x
        }
        "foreign-stw-id" => {
            held.own("a");
            let x = held.foreign(&["x"], Some("ZZZZZZZZZZZZZ"));
            held.own("b");
            x
        }
        // stamped, unstamped, the other one, stamped
        "below-a-stamped" => {
            held.stamped("s");
            held.own("a");
            let x = held.foreign(&["x"], None);
            held.stamped("b");
            x
        }
        // the two shapes that `save` allows: every commit without the line lies above the other one
        "bottom" => {
            let x = held.foreign(&["x"], None);
            held.own("a");
            held.own("b");
            x
        }
        "missing-only-above" => {
            held.stamped("s");
            let x = held.foreign(&["x"], None);
            held.stamped("a");
            held.own("b");
            x
        }
        other => panic!("{other}"),
    };
    (held, named)
}

#[test]
fn a_local_master_beside_main_does_not_hide_own_unstamped_work() {
    let held = Held::new();
    let own = held.own("master-tip");
    git(&held.ws, &["branch", "master", &own]);
    change(&held.ws, &["save", &held.id], 0);
    let message = git(&held.ws, &["log", "-1", "--format=%B"]);
    assert!(
        message.ends_with(&format!("Stw-Id: {}", held.id)),
        "{message}"
    );
    assert_eq!(git(&held.ws, &["rev-parse", "master"]), own);
}

#[test]
fn an_empty_change_based_on_own_unstamped_work_does_not_hide_it() {
    let held = Held::new();
    let own = held.own("child-base");
    change(
        &held.fx.path,
        &["start", "--name", "child", "--base", &own],
        0,
    );
    change(&held.ws, &["save", &held.id], 0);
    let message = git(&held.ws, &["log", "-1", "--format=%B"]);
    assert!(
        message.ends_with(&format!("Stw-Id: {}", held.id)),
        "{message}"
    );
}

#[test]
fn save_and_its_dry_run_refuse_every_shape_and_write_nothing() {
    for shape in SHAPES {
        let (held, named) = shaped(shape);
        let before = held.state();
        for args in [
            vec!["change", "save", &held.id],
            vec!["change", "save", &held.id, "--dry-run"],
        ] {
            let (code, message) = refused(&held.fx.path, &args);
            assert_eq!(code, HELD, "{shape} {args:?}: {message}");
            for commit in &named {
                assert!(message.contains(&commit[..7]), "{shape}: {message}");
            }
            assert!(
                message.contains("Col League <col@example.com>"),
                "{shape}: {message}"
            );
            assert!(message.contains("topic"), "{shape}: {message}");
            assert!(message.contains("foreign "), "{shape}: {message}");
            assert!(
                message.contains("git rebase --no-update-refs --onto "),
                "{shape}: {message}"
            );
            assert!(!message.contains("--base"), "{shape}: {message}");
            assert_eq!(held.state(), before, "{shape} {args:?}");
        }
    }
}

#[test]
fn the_auto_save_passes_the_refusal_on_to_land_review_start_rebase_prepare_and_publish() {
    for shape in SHAPES {
        let (held, _) = shaped(shape);
        let target = git(&held.fx.path, &["rev-parse", "main"]);
        let saved = held.head_ref();
        let before = held.state();
        let id = held.id.as_str();
        for args in [
            vec!["change", "land", id],
            vec!["change", "land", id, "--dry-run"],
            vec!["review", "start", id, "--reviewer", "rev-1"],
            vec!["change", "rebase", id],
            vec!["change", "rebase", id, "--dry-run"],
            vec!["change", "publish", id, "--branch", "x", "--dry-run"],
            vec![
                "change",
                "prepare",
                id,
                "--into",
                "refs/heads/main",
                "--expect-head",
                &saved,
                "--expect-target",
                &target,
            ],
            vec!["change", "publish", id, "--branch", "x"],
        ] {
            let (code, message) = refused(&held.fx.path, &args);
            assert_eq!(code, HELD, "{shape} {args:?}: {message}");
            assert_eq!(held.state(), before, "{shape} {args:?}");
        }
    }
}

/// The loss this guards against: `land` saved first, which left the commit out, and moved main.
#[test]
fn land_with_a_commit_of_another_branch_between_own_ones_changes_nothing() {
    let (held, x) = shaped("middle");
    let main = git(&held.fx.path, &["rev-parse", "main"]);
    let head = git(&held.ws, &["rev-parse", "HEAD"]);
    let (code, _) = refused(&held.fx.path, &["change", "land", &held.id]);
    assert_eq!(code, HELD);
    assert_eq!(git(&held.fx.path, &["rev-parse", "main"]), main);
    assert_eq!(git(&held.ws, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(&held.fx.path, &["rev-parse", "topic"]), x[0]);
    assert!(held.ws.join("f-b").is_file());
}

/// Every command the refusal names between backticks that starts with `start`.
fn advised(message: &str, start: &str) -> Vec<String> {
    let commands = message.split('`').skip(1).step_by(2);
    commands
        .filter(|c| c.starts_with(start))
        .map(str::to_string)
        .collect()
}

/// Save, running the advised command that starts with `start` after each refusal; the number of runs.
fn follow(held: &Held, shape: &str, start: &str) -> usize {
    for round in 0..4 {
        let out = stw(&held.fx.path, &["change", "save", &held.id]);
        if out.status.success() {
            return round;
        }
        let (_, message) = refused(&held.fx.path, &["change", "save", &held.id]);
        let commands = advised(&message, start);
        assert_eq!(commands.len(), 1, "{shape}: {message}");
        let done = Command::new("sh")
            .current_dir(&held.ws)
            .env("GIT_COMMITTER_NAME", "T")
            .env("GIT_COMMITTER_EMAIL", "t@example.com")
            .args(["-c", &commands[0]])
            .output()
            .unwrap();
        assert!(done.status.success(), "{shape}: {}: {done:?}", commands[0]);
    }
    panic!("{shape}: the save still refuses");
}

fn subjects(held: &Held) -> Vec<String> {
    let log = git(&held.ws, &["log", "--format=%an %s", "main..HEAD"]);
    log.lines().map(str::to_string).collect()
}

fn branches(held: &Held) -> String {
    git(
        &held.fx.path,
        &["for-each-ref", "refs/heads/topic", "refs/remotes"],
    )
}

#[test]
fn the_advised_line_keeps_every_commit_and_makes_it_the_changes() {
    for shape in SHAPES {
        let (held, _) = shaped(shape);
        let (before, others) = (subjects(&held), branches(&held));
        let next = {
            let out = stw(&held.fx.path, &["change", "save", &held.id]);
            let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
            doc.to_string()
        };
        assert!(next.contains("ifexists=replace"), "{shape}: {next}");
        assert_eq!(
            follow(&held, shape, "git rebase --no-update-refs --exec"),
            1,
            "{shape}"
        );
        assert_eq!(subjects(&held), before, "{shape}");
        let lines = git(
            &held.ws,
            &[
                "log",
                "--format=%(trailers:key=Stw-Id,valueonly,separator=%x2C)",
                "main..HEAD",
            ],
        );
        assert!(
            lines.lines().all(|line| line == held.id),
            "{shape}: {lines}"
        );
        assert_eq!(
            branches(&held),
            others,
            "{shape}: the branch keeps its commits"
        );
    }
}

#[test]
fn the_advised_onto_takes_only_the_other_commits_out() {
    for shape in SHAPES {
        let (held, _) = shaped(shape);
        let mut own = subjects(&held);
        own.retain(|line| line.starts_with("T own"));
        let others = branches(&held);
        follow(&held, shape, "git rebase --no-update-refs --onto");
        assert_eq!(subjects(&held), own, "{shape}");
        // nothing of the other commits is left in the work, so none was folded into an own commit
        let files = git(&held.ws, &["ls-tree", "--name-only", "HEAD"]);
        for name in ["f-x", "f-y", "f-z"] {
            assert!(!files.lines().any(|file| file == name), "{shape}: {files}");
        }
        assert_eq!(
            branches(&held),
            others,
            "{shape}: the branch keeps its commits"
        );
    }
}

/// Own commits a, b, c that are not saved; `rewrite` writes b and c anew, then a branch is put on the head.
fn rewritten_then_bookmarked(rewrite: impl Fn(&Held)) {
    let held = Held::new();
    for name in ["a", "b", "c"] {
        held.own(name);
    }
    let old = git(&held.ws, &["rev-parse", "HEAD~1"]);
    rewrite(&held);
    assert_ne!(git(&held.ws, &["rev-parse", "HEAD~1"]), old);
    git(&held.ws, &["branch", "backup"]);
    change(&held.fx.path, &["save", &held.id], 0);
    assert_eq!(subjects(&held), ["T own c", "T own b", "T own a"]);
}

#[test]
fn a_branch_on_commits_that_absorb_wrote_leaves_them_the_changes() {
    rewritten_then_bookmarked(|held| {
        fs::write(held.ws.join("f-b"), "fixed\n").unwrap();
        git(&held.ws, &["add", "f-b"]);
        let plan = change(&held.ws, &["absorb"], 0);
        let sum = plan["plan_sum"]
            .as_str()
            .unwrap_or_else(|| panic!("{plan}"));
        change(&held.ws, &["absorb", "--apply", "--plan-sum", sum], 0);
    });
}

/// By hand git logs every commit it writes, with either backend.
#[test]
fn a_branch_on_commits_that_git_rebase_wrote_leaves_them_the_changes() {
    for backend in ["--merge", "--apply"] {
        rewritten_then_bookmarked(|held| {
            // another committer time, so that the commits are written anew within the same second
            let done = Command::new("git")
                .current_dir(&held.ws)
                .env("GIT_COMMITTER_NAME", "T")
                .env("GIT_COMMITTER_EMAIL", "t@example.com")
                .env("GIT_COMMITTER_DATE", "2001-01-01T00:00:00Z")
                .args(["rebase", "-q", backend, "--force-rebase", "main"])
                .output()
                .unwrap();
            assert!(done.status.success(), "{backend}: {done:?}");
        });
    }
}

#[test]
fn review_start_passes_on_the_refusal_of_an_earlier_head() {
    let held = Held::new();
    held.own("a");
    change(&held.fx.path, &["save", &held.id], 0);
    let first = git(&held.ws, &["rev-parse", "HEAD"]);
    let message = format!("own a, again\n\nStw-Id: {}", held.id);
    git(&held.ws, &["commit", "-q", "--amend", "-m", &message]);
    change(&held.fx.path, &["save", &held.id], 0);
    git(&held.ws, &["reset", "-q", "--hard", &first]);
    let before = held.state();
    let (code, message) = refused(
        &held.fx.path,
        &["review", "start", &held.id, "--reviewer", "rev-1"],
    );
    assert_eq!(code, "head-seen-before", "{message}");
    assert_eq!(held.state(), before);
}

#[test]
fn landing_the_branch_first_lets_the_save_go_through_and_keeps_the_commit() {
    let (held, x) = shaped("middle");
    git(&held.fx.path, &["merge", "-q", "--ff-only", "topic"]);
    change(&held.fx.path, &["save", &held.id], 0);
    let line = git(&held.ws, &["log", "--format=%s", "main..HEAD"]);
    assert_eq!(line, "own b");
    assert_eq!(git(&held.fx.path, &["rev-parse", "main"]), x[0]);
}

#[test]
fn a_commit_below_every_missing_line_stays_as_it_is() {
    for shape in ALLOWED {
        for command in ["save", "dry-run", "land", "review", "rebase"] {
            let (held, x) = shaped(shape);
            let id = held.id.as_str();
            let args = match command {
                "save" => vec!["change", "save", id],
                "dry-run" => vec!["change", "save", id, "--dry-run"],
                "land" => vec!["change", "land", id],
                "review" => vec!["review", "start", id, "--reviewer", "rev-1"],
                _ => vec!["change", "rebase", id],
            };
            let out = stw(&held.fx.path, &args);
            assert!(out.status.success(), "{shape} {command}: {out:?}");
            let tip = match command {
                "land" => "main".to_string(),
                "dry-run" => git(&held.ws, &["rev-parse", "HEAD"]),
                _ => held.head_ref(),
            };
            let line = git(&held.fx.path, &["log", "--format=%H %s", &tip]);
            assert!(
                line.contains(&format!("{} foreign x", x[0])),
                "{shape} {command}: {line}"
            );
        }
    }
}

#[test]
fn without_a_branch_that_holds_it_the_commit_is_stamped_with_its_author() {
    let (held, _) = shaped("middle");
    git(
        &held.fx.path,
        &[
            "worktree",
            "remove",
            "--force",
            held.other.to_str().unwrap(),
        ],
    );
    git(&held.fx.path, &["branch", "-qD", "topic"]);
    change(&held.fx.path, &["save", &held.id], 0);
    let line = git(&held.ws, &["log", "--format=%an %s", "main..HEAD"]);
    assert_eq!(line, "T own b\nCol League foreign x\nT own a");
}

#[test]
fn review_start_passes_on_every_refusal_of_the_save() {
    let held = Held::new();
    held.own("a");
    change(&held.fx.path, &["save", &held.id], 0);
    Held::write(&held.ws, "b", "own b\n\nStw-Id: ZZZZZZZZZZZZZ", None);
    let before = held.state();
    let (code, message) = refused(
        &held.fx.path,
        &["review", "start", &held.id, "--reviewer", "rev-1"],
    );
    assert_eq!(code, "invalid-change-trailer", "{message}");
    assert_eq!(held.state(), before);
    // `land` keeps its own answer for it
    let (code, message) = refused(&held.fx.path, &["change", "land", &held.id]);
    assert_eq!(code, "foreign-change-trailer", "{message}");
}

#[test]
fn change_commit_succeeds_in_such_a_line_and_only_the_save_refuses() {
    let (held, _) = shaped("top");
    fs::write(held.ws.join("c"), "c\n").unwrap();
    git(&held.ws, &["add", "-N", "c"]);
    let out = stw(&held.ws, &["change", "commit", &held.id, "-m", "own c"]);
    assert!(out.status.success(), "{out:?}");
    let (code, message) = refused(&held.fx.path, &["change", "save", &held.id]);
    assert_eq!(code, HELD, "{message}");
}

/// An empty commit of the change does not stop the advised commands, and the `^` in them is quoted.
#[test]
fn the_advised_commands_take_empty_commits_and_quote_the_parent() {
    let (held, x) = shaped("middle");
    git(
        &held.ws,
        &["commit", "-q", "--allow-empty", "-m", "own empty"],
    );
    let (_, message) = refused(&held.fx.path, &["change", "save", &held.id]);
    assert_eq!(
        message.matches(&format!("'{}^'", x[0])).count(),
        2,
        "{message}"
    );
    let before = subjects(&held);
    assert_eq!(
        follow(&held, "empty", "git rebase --no-update-refs --exec"),
        1
    );
    assert_eq!(subjects(&held), before);
}

/// A reflog entry of a fold whose old head is gone says nothing about the commits below its new head.
#[test]
fn a_fold_whose_old_head_is_gone_does_not_make_the_line_own() {
    let (held, _) = shaped("middle");
    let admin = git(&held.ws, &["rev-parse", "--absolute-git-dir"]);
    let head = git(&held.ws, &["rev-parse", "HEAD"]);
    let log = Path::new(&admin).join("logs/HEAD");
    let gone = "1".repeat(head.len());
    let mut entries = fs::read_to_string(&log).unwrap();
    entries.push_str(&format!(
        "{gone} {head} T <t@example.com> 0 +0000\tabsorb: gone\n"
    ));
    fs::write(&log, entries).unwrap();
    let (code, message) = refused(&held.fx.path, &["change", "save", &held.id]);
    assert_eq!(code, HELD, "{message}");
}
