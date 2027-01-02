//! Generated histories of writing, copying, applying, cherry-picking, removing and handing over
//! Tasks. A small model says who contributed to each Task; a reviewer the model names must never
//! be reported as independent. A change altered after a cherry-pick without `-x` is the documented
//! limit and is not generated.
#[path = "common/isolate.rs"]
mod isolate;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

const PEOPLE: [&str; 3] = ["ada", "ben", "cleo"];
const STEPS: usize = 8;
const SEEDS: [u64; 5] = [0x9e3779b9, 0x2545f491, 0x6c078965, 0x5851f42d, 0x14057b7e];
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

/// A Record that adds one file, with everyone who had a part in it.
#[derive(Clone)]
struct Record {
    oid: String,
    file: String,
    people: BTreeSet<&'static str>,
}

struct Task {
    id: String,
    tree: PathBuf,
    holder: &'static str,
    /// Everyone who held it, and everyone behind what went into it.
    people: BTreeSet<&'static str>,
    /// Everyone behind what was applied without a commit: part of every later Record.
    applied: BTreeSet<&'static str>,
    files: BTreeSet<String>,
}

struct Scene {
    dir: tempfile::TempDir,
    main: PathBuf,
    tasks: Vec<Task>,
    records: Vec<Record>,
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
            files: 0,
            story: Vec::new(),
        };
        scene.git(&scene.main, &["init", "-b", "main"]);
        scene.git(&scene.main, &["config", "user.name", "Example"]);
        scene.git(
            &scene.main,
            &["config", "user.email", "example@example.test"],
        );
        scene.git(&scene.main, &["commit", "--allow-empty", "-m", "base"]);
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
                applied: BTreeSet::new(),
                files: BTreeSet::new(),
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
        own.files.insert(record.file.clone());
        self.records.push(record);
    }

    fn write(&mut self, task: usize) {
        self.files += 1;
        let file = format!("f{}", self.files);
        let (tree, holder) = (self.tasks[task].tree.clone(), self.tasks[task].holder);
        std::fs::write(tree.join(&file), format!("{file}\n")).unwrap();
        self.run(&tree, holder, &["add", "--", &file]);
        self.story.push(format!("{holder}@{task} write {file}"));
        let people = self.makers(task);
        let oid = self.commit(task, &file);
        self.hold(task, Record { oid, file, people });
    }

    /// A Record whose file `task` does not have.
    fn source(&self, task: usize, random: &mut Random) -> Option<Record> {
        let open: Vec<&Record> = self
            .records
            .iter()
            .filter(|record| !self.tasks[task].files.contains(&record.file))
            .collect();
        (!open.is_empty()).then(|| open[random.below(open.len())].clone())
    }

    /// `record copy` or `git cherry-pick -x`.
    fn take(&mut self, task: usize, random: &mut Random, with_git: bool) {
        let Some(source) = self.source(task, random) else {
            return;
        };
        let (tree, holder) = (self.tasks[task].tree.clone(), self.tasks[task].holder);
        self.story.push(format!(
            "{holder}@{task} {} {}",
            if with_git { "pick" } else { "copy" },
            source.file
        ));
        // refreshes the stat data that a commit through stw leaves empty in the index
        self.git(&tree, &["status", "--porcelain"]);
        if with_git {
            self.git(&tree, &["cherry-pick", "-x", &source.oid]);
        } else {
            self.run(&tree, holder, &["record", "copy", &source.oid]);
        }
        let oid = self.git(&tree, &["rev-parse", "HEAD"]);
        let mut people = self.makers(task);
        people.extend(source.people.iter().copied());
        self.hold(
            task,
            Record {
                oid,
                file: source.file,
                people,
            },
        );
    }

    /// `record copy --no-commit`, an edit, and a commit.
    fn apply(&mut self, task: usize, random: &mut Random) {
        let Some(source) = self.source(task, random) else {
            return;
        };
        let (tree, holder) = (self.tasks[task].tree.clone(), self.tasks[task].holder);
        self.story
            .push(format!("{holder}@{task} apply {}", source.file));
        self.git(&tree, &["status", "--porcelain"]);
        self.run(
            &tree,
            holder,
            &["record", "copy", &source.oid, "--no-commit"],
        );
        self.tasks[task]
            .applied
            .extend(source.people.iter().copied());
        std::fs::write(tree.join(&source.file), format!("{holder} edited\n")).unwrap();
        self.run(&tree, holder, &["add", "--", &source.file]);
        let people = self.makers(task);
        let oid = self.commit(task, &format!("apply {}", source.file));
        self.hold(
            task,
            Record {
                oid,
                file: source.file,
                people,
            },
        );
    }

    /// Remove one file of the Task again; who wrote it stays a contributor.
    fn remove(&mut self, task: usize, random: &mut Random) {
        let files: Vec<String> = self.tasks[task].files.iter().cloned().collect();
        if files.is_empty() {
            return;
        }
        let file = files[random.below(files.len())].clone();
        let (tree, holder) = (self.tasks[task].tree.clone(), self.tasks[task].holder);
        self.story.push(format!("{holder}@{task} remove {file}"));
        self.git(&tree, &["rm", "-q", "--", &file]);
        self.commit(task, &format!("remove {file}"));
        self.tasks[task].files.remove(&file);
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
                if self.tasks[task].people.contains(person) {
                    assert_ne!(
                        vote["independent"],
                        true,
                        "{person} contributed to Task {task}: {vote}\n{}",
                        self.story.join("\n")
                    );
                } else if person == OUTSIDER {
                    // the rule must not be met by calling nobody independent
                    assert_eq!(
                        vote["independent"],
                        true,
                        "{vote}\n{}",
                        self.story.join("\n")
                    );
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
            match random.below(12) {
                0 => scene.write(task),
                1..=3 => scene.take(task, &mut random, false),
                4..=5 => scene.take(task, &mut random, true),
                6..=8 => scene.apply(task, &mut random),
                9..=10 => scene.remove(task, &mut random),
                _ => scene.hand_over(task, &mut random),
            }
        }
        scene.check();
    }
}
