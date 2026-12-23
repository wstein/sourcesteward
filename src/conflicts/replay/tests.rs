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
    fn replay(&self, base: ObjectId, work: &[Files], onto: Files) -> Replayed {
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
        let (kept, new_tip) = replay_keeping(&mem, onto, base, tip, &committer).unwrap();
        Replayed {
            mem,
            kept,
            tip: new_tip,
            old_tip: tip,
            onto,
            committer,
        }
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
fn a_rename_on_the_new_base_carries_the_conflict_to_the_new_name() {
    let (fx, base) = Fx::new(&[("f", Some(FILE))]);
    let own = FILE.replace("two", "mine");
    let theirs = FILE.replace("two", "upstream");
    let r = fx.replay(
        base,
        &[&[("f", Some(&own))]],
        &[("f", None), ("g", Some(&theirs))],
    );
    assert_eq!(r.files(0), ["g"]);
    let shown = r.file(0, "g").unwrap();
    assert!(
        shown.contains("mine") && shown.contains("upstream"),
        "{shown}"
    );
}

#[test]
fn a_file_renamed_two_ways_leaves_the_name_of_the_new_base() {
    let (fx, base) = Fx::new(&[("f", Some(FILE))]);
    let r = fx.replay(
        base,
        &[&[("f", None), ("mine", Some(FILE))]],
        &[("f", None), ("upstream", Some(FILE))],
    );
    assert_eq!(r.files(0), ["upstream"]);
    assert!(r.kept[0]
        .open
        .iter()
        .any(|o| o.kind == Kind::Rename && !o.view));
    assert!(r.kept[0].open.iter().any(|o| o.path == "mine"));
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

#[test]
fn a_file_added_to_a_folder_that_moved_is_in_no_file_and_in_the_record() {
    let (fx, base) = Fx::new(&[("old/a", Some(FILE))]);
    let r = fx.replay(
        base,
        &[&[("old/new", Some("mine\n"))]],
        &[("old/a", None), ("moved/a", Some(FILE))],
    );
    assert_eq!(r.open(0), [row("old/new", Kind::Rename, false, 3)]);
    assert_eq!(r.files(0), ["moved/a"]);
    let own = r.kept[0].open[0].terms.terms()[2].side.unwrap();
    assert_eq!(r.mem.find_blob(own.oid).unwrap().data, b"mine\n");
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
