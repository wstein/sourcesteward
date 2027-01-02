//! Generated histories of writing, copying, applying, cherry-picking, removing and handing over
//! Tasks. Records add a file of their own or change one line of a shared file, so that a copy can
//! have another context than its source, and some are copied from commits outside every Task. A
//! small model says who contributed to each Task: such a person must never be reported as
//! independent, and a person the model cannot connect with it must be. A change altered after a
//! cherry-pick without `-x` is the documented limit and is not generated.
#[path = "common/isolate.rs"]
mod isolate;

use std::collections::BTreeSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const PEOPLE: [&str; 3] = ["ada", "ben", "cleo"];
const STEPS: usize = 10;
const SEEDS: [u64; 6] = [
    0x9e3779b9, 0x2545f491, 0x6c078965, 0x5851f42d, 0x14057b7e,
    // relays a foreign or neighbouring change through a third Task
    3266489917,
];
/// Lines of the shared file that can change, each with an unchanged line between them.
const LINES: usize = 5;
/// Never does anything but vote.
const OUTSIDER: &str = "dora";

struct Random(u64);

impl Random {
    fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % limit as u64) as usize
    }
}

/// A Record, with everyone who had a part in it.
#[derive(Clone)]
struct Record {
    oid: String,
    /// The file it adds, or `line N` of the shared file.
    file: String,
    people: BTreeSet<&'static str>,
    /// Part of it comes from a commit that no Task made.
    unknown: bool,
}

struct Task {
    id: String,
    tree: PathBuf,
    holder: &'static str,
    /// Everyone who held it, and everyone behind what went into it.
    people: BTreeSet<&'static str>,
    unknown: bool,
    /// Everyone behind what was applied without a commit: part of every later Record.
    applied: BTreeSet<&'static str>,
    applied_unknown: bool,
    history: Vec<Record>,
    files: BTreeSet<String>,
    /// The Tasks it took something from.
    sources: BTreeSet<usize>,
}

struct Scene {
    dir: tempfile::TempDir,
    main: PathBuf,
    tasks: Vec<Task>,
    records: Vec<(usize, Record)>,
    /// Files that reached a Task with plain Git, which `stw` can only compare.
    picked: BTreeSet<String>,
    files: usize,
    story: Vec<String>,
}

impl Scene {
    fn git(&self, dir: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .current_dir(dir)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {output:?}\n{}",
            self.story.join("\n")
        );
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    fn stw(&self, dir: &Path, actor: &str, args: &[&str]) -> std::process::Output {
        Command::new(env!("CARGO_BIN_EXE_stw"))
            .current_dir(dir)
            .env("STW_ACTOR", actor)
            .env("STW_TASK_WORKTREES", self.dir.path().join("worktrees"))
            .args(args)
            .output()
            .unwrap()
    }

    fn run(&self, dir: &Path, actor: &str, args: &[&str]) -> String {
        let output = self.stw(dir, actor, args);
        assert!(
            output.status.success(),
            "stw {args:?}: {output:?}\n{}",
            self.story.join("\n")
        );
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join("repo");
        std::fs::create_dir(&main).unwrap();
        let mut scene = Self {
            dir,
            main,
            tasks: Vec::new(),
            records: Vec::new(),
            picked: BTreeSet::new(),
            files: 0,
            story: Vec::new(),
        };
        scene.git(&scene.main, &["init", "-b", "main"]);
        scene.git(&scene.main, &["config", "user.name", "Example"]);
        scene.git(
            &scene.main,
            &["config", "user.email", "example@example.test"],
        );
        let lines: String = (0..2 * LINES)
            .map(|line| format!("line {line}\n"))
            .collect();
        std::fs::write(scene.main.join("shared"), lines).unwrap();
        scene.git(&scene.main, &["add", "shared"]);
        scene.git(&scene.main, &["commit", "-m", "base"]);
        scene.run(&scene.main, PEOPLE[0], &["init"]);
        for person in PEOPLE {
            let started: serde_json::Value = serde_json::from_str(&scene.run(
                &scene.main,
                person,
                &["task", "create", person, "--start", "--json"],
            ))
            .unwrap();
            scene.tasks.push(Task {
                id: started["id"].as_str().unwrap().to_owned(),
                tree: PathBuf::from(started["worktree"].as_str().unwrap()),
                holder: person,
                people: BTreeSet::from([person]),
                unknown: false,
                applied: BTreeSet::new(),
                applied_unknown: false,
                history: Vec::new(),
                files: BTreeSet::new(),
                sources: BTreeSet::new(),
            });
        }
        // an own Record first, so that no copy is a fast-forward
        for task in 0..PEOPLE.len() {
            scene.write(task);
        }
        scene
    }

    fn commit(&mut self, task: usize, message: &str) -> String {
        let (tree, holder) = (self.tasks[task].tree.clone(), self.tasks[task].holder);
        self.run(&tree, holder, &["commit", "-m", message]);
        self.git(&tree, &["rev-parse", "HEAD"])
    }

    /// Who has a part in a new Record of `task` besides what it is taken from.
    fn makers(&self, task: usize) -> BTreeSet<&'static str> {
        let mut people = self.tasks[task].applied.clone();
        people.insert(self.tasks[task].holder);
        people
    }

    fn hold(&mut self, task: usize, record: Record) {
        let own = &mut self.tasks[task];
        own.people.extend(record.people.iter().copied());
        own.unknown |= record.unknown;
        own.files.insert(record.file.clone());
        own.history.push(record.clone());
        self.records.push((task, record));
    }

    /// A new Record of `task` with what it applied before and what it is taken from.
    fn made(&self, task: usize, oid: String, file: String, from: Option<&Record>) -> Record {
        let mut people = self.makers(task);
        let mut unknown = self.tasks[task].applied_unknown;
        if let Some(from) = from {
            people.extend(from.people.iter().copied());
            unknown |= from.unknown;
        }
        Record {
            oid,
            file,
            people,
            unknown,
        }
    }

    fn tree(&self, task: usize) -> (PathBuf, &'static str) {
        (self.tasks[task].tree.clone(), self.tasks[task].holder)
    }

    /// Change line `at` of the shared file in `tree`.
    fn set_line(&self, tree: &Path, at: &str, text: &str) {
        let at: usize = at.strip_prefix("line ").unwrap().parse().unwrap();
        let mut lines: Vec<String> = std::fs::read_to_string(tree.join("shared"))
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect();
        lines[2 * at] = text.to_owned();
        std::fs::write(tree.join("shared"), lines.join("\n") + "\n").unwrap();
    }

    fn write(&mut self, task: usize) {
        self.files += 1;
        let file = format!("f{}", self.files);
        let (tree, holder) = self.tree(task);
        std::fs::write(tree.join(&file), format!("{file}\n")).unwrap();
        self.run(&tree, holder, &["add", "--", &file]);
        self.story.push(format!("{holder}@{task} write {file}"));
        let oid = self.commit(task, &file);
        let record = self.made(task, oid, file, None);
        self.hold(task, record);
    }

    /// Change a line of the shared file that nobody has changed yet.
    fn write_any_line(&mut self, task: usize, random: &mut Random) {
        let open: Vec<String> = (0..LINES)
            .map(|at| format!("line {at}"))
            .filter(|line| self.records.iter().all(|(_, record)| record.file != *line))
            .collect();
        if open.is_empty() {
            return self.write(task);
        }
        let file = open[random.below(open.len())].clone();
        self.write_line(task, file);
    }

    fn write_line(&mut self, task: usize, file: String) {
        let (tree, holder) = self.tree(task);
        self.story.push(format!("{holder}@{task} write {file}"));
        self.set_line(&tree, &file, &format!("{holder} wrote"));
        self.run(&tree, holder, &["add", "--", "shared"]);
        let oid = self.commit(task, &file);
        let record = self.made(task, oid, file, None);
        self.hold(task, record);
    }

    /// A change that is copied beside a neighbouring one, so that the copy has another context
    /// than its source, and then taken on by a third Task.
    fn relay(&mut self, task: usize, random: &mut Random) {
        let unused: Vec<usize> = (1..LINES)
            .filter(|at| {
                [at - 1, *at].iter().all(|at| {
                    let line = format!("line {at}");
                    self.records.iter().all(|(_, record)| record.file != line)
                })
            })
            .collect();
        if unused.is_empty() {
            return self.follow(task, random);
        }
        let at = unused[random.below(unused.len())];
        let (copier, last) = ((task + 1) % PEOPLE.len(), (task + 2) % PEOPLE.len());
        self.write_line(task, format!("line {}", at - 1));
        let source = self.tasks[task].history.last().unwrap().clone();
        self.write_line(copier, format!("line {at}"));
        self.copy(copier, task, source, false);
        self.follow_from(last, copier);
    }

    /// A Record whose file `task` does not have.
    fn source(&self, task: usize, random: &mut Random) -> Option<(usize, Record)> {
        let open: Vec<&(usize, Record)> = self
            .records
            .iter()
            .filter(|(_, record)| !self.tasks[task].files.contains(&record.file))
            .collect();
        (!open.is_empty()).then(|| open[random.below(open.len())].clone())
    }

    /// `record copy` or `git cherry-pick -x`.
    fn take(&mut self, task: usize, random: &mut Random, with_git: bool) {
        if let Some((from, source)) = self.source(task, random) {
            self.copy(task, from, source, with_git);
        }
    }

    fn copy(&mut self, task: usize, from: usize, source: Record, with_git: bool) {
        let (tree, holder) = self.tree(task);
        self.story.push(format!(
            "{holder}@{task} {} {} of {from}",
            if with_git { "pick" } else { "copy" },
            source.file
        ));
        // refreshes the stat data that a commit through stw leaves empty in the index
        self.git(&tree, &["status", "--porcelain"]);
        if with_git {
            self.git(&tree, &["cherry-pick", "-x", &source.oid]);
            self.picked.insert(source.file.clone());
        } else {
            self.run(&tree, holder, &["record", "copy", &source.oid]);
        }
        let oid = self.git(&tree, &["rev-parse", "HEAD"]);
        let record = self.made(task, oid, source.file.clone(), Some(&source));
        self.tasks[task].sources.insert(from);
        self.hold(task, record);
        if with_git {
            // `stw` takes a Git commit over with the next command that writes the Task
            self.write(task);
        }
    }

    fn patch(&self, oid: &str) -> String {
        let diff = self.git(&self.main, &["show", oid]);
        let mut child = Command::new("git")
            .current_dir(&self.main)
            .args(["patch-id", "--stable"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        writeln!(child.stdin.take().unwrap(), "{diff}").unwrap();
        let output = child.wait_with_output().unwrap();
        String::from_utf8(output.stdout).unwrap()[..40].to_owned()
    }

    /// `git cherry-pick` of everything another Task has that this one lacks, without `-x`
    /// where the change stays the same.
    fn follow(&mut self, task: usize, random: &mut Random) {
        let from = (task + 1 + random.below(PEOPLE.len() - 1)) % PEOPLE.len();
        self.follow_from(task, from);
    }

    fn follow_from(&mut self, task: usize, from: usize) {
        let mut taken = false;
        for source in self.tasks[from].history.clone() {
            if self.tasks[task].files.contains(&source.file) {
                continue;
            }
            let (tree, holder) = self.tree(task);
            self.story
                .push(format!("{holder}@{task} follow {} of {from}", source.file));
            self.git(&tree, &["status", "--porcelain"]);
            self.git(&tree, &["cherry-pick", &source.oid]);
            let mut oid = self.git(&tree, &["rev-parse", "HEAD"]);
            if self.patch(&oid) != self.patch(&source.oid) {
                let message = format!(
                    "{}\n\n(cherry picked from commit {})",
                    source.file, source.oid
                );
                self.git(&tree, &["commit", "--amend", "-qm", &message]);
                oid = self.git(&tree, &["rev-parse", "HEAD"]);
            }
            self.picked.insert(source.file.clone());
            let record = self.made(task, oid, source.file.clone(), Some(&source));
            self.tasks[task].sources.insert(from);
            self.hold(task, record);
            taken = true;
        }
        if taken {
            self.write(task);
        }
    }

    /// `record copy` of a commit that no Task made, which another Task then takes on.
    fn foreign(&mut self, task: usize, random: &mut Random) {
        self.files += 1;
        let file = format!("g{}", self.files);
        let main = self.main.clone();
        self.git(&main, &["checkout", "-q", "--detach"]);
        std::fs::write(main.join(&file), format!("{file}\n")).unwrap();
        self.git(&main, &["add", &file]);
        self.git(&main, &["commit", "-qm", &file]);
        let source = self.git(&main, &["rev-parse", "HEAD"]);
        self.git(&main, &["checkout", "-q", "main"]);
        let (tree, holder) = self.tree(task);
        self.story.push(format!("{holder}@{task} foreign {file}"));
        self.git(&tree, &["status", "--porcelain"]);
        self.run(&tree, holder, &["record", "copy", &source]);
        let oid = self.git(&tree, &["rev-parse", "HEAD"]);
        let mut record = self.made(task, oid, file, None);
        record.unknown = true;
        self.hold(task, record);
        self.follow_from(
            (task + 1 + random.below(PEOPLE.len() - 1)) % PEOPLE.len(),
            task,
        );
    }

    /// Change what the last Record of the Task holds, with `stw` or with Git alone.
    fn amend(&mut self, task: usize, random: &mut Random) {
        let (tree, holder) = self.tree(task);
        let head = self.git(&tree, &["rev-parse", "HEAD"]);
        let Some(last) = self.tasks[task]
            .history
            .last()
            .filter(|record| record.oid == head)
            .cloned()
        else {
            return;
        };
        if !last.file.starts_with("line ") && !tree.join(&last.file).exists() {
            return;
        }
        self.files += 1;
        let text = format!("{holder} amended {}", self.files);
        let path = if last.file.starts_with("line ") {
            self.set_line(&tree, &last.file, &text);
            "shared".to_owned()
        } else {
            std::fs::write(tree.join(&last.file), text + "\n").unwrap();
            last.file.clone()
        };
        let how = ["stw", "git", "fixup"][random.below(3)];
        self.story
            .push(format!("{holder}@{task} amend {} {how}", last.file));
        self.run(&tree, holder, &["add", "--", &path]);
        match how {
            "stw" => {
                self.run(&tree, holder, &["amend"]);
            }
            "git" => {
                self.git(&tree, &["commit", "--amend", "--no-edit", "-qa"]);
            }
            _ => {
                self.git(&tree, &["commit", "-qa", "--fixup=HEAD"]);
                self.git(
                    &tree,
                    &[
                        "-c",
                        "sequence.editor=true",
                        "rebase",
                        "-q",
                        "-i",
                        "--autosquash",
                        "HEAD~2",
                    ],
                );
            }
        }
        let oid = self.git(&tree, &["rev-parse", "HEAD"]);
        let record = self.made(task, oid, last.file.clone(), Some(&last));
        self.tasks[task].history.pop();
        self.hold(task, record);
        if how != "stw" {
            // `stw` takes a Git commit over with the next command that writes the Task
            self.write(task);
        }
    }

    /// `record copy --no-commit`, an edit, and a commit.
    fn apply(&mut self, task: usize, random: &mut Random) {
        let Some((from, source)) = self.source(task, random) else {
            return;
        };
        let (tree, holder) = self.tree(task);
        self.story
            .push(format!("{holder}@{task} apply {} of {from}", source.file));
        self.git(&tree, &["status", "--porcelain"]);
        self.run(
            &tree,
            holder,
            &["record", "copy", &source.oid, "--no-commit"],
        );
        let own = &mut self.tasks[task];
        own.applied.extend(source.people.iter().copied());
        own.applied_unknown |= source.unknown;
        own.sources.insert(from);
        self.files += 1;
        let text = format!("{holder} edited {}", self.files);
        if source.file.starts_with("line ") {
            self.set_line(&tree, &source.file, &text);
            self.run(&tree, holder, &["add", "--", "shared"]);
        } else {
            std::fs::write(tree.join(&source.file), text + "\n").unwrap();
            self.run(&tree, holder, &["add", "--", &source.file]);
        }
        let oid = self.commit(task, &format!("apply {}", source.file));
        let record = self.made(task, oid, source.file.clone(), Some(&source));
        self.hold(task, record);
    }

    /// Remove one file of the Task again; who wrote it stays a contributor.
    fn remove(&mut self, task: usize, random: &mut Random) {
        let (tree, holder) = self.tree(task);
        let files: Vec<String> = self.tasks[task]
            .files
            .iter()
            .filter(|file| tree.join(file).exists())
            .cloned()
            .collect();
        if files.is_empty() {
            return;
        }
        let file = files[random.below(files.len())].clone();
        self.story.push(format!("{holder}@{task} remove {file}"));
        self.git(&tree, &["rm", "-q", "--", &file]);
        // two removals of one file would be one change
        self.files += 1;
        let marker = format!("r{}", self.files);
        std::fs::write(tree.join(&marker), &marker).unwrap();
        self.run(&tree, holder, &["add", "--", &marker]);
        self.commit(task, &format!("remove {file}"));
        self.tasks[task].files.remove(&file);
    }

    /// For each Task, everyone `stw` may connect with it, and whether it may be unknown. A
    /// change made with plain Git is only compared, so it joins the Tasks that hold it.
    fn reach(&self) -> Vec<(BTreeSet<&'static str>, bool)> {
        let mut reach: Vec<(BTreeSet<&'static str>, bool)> = self
            .tasks
            .iter()
            .map(|task| (task.people.clone(), task.unknown))
            .collect();
        loop {
            let before = reach.clone();
            for (task, own) in self.tasks.iter().enumerate() {
                let mut from = own.sources.clone();
                for (other, theirs) in self.tasks.iter().enumerate() {
                    if own.history.iter().any(|record| {
                        self.picked.contains(&record.file)
                            && theirs.history.iter().any(|same| same.file == record.file)
                    }) {
                        from.insert(other);
                    }
                }
                for other in from {
                    let (people, unknown) = before[other].clone();
                    reach[task].0.extend(people);
                    reach[task].1 |= unknown;
                }
            }
            if reach == before {
                return reach;
            }
        }
    }

    /// Give the Task to another person. There is no command for it yet, so the Claim in the
    /// State is rewritten.
    fn hand_over(&mut self, task: usize, random: &mut Random) {
        let person = PEOPLE[random.below(PEOPLE.len())];
        let id = self.tasks[task].id.clone();
        self.story.push(format!("{person} takes over {task}"));
        let path = format!("claims/{id}.json");
        let state = self.git(&self.main, &["rev-parse", "refs/stw/v2/state"]);
        let mut claim: serde_json::Value =
            serde_json::from_str(&self.git(&self.main, &["show", &format!("{state}:{path}")]))
                .unwrap();
        if claim["actor"] == person {
            return;
        }
        claim["actor"] = person.into();
        let file = self.dir.path().join("claim.json");
        std::fs::write(&file, serde_json::to_vec(&claim).unwrap()).unwrap();
        let blob = self.git(&self.main, &["hash-object", "-w", file.to_str().unwrap()]);
        let index = self.dir.path().join("claim-index");
        let git = |args: &[&str]| {
            let output = Command::new("git")
                .current_dir(&self.main)
                .env("GIT_INDEX_FILE", &index)
                .args(args)
                .output()
                .unwrap();
            assert!(output.status.success(), "git {args:?}: {output:?}");
            String::from_utf8(output.stdout).unwrap().trim().to_owned()
        };
        git(&["read-tree", &state]);
        git(&[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("100644,{blob},{path}"),
        ]);
        let tree = git(&["write-tree"]);
        let next = git(&["commit-tree", &tree, "-p", &state, "-m", "fixture claim"]);
        git(&["update-ref", "refs/stw/v2/state", &next, &state]);
        self.tasks[task].holder = person;
        self.tasks[task].people.insert(person);
        // the new holder adds work, so that the history says they had it
        self.write(task);
    }

    /// Save every Task and let every person vote on it.
    fn check(&mut self) {
        let reach = self.reach();
        for task in 0..self.tasks.len() {
            let (tree, holder) = (self.tasks[task].tree.clone(), self.tasks[task].holder);
            let saved: serde_json::Value = serde_json::from_str(&self.run(
                &tree,
                holder,
                &["task", "finish", "--save", "--json"],
            ))
            .unwrap();
            let revision = saved["result"].as_str().unwrap().to_owned();
            for person in PEOPLE.into_iter().chain([OUTSIDER]) {
                self.run(
                    &self.main,
                    person,
                    &["review", "start", &revision, "--no-worktree"],
                );
                let vote: serde_json::Value = serde_json::from_str(&self.run(
                    &self.main,
                    person,
                    &[
                        "review",
                        "finish",
                        "--revision",
                        &revision,
                        "--vote=+2",
                        "-m",
                        "checked",
                        "--json",
                    ],
                ))
                .unwrap();
                let told = || format!("{person}, Task {task}: {vote}\n{}", self.story.join("\n"));
                if self.tasks[task].people.contains(person) || self.tasks[task].unknown {
                    assert_ne!(vote["independent"], true, "{}", told());
                } else if !reach[task].0.contains(person) && !reach[task].1 {
                    // the rule must not be met by calling nobody independent
                    assert_eq!(vote["independent"], true, "{}", told());
                }
            }
        }
    }
}

#[test]
fn a_contributor_is_never_reported_independent() {
    for seed in SEEDS {
        let mut random = Random(seed);
        let mut scene = Scene::new();
        for _ in 0..STEPS {
            let task = random.below(PEOPLE.len());
            match random.below(20) {
                0 => scene.write(task),
                1..=2 => scene.write_any_line(task, &mut random),
                3 => scene.relay(task, &mut random),
                4..=6 => scene.take(task, &mut random, false),
                7 => scene.take(task, &mut random, true),
                8..=9 => scene.follow(task, &mut random),
                10..=11 => scene.apply(task, &mut random),
                12 => scene.remove(task, &mut random),
                13 => scene.foreign(task, &mut random),
                14 => scene.amend(task, &mut random),
                // a copy that is changed and then taken on by another Task
                15..=17 => {
                    scene.take(task, &mut random, false);
                    scene.amend(task, &mut random);
                    scene.follow_from((task + 1 + random.below(2)) % PEOPLE.len(), task);
                }
                _ => scene.hand_over(task, &mut random),
            }
        }
        scene.check();
    }
}
