//! The reader of all Tasks: repositories made by the real commands, read through the library.
#[path = "common/isolate.rs"]
mod isolate;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use stw::overview::{tasks, State};
use stw::task_storage::{Document, Entry, Lifecycle};

struct Repo(PathBuf, tempfile::TempDir);
impl Repo {
    fn git_in(&self, args: &[&str], envs: &[(&str, &Path)], input: Option<&[u8]>) -> Vec<u8> {
        let mut cmd = Command::new("git");
        cmd.current_dir(&self.0)
            .args(args)
            .envs(envs.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        let mut child = cmd.spawn().unwrap();
        std::io::Write::write_all(&mut child.stdin.take().unwrap(), input.unwrap_or_default())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "{args:?} {out:?}");
        out.stdout
    }
    fn git(&self, args: &[&str]) -> String {
        String::from_utf8(self.git_in(args, &[], None))
            .unwrap()
            .trim()
            .into()
    }
    fn run(&self, args: &[&str]) -> String {
        let out = Command::new(env!("CARGO_BIN_EXE_stw"))
            .current_dir(&self.0)
            .env("STW_ACTOR", "starter")
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap().trim().into()
    }
    fn unregistered() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let r = Self(temp.path().join("repo"), temp);
        std::fs::create_dir(&r.0).unwrap();
        r.git(&["init", "-q", "-b", "main"]);
        r.git(&["config", "user.name", "Example"]);
        r.git(&["config", "user.email", "example@example.test"]);
        r.git(&["commit", "-q", "--allow-empty", "-m", "first"]);
        r
    }
    fn new() -> Self {
        let r = Self::unregistered();
        r.run(&["init"]);
        r
    }
    /// Publish one file of the metadata tree, as no command of this version can.
    fn put(&self, path: &str, data: &[u8]) {
        let index = self.1.path().join("index");
        let envs: &[(&str, &Path)] = &[("GIT_INDEX_FILE", &index)];
        self.git_in(&["read-tree", "refs/stw/v2/state"], envs, None);
        let blob =
            String::from_utf8(self.git_in(&["hash-object", "-w", "--stdin"], &[], Some(data)))
                .unwrap();
        let entry = format!("100644,{},{path}", blob.trim());
        self.git_in(
            &["update-index", "--add", "--cacheinfo", &entry],
            envs,
            None,
        );
        let tree = String::from_utf8(self.git_in(&["write-tree"], envs, None)).unwrap();
        let commit = self.git(&[
            "commit-tree",
            tree.trim(),
            "-p",
            "refs/stw/v2/state",
            "-m",
            "x",
        ]);
        self.git(&["update-ref", "refs/stw/v2/state", &commit]);
    }
    fn path(id: &str) -> String {
        format!("tasks/{}/{id}.cbor", &id[..2])
    }
    fn close(&self, id: &str, lifecycle: Lifecycle) {
        let spec = format!("refs/stw/v2/state:{}", Self::path(id));
        let raw = self.git_in(&["cat-file", "blob", &spec], &[], None);
        let Entry::Task(mut task) = Document::read(&raw).unwrap().entry().unwrap().clone() else {
            panic!("not a Task");
        };
        task.lifecycle = lifecycle;
        self.put(&Self::path(id), &Entry::Task(task).bytes().unwrap());
    }
}

fn row(repo: &Repo, id: &str) -> stw::overview::Task {
    let overview = tasks(&repo.0).unwrap().unwrap();
    overview.tasks.into_iter().find(|t| t.id == id).unwrap()
}

#[test]
fn an_unregistered_repository_has_no_overview() {
    assert!(tasks(&Repo::unregistered().0).unwrap().is_none());
    let empty = tempfile::tempdir().unwrap();
    assert!(tasks(empty.path()).is_err());
}

#[test]
fn a_planned_and_a_started_task_with_stream_holder_and_times() {
    let r = Repo::new();
    let planned = r.run(&["task", "create", "planned"]);
    let started = r.run(&["task", "create", "started"]);
    let out = r.run(&["task", "start", &started]);
    let worktree = PathBuf::from(out.split_once("  ").unwrap().1);

    let overview = tasks(&r.0).unwrap().unwrap();
    assert_eq!(overview.root, r.0.canonicalize().unwrap());
    assert_eq!(overview.repository.len(), 21);
    assert_eq!(overview.tasks.len(), 2);

    let p = row(&r, &planned);
    assert_eq!(
        (p.title.as_deref(), p.state),
        (Some("planned"), State::Created)
    );
    assert_eq!(p.stream.as_deref(), Some("main"));
    assert_eq!(
        (p.holder, p.worktree, p.claimed_at, p.records),
        (None, None, None, None)
    );
    let created: i64 = r
        .git(&[
            "log",
            "--format=%ct",
            "--fixed-strings",
            &format!("--grep=Create Task {planned}"),
            "refs/stw/v2/state",
        ])
        .parse()
        .unwrap();
    assert_eq!(p.created_at, Some(created));
    assert_eq!(p.since, Some(created));

    let s = row(&r, &started);
    assert_eq!(s.state, State::Active);
    assert_eq!(s.holder.as_deref(), Some("starter"));
    assert_eq!(s.worktree, Some(worktree.clone()));
    assert_eq!(s.records, Some(0));
    assert!(s.claimed_at.is_some() && s.since == s.claimed_at);

    // Read from the linked checkout: the same facts.
    assert_eq!(
        tasks(&worktree).unwrap().unwrap().tasks,
        tasks(&r.0).unwrap().unwrap().tasks
    );

    r.git(&["worktree", "remove", worktree.to_str().unwrap()]);
    let gone = row(&r, &started);
    assert_eq!((gone.state, gone.worktree), (State::Elsewhere, None));
    // The claim time does not say when the checkout was lost.
    assert_eq!((gone.since, gone.claimed_at.is_some()), (None, true));
    assert_eq!(gone.holder.as_deref(), Some("starter"));
}

#[test]
fn ended_tasks_keep_their_row_and_no_time_in_state() {
    let r = Repo::new();
    let landed = r.run(&["task", "create", "done"]);
    let abandoned = r.run(&["task", "create", "dropped"]);
    r.close(&landed, Lifecycle::Landed);
    r.close(&abandoned, Lifecycle::Abandoned);
    // The end stands even when the claim left behind cannot be read.
    r.put(&format!("claims/{landed}.json"), b"{}");
    assert_eq!(row(&r, &landed).state, State::Landed);
    assert_eq!(row(&r, &abandoned).state, State::Abandoned);
    assert_eq!(row(&r, &landed).since, None);
    assert!(row(&r, &landed).created_at.is_some());
}

#[test]
fn the_end_of_a_task_is_the_time_of_the_step_that_ended_it() {
    let r = Repo::new();
    let landed = r.run(&["task", "create", "done"]);
    let open = r.run(&["task", "create", "open"]);
    assert_eq!(row(&r, &landed).ended_at, None);
    r.close(&landed, Lifecycle::Landed);
    let now: i64 = r
        .git(&["log", "-1", "--format=%ct", "refs/stw/v2/state"])
        .parse()
        .unwrap();
    // Redated, so that it shares no second with the creation; a later step of nothing follows.
    let step = |parent: &str, time: i64| {
        let tree = r.git(&["rev-parse", "refs/stw/v2/state^{tree}"]);
        let date = format!("{time} +0000");
        let made = r.git_in(
            &["commit-tree", &tree, "-p", parent, "-m", "x"],
            &[("GIT_COMMITTER_DATE", Path::new(&date))],
            None,
        );
        let made = String::from_utf8(made).unwrap();
        r.git(&["update-ref", "refs/stw/v2/state", made.trim()]);
    };
    let closed = now + 100;
    step("refs/stw/v2/state~1", closed);
    step("refs/stw/v2/state", closed + 100);
    assert_eq!(row(&r, &landed).ended_at, Some(closed));
    assert_eq!(row(&r, &open).ended_at, None);
}

/// The history only grows: a second look reads what is new, not what it has seen.
#[test]
fn a_second_look_reads_only_the_new_steps_of_the_history() {
    let r = Repo::new();
    for title in ["a", "b", "c", "d"] {
        r.run(&["task", "create", title]);
    }
    let walked = || tasks(&r.0).unwrap().unwrap().walked;
    let first = walked();
    assert!(first >= 4, "{first}");
    assert_eq!(walked(), 0);
    let e = r.run(&["task", "create", "e"]);
    assert_eq!(walked(), 1);
    let kept = row(&r, &e);
    assert!(kept.created_at.is_some());
    let ids = |n: usize| {
        let found = tasks(&r.0).unwrap().unwrap().tasks;
        assert_eq!(found.len(), n);
        assert!(
            found.iter().all(|task| task.created_at.is_some()),
            "{found:?}"
        );
    };
    ids(5);
    // A history that does not lead back to the one seen is read from its start.
    r.git(&["update-ref", "refs/stw/v2/state", "refs/stw/v2/state~2"]);
    assert!(walked() > 1);
    ids(3);
}

/// A damaged old step makes times unknown, never the Tasks.
#[test]
fn a_missing_old_folder_in_the_history_leaves_the_tasks_and_hides_only_their_times() {
    let r = Repo::new();
    let done = r.run(&["task", "create", "done"]);
    let other = r.run(&["task", "create", "other"]);
    // The steps next to the damaged one are unreadable; the creation before them is not.
    r.close(&done, Lifecycle::Abandoned);
    r.close(&done, Lifecycle::Landed);
    let old = r.git(&[
        "rev-parse",
        &format!("refs/stw/v2/state~1:tasks/{}", &done[..2]),
    ]);
    let file = r.0.join(".git/objects").join(&old[..2]).join(&old[2..]);
    std::fs::remove_file(file).unwrap();
    let found = tasks(&r.0).unwrap().unwrap().tasks;
    assert_eq!(found.len(), 2);
    let done = found.iter().find(|task| task.id == done).unwrap();
    // The step that ended it cannot be compared; an older change must not pass for the end.
    assert_eq!((done.state, done.ended_at), (State::Landed, None));
    assert!(done.created_at.is_some());
    assert!(row(&r, &other).created_at.is_some());
}

#[test]
fn a_history_that_was_shallow_is_read_again_once_it_is_whole() {
    let r = Repo::new();
    for title in ["a", "b", "c"] {
        r.run(&["task", "create", title]);
    }
    let copy = Repo::unregistered();
    let from = format!("file://{}", r.0.display());
    let state = "refs/stw/v2/state:refs/stw/v2/state";
    copy.git(&["fetch", "-q", "--depth=1", &from, state]);
    let dated = || {
        let found = tasks(&copy.0).unwrap().unwrap().tasks;
        assert_eq!(found.len(), 3);
        found
            .iter()
            .filter(|task| task.created_at.is_some())
            .count()
    };
    assert_eq!(dated(), 1);
    copy.git(&["fetch", "-q", "--unshallow", &from, state]);
    assert_eq!(dated(), 3);
}

#[test]
fn what_cannot_be_read_is_listed_as_unknown() {
    let r = Repo::new();
    let broken = r.run(&["task", "create", "broken"]);
    let claimed = r.run(&["task", "create", "claimed"]);
    let fine = r.run(&["task", "create", "fine"]);
    r.put(&Repo::path(&broken), b"not an object");
    r.put(&format!("claims/{claimed}.json"), b"{}");
    let b = row(&r, &broken);
    assert_eq!((b.state, b.title, b.stream), (State::Unknown, None, None));
    let c = row(&r, &claimed);
    assert_eq!(
        (c.state, c.title.as_deref()),
        (State::Unknown, Some("claimed"))
    );
    assert_eq!(row(&r, &fine).state, State::Created);
}

#[test]
fn a_claim_or_a_file_of_another_task_is_not_believed() {
    let r = Repo::new();
    let claimed = r.run(&["task", "create", "claimed"]);
    let other = r.run(&["task", "create", "other"]);
    let claim =
        format!(r#"{{"task":"{other}","actor":"a","generation":"g","base":"b","started_at":1}}"#);
    r.put(&format!("claims/{claimed}.json"), claim.as_bytes());
    let spec = format!("refs/stw/v2/state:{}", Repo::path(&other));
    let raw = r.git_in(&["cat-file", "blob", &spec], &[], None);
    let foreign = "ZZZZZZZZZZZZZZZZZZZZZ";
    r.put(&Repo::path(foreign), &raw);

    let c = row(&r, &claimed);
    assert_eq!((c.state, c.holder), (State::Unknown, None));
    let f = row(&r, foreign);
    assert_eq!((f.state, f.title), (State::Unknown, None));
}

#[test]
fn missing_older_metadata_commits_cost_only_the_creation_times() {
    let r = Repo::new();
    let older = r.run(&["task", "create", "older"]);
    let newer = r.run(&["task", "create", "newer"]);
    let shallow = Repo::unregistered();
    let from = format!("file://{}", r.0.display());
    let state = "refs/stw/v2/state:refs/stw/v2/state";
    shallow.git(&["fetch", "-q", "--depth", "1", &from, state]);
    let kept = row(&shallow, &newer);
    assert_eq!(
        (kept.state, kept.created_at.is_some()),
        (State::Created, true)
    );
    let cut = row(&shallow, &older);
    assert_eq!(
        (cut.state, cut.title.as_deref()),
        (State::Created, Some("older"))
    );
    assert_eq!((cut.created_at, cut.since), (None, None));
}

impl Repo {
    /// The state history again, each commit `age` seconds old, oldest first.
    fn redate(&self, ages: &[i64]) {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        let commits = self.git(&["rev-list", "--reverse", "refs/stw/v2/state"]);
        assert_eq!(commits.lines().count(), ages.len(), "{commits}");
        let mut parent: Option<String> = None;
        for (commit, age) in commits.lines().zip(ages) {
            let message = self.git(&["log", "-1", "--format=%B", commit]);
            let mut args = vec!["commit-tree".to_owned(), format!("{commit}^{{tree}}")];
            args.extend(["-m".to_owned(), message]);
            if let Some(parent) = &parent {
                args.extend(["-p".to_owned(), parent.clone()]);
            }
            let date = format!("@{} +0000", now - age);
            let out = Command::new("git")
                .current_dir(&self.0)
                .env("GIT_COMMITTER_DATE", date)
                .args(&args)
                .output()
                .unwrap();
            assert!(out.status.success(), "{out:?}");
            parent = Some(String::from_utf8(out.stdout).unwrap().trim().to_owned());
        }
        self.git(&["update-ref", "refs/stw/v2/state", &parent.unwrap()]);
    }
}

#[test]
fn each_recorded_event_of_the_last_hour_counts_once_for_its_task() {
    let r = Repo::new();
    let quiet = r.run(&["task", "create", "quiet"]);
    let busy = r.run(&["task", "create", "busy"]);
    let out = r.run(&["task", "start", &busy]);
    let worktree = PathBuf::from(out.split_once("  ").unwrap().1);
    std::fs::write(worktree.join("file"), "x").unwrap();
    let out = Command::new("git")
        .current_dir(&worktree)
        .args(["add", "file"])
        .status()
        .unwrap();
    assert!(out.success());
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&worktree)
        .env("STW_ACTOR", "starter")
        .args(["commit", "-m", "work", "file"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    // init, create, create, start, record: one Task is old, one commit comes from a clock ahead.
    r.redate(&[7300, 7200, 900, -500, 60]);
    assert_eq!(row(&r, &quiet).activity, Vec::<i64>::new());
    let row = row(&r, &busy);
    assert_eq!(row.activity.len(), 3, "{:?}", row.activity);
    assert!(row.activity.windows(2).all(|pair| pair[0] <= pair[1]));
}

#[test]
fn the_activity_walk_ends_after_a_thousand_commits() {
    let r = Repo::new();
    let task = r.run(&["task", "create", "deep"]);
    let mut stream = String::new();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    for n in 0..1000 {
        stream += &format!(
            "commit refs/stw/v2/state\ncommitter A <a@example.test> {now} +0000\ndata 1\nx\n"
        );
        if n == 0 {
            stream += "from refs/stw/v2/state^0\n";
        }
        stream += "\n";
    }
    r.git_in(&["fast-import", "--quiet"], &[], Some(stream.as_bytes()));
    let row = row(&r, &task);
    assert_eq!(row.activity, Vec::<i64>::new());
    assert!(row.created_at.is_some(), "creation is read past the limit");
}

/// Started, given `records` Records by plain Git, finished and saved; then taken onto the Stream or not.
fn finish(r: &Repo, title: &str, records: usize, onto_stream: bool) -> String {
    let id = r.run(&["task", "create", title]);
    let started = r.run(&["task", "start", &id, "--json"]);
    let tree = started.split("\"worktree\":\"").nth(1).unwrap();
    let tree = PathBuf::from(tree.split('"').next().unwrap());
    let in_tree = |program: &str, args: &[&str]| {
        let out = Command::new(program)
            .current_dir(&tree)
            .env("STW_ACTOR", "starter")
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?} {out:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    for n in 0..records {
        std::fs::write(tree.join(format!("{title}-{n}")), "x\n").unwrap();
        in_tree("git", &["add", "-A"]);
        in_tree("git", &["commit", "-q", "-m", "work"]);
    }
    in_tree(env!("CARGO_BIN_EXE_stw"), &["task", "finish", "--save"]);
    if onto_stream {
        let head = in_tree("git", &["rev-parse", "HEAD"]);
        r.git(&["merge", "-q", "--ff-only", &head]);
    }
    id
}

#[test]
fn a_finished_task_is_verified_once_and_again_when_its_objects_change_or_go() {
    let r = Repo::new();
    let on = finish(&r, "on", 2, true);
    let off = finish(&r, "off", 1, false);
    let look = || tasks(&r.0).unwrap().unwrap();
    let states = |found: &stw::overview::Overview| {
        [&on, &off].map(|id| {
            let task = found.tasks.iter().find(|task| &task.id == id).unwrap();
            (task.state, task.on_stream)
        })
    };
    let first = look();
    assert_eq!(first.verified, 2);
    assert_eq!(
        states(&first),
        [(State::Finished, true), (State::Finished, false)]
    );
    let second = look();
    assert_eq!((second.verified, second.reached), (0, 0));
    assert_eq!(states(&second), states(&first));

    // Three new commits on the Stream are all that is read for it.
    for _ in 0..3 {
        r.git(&["commit", "-q", "--allow-empty", "-m", "more"]);
    }
    assert_eq!((look().verified, look().reached), (0, 0));
    r.git(&["commit", "-q", "--allow-empty", "-m", "one"]);
    let moved = look();
    assert_eq!((moved.verified, moved.reached), (0, 1));
    // Taken back, the Task is not on it any more.
    r.git(&["reset", "-q", "--hard", "HEAD~5"]);
    assert_eq!(states(&look())[0], (State::Finished, false));

    // Changed evidence is checked again, and is not believed.
    let event = r.git(&[
        "ls-tree",
        "-r",
        "--name-only",
        "refs/stw/v2/state",
        &format!("finished/{off}/events"),
    ]);
    let spec = format!("refs/stw/v2/state:{event}");
    let original = r.git_in(&["cat-file", "blob", &spec], &[], None);
    let text = String::from_utf8(original.clone()).unwrap();
    r.put(
        &event,
        text.replace("\"version\":1", "\"version\":9").as_bytes(),
    );
    let changed = look();
    assert_eq!(changed.verified, 1);
    assert_eq!(states(&changed)[1].0, State::Unknown);
    r.put(&event, &original);
    assert_eq!(states(&look())[1].0, State::Finished);

    // So is evidence whose object is gone.
    let blob = r.git(&["rev-parse", &spec]);
    let file = r.0.join(".git/objects").join(&blob[..2]).join(&blob[2..]);
    std::fs::remove_file(file).unwrap();
    assert_eq!(states(&look())[1].0, State::Unknown);
}

/// Where Git keeps a loose object.
fn object_file(r: &Repo, id: &str) -> PathBuf {
    r.0.join(".git/objects").join(&id[..2]).join(&id[2..])
}

#[test]
fn a_finished_task_unreadable_for_a_missing_record_is_checked_again() {
    let r = Repo::new();
    let id = finish(&r, "off", 1, false);
    let head = r.git(&[
        "ls-tree",
        "-r",
        "--name-only",
        "refs/stw/v2/state",
        &format!("finished/{id}/events"),
    ]);
    let event = r.git(&["cat-file", "blob", &format!("refs/stw/v2/state:{head}")]);
    let head = event.split("\"head\":\"").nth(1).unwrap();
    let file = object_file(&r, &head[..40]);
    let aside = r.1.path().join("aside");
    std::fs::rename(&file, &aside).unwrap();
    assert_eq!(row(&r, &id).state, State::Unknown);
    std::fs::rename(&aside, &file).unwrap();
    let back = row(&r, &id);
    assert_eq!(back.state, State::Finished);
    assert!(back.recorded_at.is_some());
}

#[test]
fn a_record_that_the_metadata_does_not_reach_proves_no_finish() {
    let r = Repo::new();
    let id = finish(&r, "off", 1, false);
    assert_eq!(row(&r, &id).state, State::Finished);
    // The same metadata without the history that keeps the Record.
    let alone = r.git(&["commit-tree", "refs/stw/v2/state^{tree}", "-m", "x"]);
    r.git(&["update-ref", "refs/stw/v2/state", &alone]);
    assert_eq!(row(&r, &id).state, State::Unknown);
}
