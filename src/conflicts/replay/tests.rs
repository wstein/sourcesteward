use std::path::Path;
use std::process::Command;

use super::*;
use crate::replay::{replay_range, sandbox};

/// What a file of a commit holds: `None` deletes it.
type Files<'a> = &'a [(&'a str, Option<&'a str>)];

struct Fx {
    dir: tempfile::TempDir,
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args(["-c", "user.name=T", "-c", "user.email=t@example.com"])
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "{args:?} {out:?}");
    String::from_utf8_lossy(&out.stdout).trim_end().to_string()
}

impl Fx {
    fn new(files: Files) -> (Self, ObjectId) {
        let dir = tempfile::tempdir().unwrap();
        git(dir.path(), &["init", "-q", "-b", "main"]);
        let fx = Self { dir };
        let base = fx.commit("base", files);
        (fx, base)
    }

    fn commit(&self, message: &str, files: Files) -> ObjectId {
        for (path, content) in files {
            let full = self.dir.path().join(path);
            match content {
                None => std::fs::remove_file(full).unwrap(),
                Some(content) => {
                    std::fs::create_dir_all(full.parent().unwrap()).unwrap();
                    std::fs::write(full, content).unwrap();
                }
            }
        }
        git(self.dir.path(), &["add", "-A"]);
        git(
            self.dir.path(),
            &["commit", "-q", "--allow-empty", "-m", message],
        );
        ObjectId::from_hex(git(self.dir.path(), &["rev-parse", "HEAD"]).as_bytes()).unwrap()
    }

    /// The work: the commits on `base`; then `onto`: one commit on `base`. Replays the work onto it.
    fn try_replay(
        &self,
        base: ObjectId,
        work: &[Files],
        onto: Files,
    ) -> Result<Replayed, ReplayError> {
        let mut tip = base;
        for (i, files) in work.iter().enumerate() {
            tip = self.commit(&format!("work {}", i + 1), files);
        }
        git(self.dir.path(), &["checkout", "-q", &base.to_string()]);
        let onto = self.commit("upstream", onto);
        let repo = gix::open(self.dir.path()).unwrap();
        let mem = sandbox(&repo).unwrap();
        let committer = Signature {
            name: "C".into(),
            email: "c@example.com".into(),
            time: gix::date::Time::new(1_700_000_000, 0),
        };
        let (kept, new_tip) = replay_keeping(&mem, onto, base, tip, &committer)?;
        Ok(Replayed {
            mem,
            kept,
            tip: new_tip,
            old_tip: tip,
            onto,
            committer,
        })
    }

    /// The path that is named when the replay refuses; nothing of it was written.
    fn refused(&self, base: ObjectId, work: &[Files], onto: Files) -> String {
        match self.try_replay(base, work, onto) {
            Err(ReplayError::Unsupported(path, _)) => path,
            other => panic!("not refused: {:?}", other.map(|r| r.kept)),
        }
    }

    fn replay(&self, base: ObjectId, work: &[Files], onto: Files) -> Replayed {
        self.try_replay(base, work, onto).unwrap()
    }
}

struct Replayed {
    mem: gix::Repository,
    kept: Vec<Kept>,
    tip: ObjectId,
    old_tip: ObjectId,
    onto: ObjectId,
    committer: Signature,
}

impl Replayed {
    fn file(&self, commit: usize, path: &str) -> Option<String> {
        let tree = tree_of(&self.mem, self.kept[commit].new.unwrap()).unwrap();
        entry(&self.mem, tree, path.as_bytes())
            .unwrap()
            .map(|side| {
                String::from_utf8_lossy(&self.mem.find_blob(side.oid).unwrap().data).into_owned()
            })
    }

    fn files(&self, commit: usize) -> Vec<String> {
        let tree = tree_of(&self.mem, self.kept[commit].new.unwrap()).unwrap();
        let empty = self.mem.write_object(gix::objs::Tree::empty()).unwrap();
        let mut names: Vec<String> = added(&self.mem, empty.detach(), tree)
            .unwrap()
            .iter()
            .map(ToString::to_string)
            .collect();
        names.sort();
        names
    }

    fn open(&self, commit: usize) -> Vec<(String, Kind, bool, usize)> {
        self.kept[commit]
            .open
            .iter()
            .map(|o| (o.path.to_string(), o.kind, o.view, o.terms.terms().len()))
            .collect()
    }
}

fn row(path: &str, kind: Kind, view: bool, terms: usize) -> (String, Kind, bool, usize) {
    (path.to_string(), kind, view, terms)
}

const FILE: &str = "one\ntwo\nthree\nfour\nfive\nsix\nseven\n";

#[test]
fn a_clean_range_comes_out_as_the_plain_replay_makes_it() {
    let (fx, base) = Fx::new(&[("f", Some(FILE))]);
    let changed = FILE.replace("one", "ONE");
    let r = fx.replay(
        base,
        &[&[("f", Some(&changed))], &[("g", Some("g\n"))]],
        &[("h", Some("h\n"))],
    );
    let plain = replay_range(&r.mem, r.onto, base, r.old_tip, &r.committer).unwrap();
    assert_eq!(r.tip, plain.tip);
    assert!(r.kept.iter().all(|k| k.open.is_empty() && k.new.is_some()));
}

#[test]
fn a_conflict_is_a_view_in_its_commit_and_stays_open_in_the_next() {
    let (fx, base) = Fx::new(&[("f", Some(FILE))]);
    let (own, theirs) = (FILE.replace("two", "mine"), FILE.replace("two", "upstream"));
    let r = fx.replay(
        base,
        &[&[("f", Some(&own))], &[("g", Some("g\n"))]],
        &[("f", Some(&theirs))],
    );
    assert_eq!(r.open(0), [row("f", Kind::Text, true, 3)]);
    assert_eq!(r.open(1), [row("f", Kind::Text, true, 3)]);
    let shown = r.file(0, "f").unwrap();
    assert!(shown.contains("STW conflict 1 of 1"), "{shown}");
    assert!(
        shown.contains("mine") && shown.contains("upstream"),
        "{shown}"
    );
    assert_eq!(r.file(1, "f").unwrap(), shown);
    assert_eq!(r.file(1, "g").unwrap(), "g\n");
    assert_eq!(r.kept[0].parent, r.onto);
    assert_eq!(r.kept[1].parent, r.kept[0].new.unwrap());
}

#[test]
fn a_later_change_of_the_file_is_added_to_the_formula_and_not_to_the_view() {
    let (fx, base) = Fx::new(&[("f", Some(FILE))]);
    let (own, theirs) = (FILE.replace("two", "mine"), FILE.replace("two", "upstream"));
    let more = own.replace("six", "SIX");
    let r = fx.replay(
        base,
        &[&[("f", Some(&own))], &[("f", Some(&more))]],
        &[("f", Some(&theirs))],
    );
    // what the first commit added and the second built on cancels
    assert_eq!(r.open(1), [row("f", Kind::Text, true, 3)]);
    let shown = r.file(1, "f").unwrap();
    assert_eq!(shown.matches("STW conflict").count(), 1, "{shown}");
    assert!(shown.contains("SIX\n"), "{shown}");
}

#[test]
fn a_later_commit_that_takes_the_change_back_settles_the_path() {
    let (fx, base) = Fx::new(&[("f", Some(FILE))]);
    let (own, theirs) = (FILE.replace("two", "mine"), FILE.replace("two", "upstream"));
    let r = fx.replay(
        base,
        &[&[("f", Some(&own))], &[("f", Some(FILE))]],
        &[("f", Some(&theirs))],
    );
    assert_eq!(r.open(1), []);
    assert_eq!(r.file(1, "f").unwrap(), theirs);
}

#[test]
fn a_binary_conflict_keeps_the_file_of_the_new_base() {
    let (fx, base) = Fx::new(&[("b", Some("\0base"))]);
    let r = fx.replay(
        base,
        &[&[("b", Some("\0mine"))], &[("b", Some("\0more"))]],
        &[("b", Some("\0upstream"))],
    );
    assert_eq!(r.open(0), [row("b", Kind::Binary, false, 3)]);
    assert_eq!(r.open(1), [row("b", Kind::Binary, false, 5)]);
    assert_eq!(r.file(0, "b").unwrap(), "\0upstream");
    assert_eq!(r.file(1, "b").unwrap(), "\0upstream");
    let last = r.kept[1].open[0]
        .terms
        .terms()
        .last()
        .unwrap()
        .side
        .unwrap();
    assert_eq!(r.mem.find_blob(last.oid).unwrap().data, b"\0more");
}

#[test]
fn a_change_against_a_deletion_keeps_what_the_new_base_has() {
    let (fx, base) = Fx::new(&[("f", Some(FILE)), ("keep", Some("k\n"))]);
    let own = FILE.replace("two", "mine");
    let r = fx.replay(base, &[&[("f", Some(&own))]], &[("f", None)]);
    assert_eq!(r.open(0), [row("f", Kind::ModifyDelete, false, 3)]);
    assert_eq!(r.file(0, "f"), None);

    let (fx, base) = Fx::new(&[("f", Some(FILE)), ("keep", Some("k\n"))]);
    let r = fx.replay(base, &[&[("f", None)]], &[("f", Some(&own))]);
    assert_eq!(r.open(0), [row("f", Kind::ModifyDelete, false, 3)]);
    assert_eq!(r.file(0, "f").unwrap(), own);
}

#[test]
fn two_new_files_of_one_name_are_shown_together() {
    let (fx, base) = Fx::new(&[("keep", Some("k\n"))]);
    let r = fx.replay(
        base,
        &[&[("n", Some("mine\n"))]],
        &[("n", Some("upstream\n"))],
    );
    assert_eq!(r.open(0), [row("n", Kind::AddAdd, true, 3)]);
    let shown = r.file(0, "n").unwrap();
    assert!(
        shown.contains("mine") && shown.contains("upstream"),
        "{shown}"
    );
}

#[test]
fn a_folder_against_a_file_leaves_the_file_of_the_new_base() {
    let (fx, base) = Fx::new(&[("keep", Some("k\n"))]);
    let r = fx.replay(
        base,
        &[&[("d/f", Some("mine\n"))]],
        &[("d", Some("upstream\n"))],
    );
    assert_eq!(r.files(0), ["d", "keep"]);
    assert!(r.kept[0].open.iter().all(|o| !o.view));
    assert!(r.kept[0].open.iter().any(|o| o.path == "d/f"));
}

#[test]
fn deleting_a_file_that_is_in_conflict_keeps_it_open() {
    let (fx, base) = Fx::new(&[("f", Some(FILE)), ("keep", Some("k\n"))]);
    let (own, theirs) = (FILE.replace("two", "mine"), FILE.replace("two", "upstream"));
    let r = fx.replay(
        base,
        &[&[("f", Some(&own))], &[("f", None)]],
        &[("f", Some(&theirs))],
    );
    assert_eq!(r.open(1), [row("f", Kind::ModifyDelete, false, 5)]);
    assert_eq!(r.file(1, "f").unwrap(), theirs);
}

#[cfg(unix)]
#[test]
fn a_link_against_a_file_leaves_what_the_new_base_has_and_no_made_up_name() {
    let (fx, base) = Fx::new(&[("keep", Some("k\n"))]);
    std::os::unix::fs::symlink("keep", fx.dir.path().join("n")).unwrap();
    let own = fx.commit("link", &[]);
    git(fx.dir.path(), &["checkout", "-q", &base.to_string()]);
    let onto = fx.commit("upstream", &[("n", Some("upstream\n"))]);
    let mem = sandbox(&gix::open(fx.dir.path()).unwrap()).unwrap();
    let committer = Signature {
        name: "C".into(),
        email: "c@example.com".into(),
        time: gix::date::Time::new(1_700_000_000, 0),
    };
    let (kept, tip) = replay_keeping(&mem, onto, base, own, &committer).unwrap();
    let empty = mem.write_object(gix::objs::Tree::empty()).unwrap().detach();
    let mut names = added(&mem, empty, tree_of(&mem, tip).unwrap()).unwrap();
    names.sort();
    assert_eq!(names, ["keep", "n"]);
    assert!(kept[0].open.iter().all(|o| !o.view));
    let now = entry(&mem, tree_of(&mem, tip).unwrap(), b"n")
        .unwrap()
        .unwrap();
    assert_eq!(mem.find_blob(now.oid).unwrap().data, b"upstream\n");
}

#[test]
fn conflicts_with_a_rename_are_refused_and_name_the_file() {
    let own = FILE.replace("two", "mine");
    let theirs = FILE.replace("two", "upstream");
    // renamed on the new base
    let (fx, base) = Fx::new(&[("f", Some(FILE))]);
    let path = fx.refused(
        base,
        &[&[("f", Some(&own))]],
        &[("f", None), ("g", Some(&theirs))],
    );
    assert!(path == "f" || path == "g", "{path}");
    // renamed to two names
    let (fx, base) = Fx::new(&[("f", Some(FILE))]);
    fx.refused(
        base,
        &[&[("f", None), ("mine", Some(&own))]],
        &[("f", None), ("upstream", Some(&theirs))],
    );
    // a rename of the Change meets another file, and an edit would disappear
    let other = "a\nb\nc\nd\ne\n";
    let (fx, base) = Fx::new(&[("f", Some(FILE)), ("b", Some(other))]);
    fx.refused(
        base,
        &[&[("f", Some(&own)), ("b", None), ("r", Some(other))]],
        &[("f", None), ("r", Some(FILE))],
    );
    // a file added to a folder that moved
    let (fx, base) = Fx::new(&[("old/a", Some(FILE))]);
    fx.refused(
        base,
        &[&[("old/new", Some("mine\n"))]],
        &[("old/a", None), ("moved/a", Some(FILE))],
    );
}

fn last_side(r: &Replayed, path: &str) -> Option<String> {
    let open = r.kept[0].open.iter().find(|o| o.path == path)?;
    let side = open.terms.terms().last()?.side?;
    Some(String::from_utf8_lossy(&r.mem.find_blob(side.oid).unwrap().data).into_owned())
}

#[cfg(unix)]
#[test]
fn an_edit_of_a_file_that_became_a_link_is_in_the_record() {
    let (fx, base) = Fx::new(&[("f", Some(FILE)), ("keep", Some("k\n"))]);
    let own = fx.commit("work", &[("f", Some("mine\n"))]);
    git(fx.dir.path(), &["checkout", "-q", &base.to_string()]);
    std::fs::remove_file(fx.dir.path().join("f")).unwrap();
    std::os::unix::fs::symlink("keep", fx.dir.path().join("f")).unwrap();
    let onto = fx.commit("upstream", &[]);
    let mem = sandbox(&gix::open(fx.dir.path()).unwrap()).unwrap();
    let committer = Signature {
        name: "C".into(),
        email: "c@example.com".into(),
        time: gix::date::Time::new(1_700_000_000, 0),
    };
    let (kept, _) = replay_keeping(&mem, onto, base, own, &committer).unwrap();
    let open = kept[0].open.iter().find(|o| o.path == "f").unwrap();
    let side = open.terms.terms().last().unwrap().side.unwrap();
    assert_eq!(mem.find_blob(side.oid).unwrap().data, b"mine\n");
}

#[test]
fn a_file_against_a_folder_leaves_no_made_up_name() {
    let (fx, base) = Fx::new(&[("f", Some(FILE)), ("keep", Some("k\n"))]);
    let r = fx.replay(
        base,
        &[&[("f", Some("mine\n"))]],
        &[("f", None), ("f/in", Some("upstream\n"))],
    );
    assert_eq!(r.files(0), ["f/in", "keep"]);
    assert_eq!(last_side(&r, "f").unwrap(), "mine\n");

    let (fx, base) = Fx::new(&[("f", Some(FILE)), ("keep", Some("k\n"))]);
    let r = fx.replay(
        base,
        &[&[("f", None), ("f/in", Some("mine\n"))]],
        &[("f", Some("upstream\n"))],
    );
    assert_eq!(r.files(0), ["f", "keep"]);
    assert_eq!(r.file(0, "f").unwrap(), "upstream\n");
    assert_eq!(last_side(&r, "f/in").unwrap(), "mine\n");
}

/// A small deterministic generator: the cases are the same in every run.
struct Random(u64);

impl Random {
    fn below(&mut self, n: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        (self.0 >> 33) % n
    }
}

/// One or two changes of the files that `base` has, on disk.
fn scramble(dir: &Path, random: &mut Random, tag: &str) {
    for _ in 0..1 + random.below(2) {
        let name = ["a", "b", "c", "bin", "d/e"][random.below(5) as usize];
        let path = dir.join(name);
        let Ok(data) = std::fs::symlink_metadata(&path).map(|m| m.is_file()) else {
            std::fs::create_dir_all(path.parent().unwrap()).ok();
            std::fs::write(&path, format!("new {tag}\n")).ok();
            continue;
        };
        if !data {
            continue;
        }
        match random.below(7) {
            0 | 1 => {
                let text = std::fs::read(&path).unwrap();
                let mut text = String::from_utf8_lossy(&text).into_owned();
                let line = ["two", "six"][random.below(2) as usize];
                text = text.replace(line, &format!("{line} {tag}"));
                std::fs::write(&path, text).unwrap();
            }
            2 => std::fs::write(&path, format!("\0{tag}")).unwrap(),
            3 => std::fs::remove_file(&path).unwrap(),
            4 => {
                let to = dir.join(format!("moved-{}", random.below(2)));
                std::fs::rename(&path, to).unwrap();
            }
            5 => {
                std::fs::remove_file(&path).unwrap();
                #[cfg(unix)]
                std::os::unix::fs::symlink(tag, &path).unwrap();
            }
            _ => {
                std::fs::remove_file(&path).unwrap();
                std::fs::create_dir(&path).unwrap();
                std::fs::write(path.join("in"), format!("in {tag}\n")).unwrap();
            }
        }
    }
}

/// `path -> "mode oid"` of every file of a tree, as Git lists it.
fn listing(dir: &Path, tree: &str) -> std::collections::BTreeMap<String, String> {
    git(dir, &["ls-tree", "-r", tree])
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .map(|(entry, path)| {
            let mut words = entry.split(' ');
            let mode = words.next().unwrap();
            let oid = words.nth(1).unwrap();
            (path.to_string(), format!("{mode} {oid}"))
        })
        .collect()
}

/// A replay without a conflict is the merge of Git. With one, it is refused, or each version of the replayed commit is
/// in the new tree, in a record under its path, or merged as Git merges it.
#[test]
fn random_changes_never_lose_a_version() {
    let (mut clean, mut kept_conflicts, mut refusals) = (0, 0, 0);
    let mut failures = Vec::new();
    for seed in 0..300_u64 {
        let mut random = Random(seed * 7919 + 1);
        let other = FILE.replace('e', "E");
        let (fx, base) = Fx::new(&[
            ("a", Some(FILE)),
            ("b", Some(&other)),
            ("c", Some("x\ntwo\ny\nz\nw\nsix\n")),
            ("bin", Some("\0base")),
            ("d/e", Some("p\ntwo\nq\nr\ns\nsix\n")),
        ]);
        let dir = fx.dir.path();
        scramble(dir, &mut random, "mine");
        let own = fx.commit("work", &[]);
        git(dir, &["checkout", "-q", &base.to_string()]);
        scramble(dir, &mut random, "upstream");
        let onto = fx.commit("upstream", &[]);
        let merge = Command::new("git")
            .current_dir(dir)
            .args(["merge-tree", "--write-tree", "--name-only", "--no-messages"])
            .arg(format!("--merge-base={base}"))
            .args([onto.to_string(), own.to_string()])
            .output()
            .unwrap();
        let merge_out = String::from_utf8_lossy(&merge.stdout).into_owned();
        let mut lines = merge_out.lines();
        let git_tree = listing(dir, lines.next().unwrap());
        let git_conflicts: Vec<&str> = lines.collect();
        let mem = sandbox(&gix::open(dir).unwrap()).unwrap();
        let committer = Signature {
            name: "C".into(),
            email: "c@example.com".into(),
            time: gix::date::Time::new(1_700_000_000, 0),
        };
        let (kept, tip) = match replay_keeping(&mem, onto, base, own, &committer) {
            Ok(done) => done,
            Err(ReplayError::Unsupported(..)) => {
                refusals += 1;
                if git_conflicts.is_empty() {
                    failures.push(format!("{seed}: refused a clean case"));
                }
                continue;
            }
            Err(other) => panic!("{seed}: {other}"),
        };
        // the tree of the replay, listed by Git: write its objects out
        let tree = mem.find_commit(tip).unwrap().tree_id().unwrap().detach();
        let empty = mem.write_object(gix::objs::Tree::empty()).unwrap().detach();
        let repo = gix::open(dir).unwrap();
        let mut now = std::collections::BTreeMap::new();
        for path in added(&mem, empty, tree).unwrap() {
            let side = entry(&mem, tree, &path).unwrap().unwrap();
            now.insert(path.to_string(), format!("{:06o} {}", side.mode, side.oid));
        }
        drop(repo);
        let open = &kept[0].open;
        if open.is_empty() {
            clean += 1;
            if !git_conflicts.is_empty() || now != git_tree {
                failures.push(format!(
                    "{seed}: clean here, git: {git_conflicts:?}\n{now:?}\n{git_tree:?}"
                ));
            }
            continue;
        }
        kept_conflicts += 1;
        let before = listing(dir, &base.to_string());
        for (path, version) in listing(dir, &own.to_string()) {
            if before.get(&path) == Some(&version) || now.get(&path) == Some(&version) {
                continue;
            }
            let recorded =
                open.iter().any(|o| {
                    o.path == path.as_str()
                        && o.terms.terms().last().unwrap().side.is_some_and(|side| {
                            format!("{:06o} {}", side.mode, side.oid) == version
                        })
                });
            // at its path, or where a rename of the other side took it
            let merged = now.iter().any(|(at, blob)| {
                *blob == version
                    && !git_conflicts.contains(&at.as_str())
                    && git_tree.get(at) == Some(blob)
            }) || (!git_conflicts.contains(&path.as_str())
                && now.contains_key(&path)
                && now.get(&path) == git_tree.get(&path));
            if !recorded && !merged {
                failures.push(format!("{seed}: {path} {version} is lost: {open:?}"));
            }
        }
        for path in now.keys() {
            if path.contains('~') {
                failures.push(format!("{seed}: made-up name {path}"));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} cases: {:#?}",
        failures.len(),
        &failures[..failures.len().min(8)]
    );
    assert!(
        clean > 40 && kept_conflicts > 40 && refusals > 5,
        "{clean} {kept_conflicts} {refusals}"
    );
}
