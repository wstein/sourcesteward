#[path = "common/isolate.rs"]
mod isolate;
use std::path::{Path, PathBuf};
use std::process::Command;
use stw::error::Error;
use stw::landing::{land_with, Approval, Options, Outcome, Request};

struct Repo(PathBuf, tempfile::TempDir);

/// A finished Task: its ID, its checkout and the head of its Records.
struct Done {
    id: String,
    head: String,
    worktree: PathBuf,
}

fn git_in(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "{args:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap().trim().into()
}

impl Repo {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let r = Self(temp.path().canonicalize().unwrap().join("repo"), temp);
        std::fs::create_dir(&r.0).unwrap();
        r.git(&["init", "-b", "main"]);
        r.git(&["config", "user.name", "Example"]);
        r.git(&["config", "user.email", "example@example.test"]);
        r.git(&["commit", "--allow-empty", "-m", "first"]);
        r.run(&r.0, &["init"]);
        r
    }

    fn git(&self, args: &[&str]) -> String {
        git_in(&self.0, args)
    }

    fn cmd(&self, dir: &Path, args: &[&str]) -> std::process::Output {
        Command::new(env!("CARGO_BIN_EXE_stw"))
            .current_dir(dir)
            .env("STW_ACTOR", "author")
            .args(args)
            .output()
            .unwrap()
    }

    fn run(&self, dir: &Path, args: &[&str]) -> String {
        let out = self.cmd(dir, args);
        assert!(out.status.success(), "{args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap().trim().into()
    }

    fn start(&self, title: &str) -> (String, PathBuf) {
        let id = self.run(&self.0, &["task", "create", title]);
        let started = self.run(&self.0, &["task", "start", &id, "--json"]);
        let started: serde_json::Value = serde_json::from_str(&started).unwrap();
        (id, started["worktree"].as_str().unwrap().into())
    }

    fn commit(&self, dir: &Path, file: &str) -> String {
        std::fs::write(dir.join(file), file).unwrap();
        git_in(dir, &["add", file]);
        self.run(dir, &["commit", "-m", file]);
        git_in(dir, &["rev-parse", "HEAD"])
    }

    fn done(&self, file: &str) -> Done {
        let (id, worktree) = self.start(file);
        let head = self.commit(&worktree, file);
        self.run(&worktree, &["task", "finish", "--save"]);
        Done { id, head, worktree }
    }

    fn land(&self, id: &str, options: &Options) -> Result<Outcome, Error> {
        land_with(&self.0, "lander", id, options, &approved)
    }

    fn preview(&self, id: &str) -> Result<Outcome, Error> {
        let options = Options {
            dry_run: true,
            ..Options::default()
        };
        self.land(id, &options)
    }

    fn state(&self) -> String {
        self.git(&["rev-parse", "refs/stw/v2/state"])
    }

    fn main(&self) -> String {
        self.git(&["rev-parse", "main"])
    }
}

fn approved(request: &Request) -> Result<Approval, String> {
    Ok(Approval {
        votes: vec![format!("test-{}-{}", request.task, request.revision)],
        review: None,
    })
}

fn refusal(result: Result<Outcome, Error>) -> String {
    result.expect_err("expected a refusal").to_string()
}

#[test]
fn a_preview_names_the_saved_revision_and_writes_nothing() {
    let r = Repo::new();
    let base = r.main();
    let done = r.done("one");
    let state = r.state();
    let outcome = r.preview(&done.id).unwrap();
    assert_eq!(
        (outcome.old.as_str(), outcome.new.as_str()),
        (base.as_str(), done.head.as_str())
    );
    assert_eq!(outcome.records, [done.head.clone()]);
    assert_eq!(outcome.revision, 1);
    assert_eq!(outcome.branch, "refs/heads/main");
    assert_eq!((r.main(), r.state()), (base, state));
}

#[test]
fn only_a_finished_and_saved_task_can_land() {
    let r = Repo::new();
    let (active, worktree) = r.start("active");
    r.commit(&worktree, "active");
    assert!(refusal(r.preview(&active)).contains("is not finished"));
    r.run(&worktree, &["task", "finish"]);
    assert!(refusal(r.preview(&active)).contains("is not saved; run stw task save"));
    r.run(&r.0, &["task", "save", &active]);
    r.preview(&active).unwrap();

    let (empty, worktree) = r.start("empty");
    r.run(&worktree, &["task", "finish", "--no-change"]);
    assert!(refusal(r.preview(&empty)).contains("nothing to land"));
    let planned = r.run(&r.0, &["task", "create", "planned"]);
    assert!(refusal(r.preview(&planned)).contains("is not finished"));
    assert!(refusal(r.preview("HHHHHHHHHHHHHHHHHHHHH")).contains("no Task"));
    assert!(refusal(land_with(
        &r.0,
        "unknown",
        &active,
        &Options::default(),
        &approved
    ))
    .contains("set STW_ACTOR"));
}

#[test]
fn a_moved_stream_makes_the_base_out_of_date() {
    let r = Repo::new();
    let done = r.done("one");
    r.git(&["commit", "--allow-empty", "-m", "other"]);
    let message = refusal(r.preview(&done.id));
    assert!(
        message.contains("out of date") && message.contains("stw task finish --save"),
        "{message}"
    );
    r.git(&["reset", "--hard", &done.head]);
    let message = refusal(r.preview(&done.id));
    assert!(
        message.contains("already on") && message.contains("no landing is recorded"),
        "{message}"
    );
}

#[test]
fn local_work_in_the_way_stops_the_preview() {
    let r = Repo::new();
    let done = r.done("one");
    std::fs::write(r.0.join("one"), "local").unwrap();
    let message = refusal(r.preview(&done.id));
    assert!(message.contains("cannot follow the Stream"), "{message}");
}

#[test]
fn without_an_approval_nothing_lands() {
    let r = Repo::new();
    let done = r.done("one");
    let deny = |request: &Request| -> Result<Approval, String> {
        assert_eq!(
            (request.revision, request.head.as_str()),
            (1, done.head.as_str())
        );
        Err("not approved".into())
    };
    for dry_run in [true, false] {
        let options = Options {
            dry_run,
            ..Options::default()
        };
        let message = refusal(land_with(&r.0, "lander", &done.id, &options, &deny));
        assert!(message.contains("not approved"), "{message}");
    }
}

#[test]
fn the_stream_takes_the_records_themselves_and_its_checkout_follows() {
    let r = Repo::new();
    let (id, worktree) = r.start("two Records");
    let first = r.commit(&worktree, "first");
    let second = r.commit(&worktree, "second");
    r.run(&worktree, &["task", "finish", "--save"]);
    let outcome = r.land(&id, &Options::default()).unwrap();
    assert_eq!(outcome.records, [first, second.clone()]);
    assert_eq!(r.main(), second);
    assert_eq!(
        std::fs::read_to_string(r.0.join("second")).unwrap(),
        "second"
    );
    assert_eq!(
        r.git(&["status", "--porcelain", "--untracked-files=no"]),
        ""
    );
}

#[test]
fn a_stream_without_a_checkout_moves_too() {
    let r = Repo::new();
    let done = r.done("one");
    r.git(&["checkout", "--detach"]);
    r.land(&done.id, &Options::default()).unwrap();
    assert_eq!(r.main(), done.head);
    assert!(!r.0.join("one").exists());
}

#[test]
fn of_two_landings_on_the_same_base_one_wins() {
    for detached in [false, true] {
        let r = Repo::new();
        let both = [r.done("one"), r.done("two")];
        if detached {
            r.git(&["checkout", "--detach"]);
        }
        // Both have passed every condition before either moves the Stream.
        let checked = std::sync::Barrier::new(2);
        let results: Vec<_> = std::thread::scope(|scope| {
            let threads: Vec<_> = both
                .iter()
                .map(|done| {
                    let (dir, checked) = (&r.0, &checked);
                    scope.spawn(move || {
                        let first = std::sync::atomic::AtomicBool::new(true);
                        let approve = |request: &Request| {
                            if first.swap(false, std::sync::atomic::Ordering::SeqCst) {
                                checked.wait();
                            }
                            approved(request)
                        };
                        land_with(dir, "lander", &done.id, &Options::default(), &approve)
                    })
                })
                .collect();
            threads.into_iter().map(|t| t.join().unwrap()).collect()
        });
        let winner = results.iter().position(Result::is_ok).expect("one lands");
        assert_eq!(r.main(), both[winner].head, "{results:?}");
        let loser = &results[1 - winner];
        assert!(
            loser
                .as_ref()
                .is_err_and(|e| e.to_string().contains("nothing was landed")),
            "{loser:?}"
        );
    }
}

#[test]
fn a_landed_task_keeps_its_evidence_in_the_state() {
    let r = Repo::new();
    let base = r.main();
    let done = r.done("one");
    r.land(&done.id, &Options::default()).unwrap();
    let shown = r.run(&r.0, &["task", "show", &done.id, "--json"]);
    assert!(shown.contains("\"landed\""), "{shown}");
    let record = r.git(&[
        "show",
        &format!("refs/stw/v2/state:landing/{}.json", done.id),
    ]);
    let record: serde_json::Value = serde_json::from_str(&record).unwrap();
    assert_eq!(record["actor"], "lander");
    assert_eq!(record["old"], base.as_str());
    assert_eq!(record["new"], done.head.as_str());
    assert_eq!(record["votes"][0], format!("test-{}-1", done.id));
    assert!(refusal(r.land(&done.id, &Options::default())).contains("already landed"));
    assert!(refusal(r.preview(&done.id)).contains("already landed"));
}

#[test]
fn a_refused_landing_leaves_no_record_behind() {
    let r = Repo::new();
    let done = r.done("one");
    let first = std::sync::atomic::AtomicBool::new(true);
    // The Stream moves after the conditions were read.
    let approve = |request: &Request| {
        if first.swap(false, std::sync::atomic::Ordering::SeqCst) {
            r.git(&["commit", "--allow-empty", "-m", "other"]);
        }
        approved(request)
    };
    let message = refusal(land_with(
        &r.0,
        "lander",
        &done.id,
        &Options::default(),
        &approve,
    ));
    assert!(message.contains("nothing was landed"), "{message}");
    let tree = r.git(&["ls-tree", "-r", "--name-only", "refs/stw/v2/state"]);
    assert!(!tree.contains("landing/"), "{tree}");
}

const REVIEWS: &str = "refs/stw/v2/private-review";

/// An approval read from the review ref of the Task, as it is now.
fn approved_at(dir: &Path, request: &Request) -> Result<Approval, String> {
    let name = format!("{REVIEWS}/{}", request.task);
    let tip = Command::new("git")
        .current_dir(dir)
        .args(["rev-parse", "--verify", "--quiet", &name])
        .output()
        .unwrap();
    let tip = String::from_utf8(tip.stdout).unwrap().trim().to_owned();
    let mut approval = approved(request)?;
    approval.review = Some((name, (!tip.is_empty()).then_some(tip)));
    Ok(approval)
}

fn land_reviewed(r: &Repo, id: &str) -> Result<Outcome, Error> {
    let approve = |request: &Request| approved_at(&r.0, request);
    land_with(&r.0, "lander", id, &Options::default(), &approve)
}

/// Lands in a process of its own that is killed at a named step. Does nothing in a normal run.
#[test]
fn crash_child() {
    let Ok(target) = std::env::var("LAND_CHILD") else {
        return;
    };
    let (dir, id) = target.split_once('\n').unwrap();
    let approve = |request: &Request| approved_at(Path::new(dir), request);
    let checks = std::env::var("LAND_CHECK").unwrap_or_else(|_| "true".into());
    let options = match checks.as_str() {
        "" => Options::default(),
        check => checked(&[check]),
    };
    let result = land_with(Path::new(dir), "lander", id, &options, &approve);
    let said = result.map_or_else(|error| error.to_string(), |_| "landed".into());
    std::fs::write(Path::new(dir).join("../child.out"), said).unwrap();
}

fn killed_at(r: &Repo, id: &str, step: &str) {
    let status = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "crash_child"])
        .env("LAND_CHILD", format!("{}\n{id}", r.0.display()))
        .env("STW_UNDO_KILL_AT", step)
        .output()
        .unwrap()
        .status;
    assert!(!status.success(), "the child was not killed at {step}");
}

fn lock_of(r: &Repo, id: &str) -> PathBuf {
    r.0.join(".git").join(format!("{REVIEWS}/{id}.lock"))
}

#[test]
fn the_review_ref_may_be_missing_loose_or_packed() {
    for stored in ["missing", "loose", "packed"] {
        let r = Repo::new();
        let done = r.done("one");
        let name = format!("{REVIEWS}/{}", done.id);
        if stored != "missing" {
            r.git(&["update-ref", &name, &done.head]);
        }
        if stored == "packed" {
            r.git(&["pack-refs", "--all"]);
            assert!(!r.0.join(".git").join(&name).exists());
        }
        land_reviewed(&r, &done.id).unwrap();
        assert_eq!(r.main(), done.head, "{stored}");
        assert!(!lock_of(&r, &done.id).exists(), "{stored}");
    }
}

#[test]
fn a_review_that_moved_on_or_is_being_written_stops_the_landing() {
    let r = Repo::new();
    let base = r.main();
    let done = r.done("one");
    let name = format!("{REVIEWS}/{}", done.id);
    r.git(&["update-ref", &name, &base]);
    let approve = |request: &Request| {
        let approval = approved_at(&r.0, request);
        r.git(&["update-ref", &name, &done.head]);
        approval
    };
    let message = refusal(land_with(
        &r.0,
        "lander",
        &done.id,
        &Options::default(),
        &approve,
    ));
    assert!(message.contains("reviews of Task"), "{message}");
    assert!(!lock_of(&r, &done.id).exists());

    std::fs::write(lock_of(&r, &done.id), "another writer").unwrap();
    let message = refusal(land_reviewed(&r, &done.id));
    assert!(message.contains("are being written"), "{message}");
    assert_eq!(
        std::fs::read_to_string(lock_of(&r, &done.id)).unwrap(),
        "another writer"
    );
    assert_eq!(r.main(), base);
}

#[test]
fn a_killed_landing_releases_the_review_lock_it_left() {
    let r = Repo::new();
    let base = r.main();
    let done = r.done("one");
    killed_at(&r, &done.id, "land-review-held");
    assert!(lock_of(&r, &done.id).exists());
    let name = format!("{REVIEWS}/{}", done.id);
    let write = Command::new("git")
        .current_dir(&r.0)
        .args(["update-ref", &name, &base])
        .output()
        .unwrap();
    assert!(!write.status.success(), "the ref was not held");
    land_reviewed(&r, &done.id).unwrap();
    assert_eq!(r.main(), done.head);
    assert!(!lock_of(&r, &done.id).exists());
}

#[test]
fn an_open_landing_keeps_the_task_as_it_is() {
    let r = Repo::new();
    let done = r.done("one");
    killed_at(&r, &done.id, "land-review-held");
    for command in ["save", "start"] {
        let out = r.cmd(&r.0, &["task", command, &done.id]);
        let message = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(!out.status.success(), "{command}");
        assert!(
            message.contains("a landing of Task"),
            "{command}: {message}"
        );
    }
    // Landing again settles it; a refusal then leaves the Task free.
    let deny = |_: &Request| -> Result<Approval, String> { Err("withdrawn".into()) };
    let refused = land_with(&r.0, "lander", &done.id, &Options::default(), &deny);
    assert!(refusal(refused).contains("withdrawn"));
    r.run(&r.0, &["task", "save", &done.id]);
    land_reviewed(&r, &done.id).unwrap();
}

/// Lands again after a kill: the approval may be gone, what is on the Stream stays landed.
fn resumed(r: &Repo, id: &str) -> Outcome {
    let deny = |_: &Request| -> Result<Approval, String> { Err("withdrawn".into()) };
    land_with(&r.0, "lander", id, &Options::default(), &deny).unwrap()
}

#[test]
fn a_landing_killed_after_the_move_is_concluded_by_the_next_one() {
    for step in ["ff-after-ref", "land-after-move"] {
        let r = Repo::new();
        let done = r.done("one");
        killed_at(&r, &done.id, step);
        assert_eq!(r.main(), done.head, "{step}");
        assert_eq!(
            lock_of(&r, &done.id).exists(),
            step == "ff-after-ref",
            "{step}"
        );
        let preview = r.preview(&done.id).unwrap();
        assert!(preview.resumed, "{step}");
        let outcome = resumed(&r, &done.id);
        assert!(outcome.resumed && outcome.new == done.head, "{step}");
        assert!(!lock_of(&r, &done.id).exists(), "{step}");
        assert!(refusal(r.land(&done.id, &Options::default())).contains("already landed"));
        if step == "land-after-move" {
            assert!(outcome.warnings.is_empty(), "{:?}", outcome.warnings);
            continue;
        }
        // The kill came before the files: the checkout still shows the old state and is left alone.
        assert!(!r.0.join("one").exists());
        let warnings = outcome.warnings.join("\n");
        assert!(
            warnings.contains("differs from the landed Records in 'one'")
                && warnings.contains("restore --source=HEAD --staged --worktree -- 'one'"),
            "{warnings}"
        );
    }
}

fn checked(commands: &[&str]) -> Options {
    Options {
        checks: commands.iter().map(|c| c.to_string()).collect(),
        ..Options::default()
    }
}

fn worktrees(r: &Repo) -> usize {
    r.git(&["worktree", "list", "--porcelain"])
        .lines()
        .filter(|line| line.starts_with("worktree "))
        .count()
}

#[test]
fn required_checks_run_on_the_exact_commit_in_a_checkout_of_their_own() {
    let r = Repo::new();
    let done = r.done("one");
    // Local work of the caller is not part of the candidate.
    std::fs::write(r.0.join("local"), "local").unwrap();
    let before = worktrees(&r);
    let exact = format!("test \"$(git rev-parse HEAD)\" = {}", done.head);
    let commands = [exact.as_str(), "test -f one && ! test -e local"];
    let outcome = r.land(&done.id, &checked(&commands)).unwrap();
    assert_eq!(outcome.checks.len(), 2);
    assert_eq!(worktrees(&r), before);
    let record = r.git(&[
        "show",
        &format!("refs/stw/v2/state:landing/{}.json", done.id),
    ]);
    let record: serde_json::Value = serde_json::from_str(&record).unwrap();
    assert_eq!(record["checks"][1]["command"], commands[1]);
}

#[test]
fn a_check_that_fails_or_changes_the_candidate_lands_nothing() {
    let r = Repo::new();
    let base = r.main();
    let done = r.done("one");
    let before = worktrees(&r);
    for (command, why) in [
        ("exit 3", "ended with exit 3"),
        ("echo changed > one", "changed files"),
        ("touch new", "changed files"),
        ("git commit -q --allow-empty -m more", "moved HEAD"),
    ] {
        let error = r.land(&done.id, &checked(&["true", command])).unwrap_err();
        let message = error.to_string();
        assert!(message.contains(why), "{command}: {message}");
        assert_eq!(r.main(), base, "{command}");
        assert_eq!(worktrees(&r), before, "{command}");
    }
}

#[test]
fn what_the_checks_ran_on_must_still_hold_afterwards() {
    let r = Repo::new();
    let done = r.done("one");
    let main = r.0.display().to_string();
    let moved = format!("git -C '{main}' commit -q --allow-empty -m other");
    let message = refusal(r.land(&done.id, &checked(&[&moved])));
    assert!(message.contains("out of date"), "{message}");

    let r = Repo::new();
    let base = r.main();
    let done = r.done("one");
    let first = std::sync::atomic::AtomicBool::new(true);
    let approve = |request: &Request| {
        if first.swap(false, std::sync::atomic::Ordering::SeqCst) {
            approved(request)
        } else {
            Err("the vote was withdrawn".into())
        }
    };
    let refused = land_with(&r.0, "lander", &done.id, &checked(&["true"]), &approve);
    assert!(refusal(refused).contains("withdrawn"));
    assert_eq!(r.main(), base);
}

#[test]
fn a_preview_runs_no_check() {
    let r = Repo::new();
    let done = r.done("one");
    let mut options = checked(&["exit 1"]);
    options.dry_run = true;
    assert!(r.land(&done.id, &options).unwrap().checks.is_empty());
}

#[test]
fn the_checkout_of_a_killed_check_is_removed_by_the_next_landing() {
    let r = Repo::new();
    let done = r.done("one");
    let before = worktrees(&r);
    killed_at(&r, &done.id, "land-checking");
    assert_eq!(worktrees(&r), before + 1);
    r.land(&done.id, &checked(&["true"])).unwrap();
    assert_eq!(worktrees(&r), before);
}

#[test]
fn approval_gate_requires_clear_and_names_the_next_review() {
    let r = Repo::new();
    let base = r.main();
    let done = r.done("one");
    for command in [&["land"][..], &["task", "land"]] {
        let mut args = command.to_vec();
        args.extend([done.id.as_str(), "--check", "true"]);
        let out = r.cmd(&r.0, &args);
        let message = String::from_utf8_lossy(&out.stderr).into_owned();
        assert_eq!(out.status.code(), Some(2), "{message}");
        assert!(
            message.contains("has no effective approval: no CLEAR on"),
            "{message}"
        );
        assert!(
            message.contains("stw review start") && message.contains("stw review finish"),
            "{message}"
        );
        args.extend(["--dry-run", "--json"]);
        let out = r.cmd(&r.0, &args);
        let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(
            (&doc["command"], &doc["outcome"]),
            (&"task land".into(), &"refused".into()),
            "{doc}"
        );
    }
    assert_eq!(r.main(), base);
}

#[test]
fn the_command_concludes_an_interrupted_landing() {
    let r = Repo::new();
    let done = r.done("one");
    killed_at(&r, &done.id, "land-after-move");
    let out = r.cmd(&r.0, &["task", "land", &done.id, "--dry-run", "--json"]);
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        (&doc["outcome"], &doc["resumed"]),
        (&"would-land".into(), &true.into()),
        "{doc}"
    );
    let text = r.run(&r.0, &["task", "land", &done.id]);
    assert!(
        text.starts_with("concluded the interrupted landing of")
            && text.contains("checks: 1 passed"),
        "{text}"
    );
}

#[test]
fn a_missing_identity_is_named_before_anything_runs() {
    let r = Repo::new();
    let done = r.done("one");
    r.git(&["config", "--unset", "user.name"]);
    for result in [r.preview(&done.id), r.land(&done.id, &checked(&["false"]))] {
        let message = refusal(result);
        assert!(message.contains("configure Git user.name"), "{message}");
    }
}

#[test]
fn a_checkout_of_the_stream_whose_folder_is_gone_is_named() {
    let r = Repo::new();
    let done = r.done("one");
    r.git(&["checkout", "--detach"]);
    let other = r.1.path().join("other");
    r.git(&["worktree", "add", other.to_str().unwrap(), "main"]);
    std::fs::remove_dir_all(&other).unwrap();
    let message = refusal(r.preview(&done.id));
    assert!(message.contains("git worktree prune"), "{message}");
}

#[test]
fn a_rebase_or_bisect_of_the_stream_blocks_the_landing() {
    for (file, content) in [
        ("rebase-merge/head-name", "refs/heads/main\n"),
        ("rebase-apply/head-name", "refs/heads/main\n"),
        ("BISECT_START", "main\n"),
    ] {
        let r = Repo::new();
        let done = r.done("one");
        r.git(&["checkout", "--detach"]);
        let path = r.0.join(".git").join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
        let message = refusal(r.preview(&done.id));
        assert!(message.contains("rebase or bisect"), "{file}: {message}");
    }
}

#[test]
fn a_move_that_was_taken_back_lands_nothing_and_frees_the_task() {
    let r = Repo::new();
    let base = r.main();
    let done = r.done("one");
    r.git(&["config", "filter.bad.smudge", "false"]);
    r.git(&["config", "filter.bad.required", "true"]);
    let approve = |request: &Request| {
        std::fs::write(r.0.join(".git/info/attributes"), "one filter=bad\n").unwrap();
        approved(request)
    };
    let options = Options::default();
    let message = refusal(land_with(&r.0, "lander", &done.id, &options, &approve));
    assert!(message.contains("nothing was landed"), "{message}");
    assert_eq!(r.main(), base);
    r.run(&r.0, &["task", "save", &done.id]);
}

#[test]
fn a_task_changed_between_the_conditions_and_the_record_is_not_landed() {
    let r = Repo::new();
    let base = r.main();
    let done = r.done("one");
    let approve = |request: &Request| {
        r.run(&done.worktree, &["task", "reopen", &request.task]);
        approved(request)
    };
    let options = Options::default();
    let message = refusal(land_with(&r.0, "lander", &done.id, &options, &approve));
    assert!(message.contains("changed while landing"), "{message}");
    assert_eq!(r.main(), base);
}

#[test]
fn a_foreign_review_lock_stays_also_when_a_landing_is_open() {
    let r = Repo::new();
    let done = r.done("one");
    killed_at(&r, &done.id, "land-review-held");
    std::fs::write(lock_of(&r, &done.id), "someone else\n").unwrap();
    let message = refusal(land_reviewed(&r, &done.id));
    assert!(message.contains("are being written"), "{message}");
    assert_eq!(
        std::fs::read_to_string(lock_of(&r, &done.id)).unwrap(),
        "someone else\n"
    );
}

/// Land in a process of its own, which may take signals, and return what it said.
fn land_in_child(r: &Repo, id: &str, check: &str) -> String {
    let status = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "crash_child"])
        .env("LAND_CHILD", format!("{}\n{id}", r.0.display()))
        .env("LAND_CHECK", check)
        .output()
        .unwrap()
        .status;
    assert!(status.success(), "{status:?}");
    std::fs::read_to_string(r.0.join("../child.out")).unwrap()
}

#[test]
fn an_interrupt_ends_the_check_and_leaves_no_checkout() {
    let r = Repo::new();
    let base = r.main();
    let done = r.done("one");
    let before = worktrees(&r);
    let said = land_in_child(&r, &done.id, "kill -INT $PPID; sleep 1");
    assert!(said.contains("the check was interrupted"), "{said}");
    assert_eq!((r.main(), worktrees(&r)), (base, before));
}

#[test]
fn a_landing_without_checks_removes_what_a_killed_check_left() {
    let r = Repo::new();
    let done = r.done("one");
    let before = worktrees(&r);
    killed_at(&r, &done.id, "land-checking");
    assert_ne!(worktrees(&r), before);
    r.land(&done.id, &Options::default()).unwrap();
    assert_eq!(worktrees(&r), before);
}

#[test]
fn the_checkout_of_a_check_is_for_its_user_only() {
    let r = Repo::new();
    let done = r.done("one");
    let check = "test \"$(ls -ld . | cut -c1-10)\" = drwx------";
    r.land(&done.id, &checked(&[check])).unwrap();
}

#[test]
fn a_new_revision_saved_while_a_check_runs_stops_the_landing() {
    let r = Repo::new();
    let base = r.main();
    let done = r.done("one");
    let stw = env!("CARGO_BIN_EXE_stw");
    let check = format!(
        "cd '{}' && export STW_ACTOR=author && '{stw}' task reopen {} && '{stw}' task finish --save",
        done.worktree.display(),
        done.id
    );
    let message = refusal(r.land(&done.id, &checked(&[&check])));
    assert!(
        message.contains("changed while the checks ran"),
        "{message}"
    );
    assert_eq!(r.main(), base);
}

#[test]
fn a_concluded_landing_says_that_no_check_was_run() {
    let r = Repo::new();
    let done = r.done("one");
    let status = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "crash_child"])
        .env("LAND_CHILD", format!("{}\n{}", r.0.display(), done.id))
        .env("LAND_CHECK", "")
        .env("STW_UNDO_KILL_AT", "land-after-move")
        .output()
        .unwrap()
        .status;
    assert!(!status.success());
    let said = r.run(&r.0, &["task", "land", &done.id]);
    assert!(said.contains("checks: no check was run"), "{said}");
}

#[test]
fn a_task_with_an_open_landing_is_not_reopened() {
    let r = Repo::new();
    let done = r.done("one");
    killed_at(&r, &done.id, "land-review-held");
    let refused = r.cmd(&done.worktree, &["task", "reopen", &done.id]);
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("a landing of Task"), "{refused:?}");
}

#[test]
fn a_stream_that_cannot_be_read_keeps_the_open_landing() {
    let r = Repo::new();
    let done = r.done("one");
    killed_at(&r, &done.id, "land-review-held");
    let base = r.main();
    r.git(&["checkout", "--detach"]);
    r.git(&["update-ref", "-d", "refs/heads/main"]);
    let record = format!("refs/stw/v2/state:landing/{}.json", done.id);
    for result in [r.preview(&done.id), r.land(&done.id, &Options::default())] {
        let message = refusal(result);
        assert!(message.contains("it is unknown whether"), "{message}");
        r.git(&["cat-file", "-e", &record]);
    }
    r.git(&["update-ref", "refs/heads/main", &base]);
    r.git(&["checkout", "main"]);
    land_reviewed(&r, &done.id).unwrap();
    assert_eq!(r.main(), done.head);
}

#[test]
fn a_reopen_preview_names_the_open_landing_like_the_reopen() {
    for step in ["land-review-held", "land-after-move"] {
        let r = Repo::new();
        let done = r.done("one");
        killed_at(&r, &done.id, step);
        for args in [&["--dry-run"][..], &[]] {
            let command = [&["task", "reopen", &done.id][..], args].concat();
            let refused = r.cmd(&done.worktree, &command);
            let stderr = String::from_utf8_lossy(&refused.stderr);
            assert!(!refused.status.success(), "{step} {args:?}: {refused:?}");
            let next = format!("run stw task land {}", done.id);
            assert!(stderr.contains(&next), "{step} {args:?}: {stderr}");
        }
    }
}

impl Repo {
    /// A bare repository beside this one as `origin`, with `main` mapped to it.
    fn with_remote() -> (Self, PathBuf) {
        let r = Self::new();
        let bare = r.1.path().canonicalize().unwrap().join("origin.git");
        git_in(
            &r.0,
            &["init", "--bare", "-b", "main", bare.to_str().unwrap()],
        );
        r.git(&["remote", "add", "origin", bare.to_str().unwrap()]);
        r.git(&["push", "-u", "origin", "main"]);
        (r, bare)
    }

    /// Someone else adds a commit on the remote.
    fn overtake(&self, bare: &Path) -> String {
        let other = self.1.path().join("other");
        git_in(
            self.1.path(),
            &["clone", bare.to_str().unwrap(), other.to_str().unwrap()],
        );
        let who = [
            "-c",
            "user.name=Other",
            "-c",
            "user.email=other@example.test",
        ];
        git_in(
            &other,
            &[&who[..], &["commit", "--allow-empty", "-m", "theirs"]].concat(),
        );
        git_in(&other, &["push", "origin", "main"]);
        git_in(&other, &["rev-parse", "HEAD"])
    }
}

fn hook(bare: &Path, name: &str, script: &str) {
    use std::os::unix::fs::PermissionsExt;
    let path = bare.join("hooks").join(name);
    std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
    std::fs::set_permissions(&path, PermissionsExt::from_mode(0o755)).unwrap();
}

fn tip_of(bare: &Path) -> String {
    git_in(bare, &["rev-parse", "main"])
}

/// A refusal leaves the Task as it was: finished, not landing, and both Streams where they were.
fn untouched(r: &Repo, bare: &Path, id: &str, local: &str, remote: &str) {
    assert_eq!((r.main(), tip_of(bare)), (local.into(), remote.into()));
    let landing = format!("refs/stw/v2/state:landing/{id}.json");
    let found = Command::new("git")
        .current_dir(&r.0)
        .args(["cat-file", "-e", &landing])
        .output()
        .unwrap();
    assert!(!found.status.success(), "a landing stayed open");
}

#[test]
fn a_remote_stream_is_landed_there_and_the_local_branch_follows() {
    let (r, bare) = Repo::with_remote();
    let done = r.done("one");
    let outcome = r.land(&done.id, &Options::default()).unwrap();
    assert_eq!(outcome.remote.as_deref(), Some("origin"));
    assert!(outcome.warnings.is_empty(), "{:?}", outcome.warnings);
    assert_eq!(tip_of(&bare), done.head);
    assert_eq!(r.main(), done.head);
    assert_eq!(r.git(&["rev-parse", "origin/main"]), done.head);
    assert!(r.0.join("one").exists());
}

#[test]
fn landing_sends_the_records_of_the_stream_and_nothing_else() {
    let (r, bare) = Repo::with_remote();
    let (id, worktree) = r.start("a title nobody may see");
    r.commit(&worktree, "one");
    r.run(&worktree, &["task", "finish", "--save"]);
    r.land(&id, &Options::default()).unwrap();
    let refs = git_in(&bare, &["for-each-ref", "--format=%(refname)"]);
    assert_eq!(refs, "refs/heads/main");
    let sorted = |text: String| {
        let mut lines: Vec<String> = text
            .lines()
            .map(|line| line.split(' ').next().unwrap().to_owned())
            .collect();
        lines.sort();
        lines
    };
    let all = sorted(git_in(
        &bare,
        &[
            "cat-file",
            "--batch-all-objects",
            "--batch-check=%(objectname)",
        ],
    ));
    assert_eq!(
        all,
        sorted(git_in(&bare, &["rev-list", "--objects", "main"]))
    );
    for object in all {
        let content = git_in(&bare, &["cat-file", "-p", &object]);
        assert!(!content.contains("nobody may see"), "{content}");
        assert!(!content.contains("lander"), "{content}");
    }
}

#[test]
fn a_preview_of_a_remote_landing_writes_nothing() {
    let (r, bare) = Repo::with_remote();
    let base = r.main();
    let done = r.done("one");
    let state = r.state();
    assert_eq!(r.preview(&done.id).unwrap().new, done.head);
    assert_eq!(r.state(), state);
    untouched(&r, &bare, &done.id, &base, &base);
}

#[test]
fn a_stream_that_moved_on_the_remote_is_out_of_date() {
    let (r, bare) = Repo::with_remote();
    let base = r.main();
    let done = r.done("one");
    let theirs = r.overtake(&bare);
    for result in [r.preview(&done.id), r.land(&done.id, &Options::default())] {
        let message = refusal(result);
        assert!(
            message.contains("out of date: origin/main is at"),
            "{message}"
        );
    }
    untouched(&r, &bare, &done.id, &base, &theirs);
}

#[test]
fn a_local_stream_ahead_of_the_remote_does_not_land() {
    let (r, bare) = Repo::with_remote();
    let base = r.main();
    let done = r.done("one");
    r.git(&["commit", "--allow-empty", "-m", "only here"]);
    let local = r.main();
    let message = refusal(r.land(&done.id, &Options::default()));
    assert!(
        message.contains("holds Records that origin/main does not"),
        "{message}"
    );
    untouched(&r, &bare, &done.id, &local, &base);
}

#[test]
fn a_stream_without_a_mapping_does_not_land() {
    let (r, bare) = Repo::with_remote();
    let base = r.main();
    let done = r.done("one");
    r.git(&["branch", "--unset-upstream", "main"]);
    let message = refusal(r.land(&done.id, &Options::default()));
    assert!(
        message.contains("--set-upstream-to=REMOTE/main main"),
        "{message}"
    );
    untouched(&r, &bare, &done.id, &base, &base);
}

#[test]
fn a_remote_that_is_not_one_place_or_a_shallow_history_is_refused() {
    let (r, bare) = Repo::with_remote();
    let base = r.main();
    let done = r.done("one");
    let url = bare.to_str().unwrap();
    let land = || refusal(r.land(&done.id, &Options::default()));
    r.git(&["config", "remote.origin.pushurl", "/elsewhere"]);
    assert!(land().contains("is not one place"));
    r.git(&["config", "remote.origin.pushurl", url]);
    r.git(&["config", "--add", "remote.origin.pushurl", "/elsewhere"]);
    assert!(land().contains("is not one place"));
    r.git(&["config", "--unset-all", "remote.origin.pushurl"]);
    std::fs::write(r.0.join(".git/shallow"), format!("{base}\n")).unwrap();
    assert!(land().contains("shallow"));
    untouched(&r, &bare, &done.id, &base, &base);
}

#[test]
fn a_remote_without_atomic_pushes_is_named() {
    let (r, bare) = Repo::with_remote();
    let base = r.main();
    let done = r.done("one");
    git_in(&bare, &["config", "receive.advertiseAtomic", "false"]);
    for result in [r.preview(&done.id), r.land(&done.id, &Options::default())] {
        let message = refusal(result);
        assert!(
            message.contains("does not support atomic pushes"),
            "{message}"
        );
    }
    untouched(&r, &bare, &done.id, &base, &base);
}

#[test]
fn a_refused_push_changes_nothing() {
    let (r, bare) = Repo::with_remote();
    let base = r.main();
    let done = r.done("one");
    hook(&bare, "pre-receive", "exit 1");
    let message = refusal(r.land(&done.id, &Options::default()));
    assert!(message.contains("the remote refused the push"), "{message}");
    untouched(&r, &bare, &done.id, &base, &base);
}

#[test]
fn a_push_that_someone_else_overtook_lands_nothing() {
    let (r, bare) = Repo::with_remote();
    let base = r.main();
    let done = r.done("one");
    let tree = git_in(&bare, &["rev-parse", "main^{tree}"]);
    // While the push is received, the branch moves.
    hook(
        &bare,
        "pre-receive",
        &format!(
            "unset GIT_QUARANTINE_PATH\n\
             theirs=$(GIT_AUTHOR_NAME=o GIT_AUTHOR_EMAIL=o@x GIT_COMMITTER_NAME=o GIT_COMMITTER_EMAIL=o@x \
             git commit-tree {tree} -p {base} -m theirs)\ngit update-ref refs/heads/main $theirs"
        ),
    );
    let message = refusal(r.land(&done.id, &Options::default()));
    assert!(message.contains("nothing was landed"), "{message}");
    let theirs = tip_of(&bare);
    assert!(theirs != base && theirs != done.head, "{theirs}");
    untouched(&r, &bare, &done.id, &base, &theirs);
}

#[test]
fn a_connection_lost_after_the_update_is_a_landing() {
    let (r, bare) = Repo::with_remote();
    let done = r.done("one");
    hook(&bare, "post-receive", "kill -9 $PPID");
    r.land(&done.id, &Options::default()).unwrap();
    assert_eq!(tip_of(&bare), done.head);
    assert_eq!(r.main(), done.head);
}

#[test]
fn an_unknown_result_keeps_the_task_until_it_is_looked_up() {
    let (r, bare) = Repo::with_remote();
    let base = r.main();
    let done = r.done("one");
    let away = bare.with_extension("away");
    hook(
        &bare,
        "post-receive",
        &format!("mv '{}' '{}'", bare.display(), away.display()),
    );
    for result in [
        r.land(&done.id, &Options::default()),
        r.land(&done.id, &Options::default()),
        r.preview(&done.id),
    ] {
        let message = refusal(result);
        assert!(
            message.contains("it is unknown whether origin/main has"),
            "{message}"
        );
    }
    assert_eq!(r.main(), base);
    let refused = r.cmd(&r.0, &["task", "start", &done.id]);
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("a landing of Task"), "{refused:?}");
    std::fs::rename(&away, &bare).unwrap();
    let outcome = r.land(&done.id, &Options::default()).unwrap();
    assert!(outcome.resumed);
    assert_eq!((r.main(), tip_of(&bare)), (done.head.clone(), done.head));
}

#[test]
fn a_remote_landing_killed_around_the_push_is_settled_by_the_next_one() {
    for (step, pushed) in [("land-review-held", false), ("land-pushed", true)] {
        let (r, bare) = Repo::with_remote();
        let base = r.main();
        let done = r.done("one");
        killed_at(&r, &done.id, step);
        assert_eq!(tip_of(&bare) == done.head, pushed, "{step}");
        assert_eq!(r.main(), base, "{step}");
        let outcome = land_reviewed(&r, &done.id).unwrap();
        assert_eq!(outcome.resumed, pushed, "{step}");
        assert_eq!((r.main(), tip_of(&bare)), (done.head.clone(), done.head));
    }
}

#[test]
fn a_local_branch_that_cannot_follow_is_reported() {
    let (r, bare) = Repo::with_remote();
    let base = r.main();
    let done = r.done("one");
    std::fs::write(r.0.join("one"), "own work").unwrap();
    let outcome = r.land(&done.id, &Options::default()).unwrap();
    assert_eq!(outcome.warnings.len(), 1, "{:?}", outcome.warnings);
    assert!(outcome.warnings[0].contains("the local main did not follow"));
    assert!(outcome.warnings[0].contains("run stw pull here"));
    assert_eq!((r.main(), tip_of(&bare)), (base, done.head.clone()));
    assert_eq!(
        std::fs::read_to_string(r.0.join("one")).unwrap(),
        "own work"
    );
    std::fs::remove_file(r.0.join("one")).unwrap();
    r.run(&r.0, &["pull"]);
    assert_eq!(r.main(), done.head);
}

#[test]
fn a_checkout_that_did_not_follow_the_local_branch_is_named() {
    let (r, _bare) = Repo::with_remote();
    // The local branch lags behind the remote: the first commit there changes a file of its own.
    let lag = r.main();
    r.git(&["commit", "--allow-empty", "-m", "unused"]);
    std::fs::write(r.0.join("theirs"), "theirs").unwrap();
    r.git(&["add", "theirs"]);
    r.git(&["commit", "-m", "theirs"]);
    r.git(&["push", "origin", "main"]);
    let done = r.done("one");
    r.git(&["reset", "--hard", &lag]);
    killed_at(&r, &done.id, "land-pushed");
    // What a kill while the checkout follows leaves: the branch moved, the files did not.
    r.git(&["update-ref", "refs/heads/main", &done.head]);
    let outcome = land_reviewed(&r, &done.id).unwrap();
    assert!(outcome.resumed);
    let said = outcome.warnings.join("\n");
    assert!(
        said.contains("differs from the landed Records") && said.contains("'theirs'"),
        "{said}"
    );
    assert!(said.contains("'one'"), "{said}");
}

#[test]
fn a_bisect_of_the_local_branch_keeps_it_from_following() {
    let (r, bare) = Repo::with_remote();
    let base = r.main();
    let done = r.done("one");
    r.git(&["checkout", "--detach"]);
    std::fs::write(r.0.join(".git/BISECT_START"), "main\n").unwrap();
    let outcome = r.land(&done.id, &Options::default()).unwrap();
    let said = outcome.warnings.join("\n");
    assert!(
        said.contains("a rebase or bisect of refs/heads/main"),
        "{said}"
    );
    assert!(!said.contains("before landing"), "{said}");
    assert_eq!((r.main(), tip_of(&bare)), (base, done.head));
}

#[test]
fn an_open_landing_is_settled_where_the_remote_moved_to() {
    let (r, bare) = Repo::with_remote();
    let done = r.done("one");
    killed_at(&r, &done.id, "land-pushed");
    let moved = bare.with_extension("moved");
    std::fs::rename(&bare, &moved).unwrap();
    r.git(&["remote", "set-url", "origin", moved.to_str().unwrap()]);
    let outcome = land_reviewed(&r, &done.id).unwrap();
    assert!(outcome.resumed);
    let said = outcome.warnings.join("\n");
    assert!(said.contains("not the URL or branch of the push"), "{said}");
    assert_eq!((r.main(), tip_of(&moved)), (done.head.clone(), done.head));
}

#[test]
fn an_open_landing_without_its_remote_is_released() {
    let (r, bare) = Repo::with_remote();
    let done = r.done("one");
    killed_at(&r, &done.id, "land-review-held");
    r.git(&["remote", "remove", "origin"]);
    let preview = refusal(r.preview(&done.id));
    assert!(preview.contains("a landing releases it"), "{preview}");
    let message = refusal(land_reviewed(&r, &done.id));
    assert!(message.contains("it is released"), "{message}");
    assert_ne!(tip_of(&bare), done.head);
    r.run(&r.0, &["task", "save", &done.id]);
    land_reviewed(&r, &done.id).unwrap();
    assert_eq!(r.main(), done.head);
}

#[test]
fn a_push_that_failed_without_a_refusal_is_unknown() {
    let (r, bare) = Repo::with_remote();
    let base = r.main();
    let done = r.done("one");
    hook(&bare, "pre-receive", "kill -9 $PPID");
    let message = refusal(r.land(&done.id, &Options::default()));
    assert!(message.contains("it is unknown whether"), "{message}");
    let refused = r.cmd(&r.0, &["task", "start", &done.id]);
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("a landing of Task"), "{refused:?}");
    assert_eq!((r.main(), tip_of(&bare)), (base, r.main()));
    std::fs::remove_file(bare.join("hooks/pre-receive")).unwrap();
    r.land(&done.id, &Options::default()).unwrap();
    assert_eq!(tip_of(&bare), done.head);
}

#[test]
fn a_url_that_changed_during_the_push_is_not_believed() {
    let (r, bare) = Repo::with_remote();
    let base = r.main();
    let done = r.done("one");
    let other = bare.with_extension("other");
    git_in(
        r.1.path(),
        &[
            "clone",
            "--bare",
            bare.to_str().unwrap(),
            other.to_str().unwrap(),
        ],
    );
    let git_dir = r.0.join(".git");
    hook(
        &bare,
        "pre-receive",
        &format!(
            "git --git-dir='{}' config remote.origin.url '{}'\nexit 1",
            git_dir.display(),
            other.display()
        ),
    );
    let message = refusal(r.land(&done.id, &Options::default()));
    assert!(
        message.contains("it is unknown whether") && message.contains("another URL"),
        "{message}"
    );
    let message = refusal(r.land(&done.id, &Options::default()));
    assert!(message.contains("it is released"), "{message}");
    assert_eq!((r.main(), tip_of(&other)), (base.clone(), base));
    r.land(&done.id, &Options::default()).unwrap();
    assert_eq!(tip_of(&other), done.head);
}

#[test]
fn a_landing_pushes_no_tag_even_when_git_is_set_to_follow_tags() {
    let (r, bare) = Repo::with_remote();
    let done = r.done("one");
    r.git(&["config", "push.followTags", "true"]);
    r.git(&["tag", "-a", "-m", "mine", "mine", &done.head]);
    r.land(&done.id, &Options::default()).unwrap();
    assert_eq!(
        git_in(&bare, &["for-each-ref", "--format=%(refname)"]),
        "refs/heads/main"
    );
}

#[test]
fn an_open_landing_is_not_repeated_on_another_branch() {
    for (step, pushed) in [("land-pushed", true), ("land-review-held", false)] {
        let (r, bare) = Repo::with_remote();
        let base = r.main();
        let done = r.done("one");
        killed_at(&r, &done.id, step);
        r.git(&["push", "origin", &format!("{base}:refs/heads/trunk")]);
        r.git(&["branch", "--set-upstream-to=origin/trunk", "main"]);
        let trunk = || git_in(&bare, &["rev-parse", "trunk"]);
        if pushed {
            let outcome = land_reviewed(&r, &done.id).unwrap();
            let said = outcome.warnings.join("\\n");
            assert!(said.contains("what origin/main has"), "{said}");
            assert_eq!(
                (r.main(), tip_of(&bare), trunk()),
                (base.clone(), done.head, base)
            );
        } else {
            let message = refusal(land_reviewed(&r, &done.id));
            assert!(message.contains("it is released"), "{message}");
            assert_eq!((tip_of(&bare), trunk()), (base.clone(), base.clone()));
            land_reviewed(&r, &done.id).unwrap();
            assert_eq!((tip_of(&bare), trunk()), (base, done.head));
        }
    }
}

impl Repo {
    fn as_actor(&self, actor: &str, args: &[&str]) -> std::process::Output {
        Command::new(env!("CARGO_BIN_EXE_stw"))
            .current_dir(&self.0)
            .env("STW_ACTOR", actor)
            .args(args)
            .output()
            .unwrap()
    }

    fn json_as(&self, actor: &str, args: &[&str]) -> serde_json::Value {
        let output = self.as_actor(actor, args);
        assert!(output.status.success(), "{args:?}: {output:?}");
        serde_json::from_slice(&output.stdout).unwrap()
    }

    fn review_start(&self, actor: &str, revision: &str) {
        self.json_as(
            actor,
            &["review", "start", revision, "--no-worktree", "--json"],
        );
    }

    fn vote(&self, actor: &str, revision: &str, value: &str) -> String {
        self.review_start(actor, revision);
        let vote = self.json_as(
            actor,
            &[
                "review",
                "finish",
                "--revision",
                revision,
                "--vote",
                value,
                "-m",
                "Reviewed",
                "--json",
            ],
        );
        vote["id"].as_str().expect("vote id").into()
    }

    fn gate_refusal(&self, done: &Done, why: &str) -> String {
        let base = self.main();
        let state = self.state();
        let mut message = String::new();
        for preview in [false, true] {
            let mut args = vec!["task", "land", done.id.as_str()];
            if preview {
                args.push("--dry-run");
            }
            let output = self.cmd(&self.0, &args);
            message = String::from_utf8_lossy(&output.stderr).into_owned();
            assert_eq!(output.status.code(), Some(2), "{output:?}");
            assert!(
                message.contains(&format!("Revision {}/", done.id))
                    && message.contains("has no effective approval:"),
                "{message}"
            );
            assert!(message.contains(why), "expected {why:?}: {message}");
            assert_eq!((self.main(), self.state()), (base.clone(), state.clone()));
        }
        message
    }
}

#[test]
fn approval_gate_lands_through_the_cli_locally_and_on_a_remote() {
    for remote in [false, true] {
        let (r, bare) = if remote {
            let (r, bare) = Repo::with_remote();
            (r, Some(bare))
        } else {
            (Repo::new(), None)
        };
        let done = r.done("approved");
        let vote = r.vote("reviewer", &format!("{}/1", done.id), "+2");
        let base = r.main();
        let state = r.state();
        r.run(&r.0, &["land", &done.id, "--dry-run", "--check", "exit 1"]);
        assert_eq!((r.main(), r.state()), (base, state));
        // The author may land, but the approval must come from an independent reviewer.
        r.run(&r.0, &["task", "land", &done.id, "--check", "true"]);
        assert_eq!(r.main(), done.head);
        if let Some(bare) = bare {
            assert_eq!(tip_of(&bare), done.head);
        }
        let record: serde_json::Value = serde_json::from_str(&r.git(&[
            "show",
            &format!("refs/stw/v2/state:landing/{}.json", done.id),
        ]))
        .unwrap();
        assert_eq!(record["actor"], "author");
        assert_eq!(record["votes"], serde_json::json!([vote]));
        assert_eq!(record["review"], format!("{REVIEWS}/{}", done.id));
    }
}

#[test]
fn approval_gate_uses_latest_unwithdrawn_vote_on_this_occurrence() {
    let r = Repo::new();
    let done = r.done("latest");
    let revision = format!("{}/1", done.id);
    for value in ["0", "+1"] {
        r.vote("reviewer", &revision, value);
        r.gate_refusal(&done, "no CLEAR on");
    }
    let author_vote = r.vote("author", &revision, "+2");
    assert!(!author_vote.is_empty());
    r.gate_refusal(&done, "author contributed to the Task");
    let vote = r.vote("reviewer", &revision, "+2");
    r.run(&r.0, &["land", &done.id, "--dry-run"]);
    let newer = r.vote("reviewer", &revision, "+1");
    r.gate_refusal(&done, "author contributed to the Task");
    r.json_as(
        "reviewer",
        &["review", "withdraw", &newer, "-m", "superseded", "--json"],
    );
    r.run(&r.0, &["land", &done.id, "--dry-run"]);
    r.json_as(
        "reviewer",
        &["review", "withdraw", &vote, "-m", "withdrawn", "--json"],
    );
    r.gate_refusal(&done, "author contributed to the Task");
}

#[test]
fn approval_gate_reports_objections_and_open_blockers_after_clear() {
    let r = Repo::new();
    let done = r.done("findings");
    let revision = format!("{}/1", done.id);
    r.vote("reviewer", &revision, "+2");
    let objection = r.vote("critic", &revision, "-1");
    let message = r.gate_refusal(&done, "critic holds -1");
    assert!(
        message.contains(&objection) && message.contains("stw review withdraw"),
        "{message}"
    );
    r.json_as(
        "critic",
        &[
            "review",
            "withdraw",
            &objection,
            "-m",
            "withdrawn",
            "--json",
        ],
    );
    r.review_start("finder", &revision);
    r.json_as(
        "finder",
        &["review", "comment", "--nit", "Consider this", "--json"],
    );
    r.json_as(
        "finder",
        &["review", "comment", "Consider this too", "--json"],
    );
    r.run(&r.0, &["land", &done.id, "--dry-run"]);
    let finding = r.json_as(
        "finder",
        &["review", "comment", "--blocking", "Needs a fix", "--json"],
    );
    let id = finding["id"].as_str().unwrap();
    let message = r.gate_refusal(&done, &format!("finding {id} is open"));
    for command in [
        "stw review resolve",
        "stw task reopen",
        "stw task take",
        "stw task finish --save",
        "stw review address",
        "stw review start",
    ] {
        assert!(message.contains(command), "{command}: {message}");
    }
    r.json_as(
        "finder",
        &[
            "review",
            "resolve",
            id,
            "--withdrawn",
            "--note",
            "withdrawn",
            "--json",
        ],
    );
    r.run(&r.0, &["land", &done.id, "--dry-run"]);
}

#[test]
fn approval_gate_does_not_carry_clear_to_a_new_revision_or_a_new_holder() {
    let r = Repo::new();
    let mut done = r.done("revision");
    r.vote("reviewer", &format!("{}/1", done.id), "+2");
    r.run(&r.0, &["task", "reopen", &done.id]);
    r.run(&done.worktree, &["reword", "-m", "Updated record"]);
    done.head = git_in(&done.worktree, &["rev-parse", "HEAD"]);
    r.run(&done.worktree, &["task", "finish", "--save"]);
    r.gate_refusal(&done, "no CLEAR on");
    let output = r.as_actor("reviewer", &["task", "take", &done.id]);
    assert!(output.status.success(), "{output:?}");
    r.vote("reviewer", &format!("{}/2", done.id), "+2");
    r.gate_refusal(&done, "reviewer contributed to the Task");
}

#[test]
fn approval_gate_fails_closed_for_unreadable_or_legacy_reviews() {
    for legacy in [false, true] {
        let r = Repo::new();
        let done = r.done("unreadable");
        r.vote("reviewer", &format!("{}/1", done.id), "+2");
        if legacy {
            r.git(&["update-ref", "-d", &format!("{REVIEWS}/{}", done.id)]);
            r.git(&["update-ref", REVIEWS, &done.head]);
        } else {
            r.git(&["update-ref", &format!("{REVIEWS}/{}", done.id), &done.head]);
        }
        let repo = stw::repo::open(&r.0).unwrap();
        let check = stw::task_storage::check_review(&repo, &done.id);
        assert!(!check.approved);
        assert!(
            check.missing.iter().any(|missing| matches!(
                missing,
                stw::task_storage::ReviewRequirement::Unreadable { .. }
            )),
            "{check:?}"
        );
        let message = r.gate_refusal(&done, "cannot read the reviews:");
        assert!(message.contains("stw review status"), "{message}");
    }
}

#[test]
fn approval_gate_unknown_authorship_cannot_be_fixed_by_another_reviewer() {
    let r = Repo::new();
    r.git(&["checkout", "-q", "--detach"]);
    std::fs::write(r.0.join("foreign"), "foreign").unwrap();
    r.git(&["add", "foreign"]);
    r.git(&["commit", "-qm", "foreign"]);
    let foreign = r.git(&["rev-parse", "HEAD"]);
    r.git(&["checkout", "-q", "main"]);
    let (_id, worktree) = r.start("copy");
    r.commit(&worktree, "author-base");
    r.run(&worktree, &["record", "copy", &foreign]);
    let head = git_in(&worktree, &["rev-parse", "HEAD"]);
    r.run(&worktree, &["task", "finish", "--save"]);
    // A copy from a Task must not conceal that its source was never a Record of any Task.
    let copied = head;
    let second = r.json_as(
        "second",
        &["task", "create", "copy again", "--start", "--json"],
    );
    let id = second["id"].as_str().unwrap().to_owned();
    let worktree = PathBuf::from(second["worktree"].as_str().unwrap());
    std::fs::write(worktree.join("second-base"), "base").unwrap();
    git_in(&worktree, &["add", "second-base"]);
    let output = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&worktree)
        .env("STW_ACTOR", "second")
        .args(["commit", "-m", "base"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    git_in(&worktree, &["cherry-pick", &copied]);
    let output = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&worktree)
        .env("STW_ACTOR", "second")
        .args(["task", "finish", "--save"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let head = git_in(&worktree, &["rev-parse", "HEAD"]);
    let done = Done { id, head, worktree };
    for actor in ["reviewer", "another"] {
        r.vote(actor, &format!("{}/1", done.id), "+2");
        r.gate_refusal(&done, "independence cannot be established:");
    }
}

#[test]
fn approval_gate_rechecks_a_vote_withdrawn_during_checks() {
    let r = Repo::new();
    let done = r.done("withdrawn");
    let vote = r.vote("reviewer", &format!("{}/1", done.id), "+2");
    let base = r.main();
    let command = format!(
        "cd '{}' && STW_ACTOR=reviewer '{}' review withdraw {} -m withdrawn",
        r.0.display(),
        env!("CARGO_BIN_EXE_stw"),
        vote
    );
    let output = r.cmd(&r.0, &["land", &done.id, "--check", &command]);
    let message = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(message.contains("no CLEAR on"), "{message}");
    assert_eq!(r.main(), base);
}

#[test]
fn approval_gate_rechecks_a_new_vote_or_finding_during_checks() {
    for finding in [false, true] {
        let r = Repo::new();
        let done = r.done("concurrent");
        let revision = format!("{}/1", done.id);
        r.vote("reviewer", &revision, "+2");
        r.review_start("critic", &revision);
        let base = r.main();
        let action = if finding {
            "comment --blocking later"
        } else {
            "finish --changes -m changes"
        };
        let command = format!(
            "cd '{}' && STW_ACTOR=critic '{}' review {}",
            r.0.display(),
            env!("CARGO_BIN_EXE_stw"),
            action
        );
        let output = r.cmd(&r.0, &["land", &done.id, "--check", &command]);
        let message = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        assert!(
            message.contains(if finding {
                "is open"
            } else {
                "critic holds -1"
            }),
            "{message}"
        );
        assert_eq!(r.main(), base);
    }
}

#[test]
fn approval_gate_only_independent_effective_objections_prevent_landing() {
    let r = Repo::new();
    let done = r.done("objections");
    let revision = format!("{}/1", done.id);
    r.vote("reviewer", &revision, "+2");
    r.vote("author", &revision, "-2");
    r.run(&r.0, &["land", &done.id, "--dry-run"]);
    r.vote("critic", &revision, "-2");
    r.gate_refusal(&done, "critic holds -2");
    r.vote("critic", &revision, "+1");
    r.run(&r.0, &["land", &done.id, "--dry-run"]);
}

#[test]
fn approval_gate_reports_an_open_finding_from_an_older_revision() {
    let r = Repo::new();
    let done = r.done("older");
    let revision = format!("{}/1", done.id);
    r.review_start("finder", &revision);
    let finding = r.json_as(
        "finder",
        &["review", "comment", "--blocking", "Still open", "--json"],
    );
    r.run(&r.0, &["task", "reopen", &done.id]);
    r.run(&done.worktree, &["reword", "-m", "Revised"]);
    r.run(&done.worktree, &["task", "finish", "--save"]);
    let message = r.gate_refusal(
        &done,
        &format!("finding {} is open", finding["id"].as_str().unwrap()),
    );
    assert!(
        message.contains("for an older finding whose fix is in this Revision"),
        "{message}"
    );
}

fn assert_shared_clear_case(actor: &str, withdrawn: bool, expected: bool, missing: &str) {
    let r = Repo::new();
    let done = r.done("shared");
    let revision = format!("{}/1", done.id);
    let vote = r.vote(actor, &revision, "+2");
    if withdrawn {
        r.json_as(
            actor,
            &["review", "withdraw", &vote, "-m", "withdrawn", "--json"],
        );
    }
    let repo = stw::repo::open(&r.0).unwrap();
    for reference in [&done.id, &revision] {
        let check = stw::task_storage::check_review(&repo, reference);
        let data = serde_json::to_value(&check).unwrap();
        assert_eq!(data["approved"], expected, "{data}");
        if !expected {
            assert!(
                data["missing"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|row| row["kind"] == missing),
                "{data}"
            );
        }
        let out = r.as_actor("observer", &["review", "check", reference, "--json"]);
        let cli: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(cli, data, "{out:?}");
        assert_eq!(out.status.success(), expected, "{out:?}");
    }
    let text = r.as_actor("observer", &["review", "check", &done.id]);
    assert_eq!(text.status.success(), expected, "{text:?}");
    let rendered = String::from_utf8_lossy(&text.stdout);
    assert!(rendered.contains(&revision), "{text:?}");
    assert!(
        rendered.contains(if expected {
            "Review requirements fulfilled"
        } else {
            "no CLEAR on"
        }),
        "{text:?}"
    );
    let status = r.json_as("observer", &["review", "status", &revision, "--json"]);
    let direct = serde_json::to_value(stw::task_storage::check_review(&repo, &revision)).unwrap();
    assert_eq!(status["check"], direct, "{status}");
    let text = r.as_actor("observer", &["review", "status", &revision]);
    assert!(text.status.success(), "{text:?}");
    let text = String::from_utf8_lossy(&text.stdout);
    assert!(text.contains(&revision), "{text}");
    assert!(
        text.contains(if expected {
            "Review requirements fulfilled"
        } else {
            "no CLEAR on"
        }),
        "{text}"
    );
    let output = r.cmd(&r.0, &["task", "land", &done.id]);
    assert_eq!(output.status.success(), expected, "{output:?}");
    if expected {
        assert_eq!(r.main(), done.head);
    }
}

#[test]
fn shared_review_and_land_accept_a_proven_independent_clear() {
    assert_shared_clear_case("reviewer", false, true, "");
}
#[test]
fn shared_review_and_land_reject_a_contributor_clear() {
    assert_shared_clear_case("author", false, false, "contributor");
}
#[test]
fn shared_review_and_land_reject_a_withdrawn_clear() {
    assert_shared_clear_case("reviewer", true, false, "no_clear");
}

#[test]
fn an_unknown_clear_does_not_upgrade_when_authorship_becomes_known() {
    let r = Repo::new();
    let done = r.done("recorded unknown");
    let revision = format!("{}/1", done.id);
    let state = r.state();
    std::fs::write(r.0.join(".git/shallow"), format!("{state}\n")).unwrap();
    r.vote("reviewer", &revision, "+2");
    std::fs::remove_file(r.0.join(".git/shallow")).unwrap();
    let repo = stw::repo::open(&r.0).unwrap();
    let data = serde_json::to_value(stw::task_storage::check_review(&repo, &revision)).unwrap();
    assert_eq!(data["approved"], false, "{data}");
    assert!(
        data["missing"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["kind"] == "unknown_independence" && row["at_recording"] == true),
        "{data}"
    );
    let message = r.gate_refusal(
        &done,
        "independence was not established when this vote was recorded",
    );
    assert!(
        message.contains("stw review start") && message.contains("stw review finish"),
        "{message}"
    );
    let out = r.as_actor("observer", &["review", "check", &revision, "--json"]);
    let cli: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(cli, data, "{out:?}");
    let text = r.as_actor("observer", &["review", "check", &revision]);
    assert!(!text.status.success());
    assert!(
        String::from_utf8_lossy(&text.stdout)
            .contains("independence was not established when this vote was recorded"),
        "{text:?}"
    );
    let history = r.json_as("observer", &["review", "status", &revision, "--json"]);
    assert!(
        history["events"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["kind"] == "vote")
            .all(|row| row["independent"].is_null()),
        "{history}"
    );
    // A new explicit vote is required; learning more about the old vote never promotes it.
    r.vote("reviewer", &revision, "+2");
    r.run(&r.0, &["land", &done.id, "--dry-run"]);
}

#[test]
fn review_requirements_collect_every_missing_point_and_write_nothing() {
    let r = Repo::new();
    let done = r.done("all requirements");
    let revision = format!("{}/1", done.id);
    r.vote("critic", &revision, "-1");
    r.review_start("finder", &revision);
    r.json_as(
        "finder",
        &["review", "comment", "--blocking", "first", "--json"],
    );
    r.json_as(
        "finder",
        &["review", "comment", "--blocking", "second", "--json"],
    );
    r.run(&r.0, &["task", "reopen", &done.id]);
    r.run(&done.worktree, &["reword", "-m", "new work"]);
    r.run(&done.worktree, &["task", "finish"]);
    let state = r.state();
    let main = r.main();
    let repo = stw::repo::open(&r.0).unwrap();
    let data = serde_json::to_value(stw::task_storage::check_review(&repo, &done.id)).unwrap();
    let missing = data["missing"].as_array().unwrap();
    for kind in ["no_clear", "objection", "open_blocker", "newer_work"] {
        assert!(
            missing.iter().any(|row| row["kind"] == kind),
            "{kind}: {data}"
        );
    }
    assert_eq!(
        missing
            .iter()
            .filter(|row| row["kind"] == "open_blocker")
            .count(),
        2
    );
    assert_eq!((r.state(), r.main()), (state, main));
    // A readable State still proves newer work when the separate review history cannot be read.
    r.git(&["update-ref", &format!("{REVIEWS}/{}", done.id), &done.head]);
    let repo = stw::repo::open(&r.0).unwrap();
    let check = stw::task_storage::check_review(&repo, &done.id);
    assert!(
        check
            .missing
            .iter()
            .any(|missing| matches!(missing, stw::task_storage::ReviewRequirement::NewerWork)),
        "{check:?}"
    );
    assert!(
        check.missing.iter().any(|missing| matches!(
            missing,
            stw::task_storage::ReviewRequirement::Unreadable { .. }
        )),
        "{check:?}"
    );
}

#[test]
fn a_recorded_unknown_objection_keeps_blocking_after_authorship_is_known() {
    let r = Repo::new();
    let done = r.done("unknown objection");
    let revision = format!("{}/1", done.id);
    let state = r.state();
    std::fs::write(r.0.join(".git/shallow"), format!("{state}\n")).unwrap();
    r.vote("critic", &revision, "-1");
    std::fs::remove_file(r.0.join(".git/shallow")).unwrap();
    r.vote("reviewer", &revision, "+2");
    let repo = stw::repo::open(&r.0).unwrap();
    let data = serde_json::to_value(stw::task_storage::check_review(&repo, &done.id)).unwrap();
    assert_eq!(data["approved"], false, "{data}");
    assert!(
        data["missing"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["kind"] == "objection" && row["actor"] == "critic"),
        "{data}"
    );
    r.gate_refusal(&done, "critic holds -1");
}

#[test]
fn a_proven_clear_needs_independence_to_remain_proven_today() {
    let r = Repo::new();
    let boundary = r.state();
    let done = r.done("proof today");
    let revision = format!("{}/1", done.id);
    r.vote("reviewer", &revision, "+2");
    std::fs::write(r.0.join(".git/shallow"), format!("{boundary}\n")).unwrap();
    let repo = stw::repo::open(&r.0).unwrap();
    let data = serde_json::to_value(stw::task_storage::check_review(&repo, &revision)).unwrap();
    assert_eq!(data["approved"], false, "{data}");
    assert!(
        data["missing"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["kind"] == "unknown_independence" && row["at_recording"] == false),
        "{data}"
    );
    r.gate_refusal(&done, "independence cannot be established");
}

#[test]
fn the_review_check_is_independent_of_other_landing_conditions() {
    let r = Repo::new();
    let done = r.done("review only");
    r.vote("reviewer", &format!("{}/1", done.id), "+2");
    r.run(&r.0, &["task", "reopen", &done.id]);
    let repo = stw::repo::open(&r.0).unwrap();
    let check = stw::task_storage::check_review(&repo, &done.id);
    assert!(check.approved, "{check:?}");
    let out = r.cmd(&r.0, &["land", &done.id, "--dry-run"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("is not finished"));
    let (planned, _) = r.start("no saved revision");
    let data = serde_json::to_value(stw::task_storage::check_review(&repo, &planned)).unwrap();
    assert!(
        data["missing"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["kind"] == "no_saved_revision"),
        "{data}"
    );
}

fn second(r: &Repo, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&r.0)
        .env("STW_ACTOR", "second")
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn a_task_with_an_open_landing_is_not_taken_over() {
    let r = Repo::new();
    let done = r.done("one");
    killed_at(&r, &done.id, "land-review-held");
    let state = r.state();
    let out = second(&r, &["task", "take", &done.id]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{out:?}");
    assert!(stderr.contains("a landing of Task"), "{stderr}");
    assert_eq!(r.state(), state);
}

#[test]
fn a_task_with_an_open_landing_is_not_abandoned_and_an_abandoned_one_does_not_land() {
    let r = Repo::new();
    let done = r.done("one");
    killed_at(&r, &done.id, "land-review-held");
    let out = r.cmd(&r.0, &["task", "abandon", &done.id]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{out:?}");
    assert!(stderr.contains("a landing of Task"), "{stderr}");

    let r = Repo::new();
    let done = r.done("one");
    let base = r.main();
    r.run(&r.0, &["task", "abandon", &done.id]);
    let message = refusal(r.land(&done.id, &Options::default()));
    assert!(message.contains("stw task reopen"), "{message}");
    assert_eq!(r.main(), base);
}

#[test]
fn a_take_between_the_conditions_and_the_record_stops_the_landing() {
    let r = Repo::new();
    let base = r.main();
    let done = r.done("one");
    let approve = |request: &Request| {
        let out = second(&r, &["task", "take", &request.task]);
        assert!(out.status.success(), "{out:?}");
        approved(request)
    };
    let options = Options::default();
    let message = refusal(land_with(&r.0, "lander", &done.id, &options, &approve));
    assert!(message.contains("changed while landing"), "{message}");
    assert_eq!(r.main(), base);
}

fn foreign_origin_task(r: &Repo) -> (Done, String) {
    r.git(&["checkout", "-q", "--detach"]);
    std::fs::write(r.0.join("foreign"), "foreign\n").unwrap();
    r.git(&["add", "foreign"]);
    r.git(&["commit", "-qm", "foreign"]);
    let source = r.git(&["rev-parse", "HEAD"]);
    r.git(&["checkout", "-q", "main"]);
    let (id, worktree) = r.start("copy foreign content");
    // Give the copy a distinct commit, so its original stays outside every Task.
    r.commit(&worktree, "author-base");
    r.run(&worktree, &["record", "copy", &source]);
    let head = git_in(&worktree, &["rev-parse", "HEAD"]);
    r.run(&worktree, &["task", "finish", "--save"]);
    (Done { id, head, worktree }, source)
}

fn confirmed_clear(r: &Repo, revision: &str, source: &str) -> String {
    r.review_start("reviewer", revision);
    let vote = r.json_as(
        "reviewer",
        &[
            "review",
            "finish",
            "--revision",
            revision,
            "--clear",
            "--confirm-foreign-origin",
            source,
            "-m",
            "Checked source and authorship",
            "--json",
        ],
    );
    assert_eq!(vote["independent"], true, "{vote}");
    vote["id"].as_str().unwrap().to_owned()
}

#[test]
fn a_foreign_origin_lands_only_with_the_effective_votes_own_confirmation() {
    for mode in ["land", "withdraw", "replace"] {
        let r = Repo::new();
        let (done, source) = foreign_origin_task(&r);
        let revision = format!("{}/1", done.id);
        r.vote("unconfirmed", &revision, "+2");
        r.gate_refusal(&done, "independence cannot be established");
        let vote = confirmed_clear(&r, &revision, &source);
        let repo = stw::repo::open(&r.0).unwrap();
        for reference in [&done.id, &revision] {
            let check = stw::task_storage::check_review(&repo, reference);
            assert!(check.approved, "{mode}: {check:?}");
            assert_eq!(check.votes, vec![vote.clone()]);
        }
        r.run(&r.0, &["task", "land", &done.id, "--dry-run"]);
        match mode {
            "land" => {
                r.run(&r.0, &["task", "land", &done.id]);
                assert_eq!(r.main(), done.head);
            }
            "withdraw" => {
                r.json_as(
                    "reviewer",
                    &["review", "withdraw", &vote, "-m", "Withdrawn", "--json"],
                );
                assert!(!stw::task_storage::check_review(&repo, &done.id).approved);
                r.gate_refusal(&done, "independence cannot be established");
            }
            "replace" => {
                r.vote("reviewer", &revision, "+2");
                assert!(!stw::task_storage::check_review(&repo, &done.id).approved);
                r.gate_refusal(&done, "independence cannot be established");
            }
            _ => unreachable!(),
        }
    }
}

#[test]
fn resolving_a_finding_with_foreign_origin_evidence_does_not_approve_landing() {
    let r = Repo::new();
    let (mut done, source) = foreign_origin_task(&r);
    let revision = format!("{}/1", done.id);
    r.review_start("reviewer", &revision);
    let finding = r.json_as(
        "reviewer",
        &[
            "review",
            "comment",
            "--blocking",
            "Correct content",
            "--json",
        ],
    );
    let finding = finding["id"].as_str().unwrap();
    r.json_as(
        "reviewer",
        &[
            "review",
            "finish",
            "--revision",
            &revision,
            "--changes",
            "-m",
            "Fix content",
            "--json",
        ],
    );
    r.run(&r.0, &["task", "reopen", &done.id]);
    done.head = r.commit(&done.worktree, "fix");
    r.run(
        &done.worktree,
        &["review", "address", finding, "--commit", "HEAD"],
    );
    r.run(&done.worktree, &["task", "finish", "--save"]);
    let revision = format!("{}/2", done.id);
    r.review_start("reviewer", &revision);
    r.json_as(
        "reviewer",
        &[
            "review",
            "resolve",
            finding,
            "--confirm-foreign-origin",
            &source,
            "--note",
            "Checked source and fix",
            "--json",
        ],
    );
    let vote = r.json_as(
        "reviewer",
        &[
            "review",
            "finish",
            "--revision",
            &revision,
            "--clear",
            "-m",
            "Reviewed",
            "--json",
        ],
    );
    assert!(vote["independent"].is_null(), "{vote}");
    let repo = stw::repo::open(&r.0).unwrap();
    let check = stw::task_storage::check_review(&repo, &revision);
    assert!(!check.approved, "{check:?}");
    assert!(
        !check.missing.iter().any(|missing| matches!(
            missing,
            stw::task_storage::ReviewRequirement::OpenBlocker { .. }
        )),
        "{check:?}"
    );
    r.gate_refusal(&done, "independence cannot be established");
}
