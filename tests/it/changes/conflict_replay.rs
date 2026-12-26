use std::path::Path;
use std::process::Command;

use gix::actor::Signature;
use gix::ObjectId;
use stw::conflicts::record::Kind;
use stw::conflicts::replay::{former_names, replay_keeping, suggested_name, Kept};
use stw::replay::{replay_range, sandbox, ReplayError};

/// What a file of a commit holds: `None` deletes it.
type Files<'a> = &'a [(&'a str, Option<&'a str>)];

struct Fx {
    dir: tempfile::TempDir,
}

fn tree_of(repo: &gix::Repository, commit: ObjectId) -> gix::Tree<'_> {
    repo.find_commit(commit).unwrap().tree().unwrap()
}

/// The mode and blob of a path in a tree.
fn entry(tree: &gix::Tree<'_>, path: &str) -> Option<(u32, ObjectId)> {
    let found = tree.clone().peel_to_entry(path.split('/')).unwrap()?;
    (!found.mode().is_tree()).then(|| (u32::from(found.mode().value()), found.object_id()))
}

/// The paths of every file of a tree.
fn paths(tree: &gix::Tree<'_>) -> Vec<String> {
    let mut found: Vec<String> = tree
        .traverse()
        .breadthfirst
        .files()
        .unwrap()
        .into_iter()
        .filter(|one| !one.mode.is_tree())
        .map(|one| one.filepath.to_string())
        .collect();
    found.sort();
    found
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
                    // a folder that the commit emptied makes way for the file
                    if full.is_dir() {
                        std::fs::remove_dir(&full).unwrap();
                    }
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
        let tree = tree_of(&self.mem, self.kept[commit].new.unwrap());
        entry(&tree, path).map(|(_, oid)| {
            String::from_utf8_lossy(&self.mem.find_blob(oid).unwrap().data).into_owned()
        })
    }

    fn files(&self, commit: usize) -> Vec<String> {
        paths(&tree_of(&self.mem, self.kept[commit].new.unwrap()))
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
    assert_eq!(paths(&tree_of(&mem, tip)), ["keep", "n"]);
    assert!(kept[0].open.iter().all(|o| !o.view));
    let (_, now) = entry(&tree_of(&mem, tip), "n").unwrap();
    assert_eq!(mem.find_blob(now).unwrap().data, b"upstream\n");
}

type Row = (String, Vec<String>, bool, bool);

/// `(path, former names, view, own version in the tree)` of the records of the first commit.
fn rows(r: &Replayed) -> Vec<Row> {
    r.kept[0]
        .open
        .iter()
        .map(|o| {
            let was = former_names(&o.terms)
                .iter()
                .map(ToString::to_string)
                .collect();
            (o.path.to_string(), was, o.view, o.in_tree)
        })
        .collect()
}

fn one_row(path: &str, was: &[&str], view: bool, in_tree: bool) -> Row {
    let was = was.iter().map(ToString::to_string).collect();
    (path.to_string(), was, view, in_tree)
}

#[test]
fn an_edit_on_one_side_of_a_rename_is_shown_under_the_new_name() {
    let own = FILE.replace("two", "mine");
    let theirs = FILE.replace("two", "upstream");
    // renamed on the new base
    let (fx, base) = Fx::new(&[("f", Some(FILE))]);
    let r = fx.replay(
        base,
        &[&[("f", Some(&own))]],
        &[("f", None), ("g", Some(&theirs))],
    );
    assert_eq!(rows(&r), [one_row("g", &["f"], true, false)]);
    assert_eq!(r.files(0), ["g"]);
    let shown = r.file(0, "g").unwrap();
    assert!(
        shown.contains("mine") && shown.contains("upstream"),
        "{shown}"
    );
    // renamed by the commit, and a later commit goes on under the new name
    let (fx, base) = Fx::new(&[("f", Some(FILE))]);
    let more = own.replace("six", "SIX");
    let r = fx.replay(
        base,
        &[&[("f", None), ("g", Some(&own))], &[("g", Some(&more))]],
        &[("f", Some(&theirs))],
    );
    assert_eq!(rows(&r), [one_row("g", &["f"], true, false)]);
    assert_eq!(r.files(1), ["g"]);
    assert!(r.file(1, "g").unwrap().contains("SIX"));
}

#[test]
fn a_conflicted_file_that_a_later_commit_renames_takes_its_record_along() {
    let own = FILE.replace("two", "mine");
    let theirs = FILE.replace("two", "upstream");
    let (fx, base) = Fx::new(&[("f", Some(FILE))]);
    let r = fx.replay(
        base,
        &[&[("f", Some(&own))], &[("f", None), ("g", Some(&own))]],
        &[("f", Some(&theirs))],
    );
    assert_eq!(r.open(1), [row("g", Kind::Text, true, 3)]);
    assert_eq!(r.files(1), ["g"]);
}

#[test]
fn a_file_renamed_two_ways_keeps_both_files() {
    let own = FILE.replace("two", "mine");
    let theirs = FILE.replace("two", "upstream");
    let (fx, base) = Fx::new(&[("f", Some(FILE))]);
    let r = fx.replay(
        base,
        &[&[("f", None), ("mine", Some(&own))]],
        &[("f", None), ("upstream", Some(&theirs))],
    );
    assert_eq!(rows(&r), [one_row("mine", &["f", "upstream"], false, true)]);
    assert_eq!(r.file(0, "mine").unwrap(), own);
    assert_eq!(r.file(0, "upstream").unwrap(), theirs);
    assert_eq!(r.file(0, "f"), None);
}

#[test]
fn a_rename_against_a_deletion_is_kept() {
    let own = FILE.replace("two", "mine");
    // the commit renames, the new base deletes
    let (fx, base) = Fx::new(&[("f", Some(FILE)), ("keep", Some("k\n"))]);
    let r = fx.replay(base, &[&[("f", None), ("g", Some(&own))]], &[("f", None)]);
    assert_eq!(rows(&r), [one_row("g", &["f"], false, false)]);
    assert_eq!(r.files(0), ["keep"]);
    assert_eq!(last_side(&r, "g").unwrap(), own);
    // the commit deletes, the new base renames
    let (fx, base) = Fx::new(&[("f", Some(FILE)), ("keep", Some("k\n"))]);
    let r = fx.replay(base, &[&[("f", None)]], &[("f", None), ("g", Some(&own))]);
    assert_eq!(rows(&r), [one_row("g", &["f"], false, false)]);
    assert_eq!(r.file(0, "g").unwrap(), own);
}

#[test]
fn a_third_file_on_one_of_two_new_names_is_not_written_over() {
    let (own, third) = (FILE.replace("two", "mine"), "a\nb\nc\nd\ne\n");
    let (fx, base) = Fx::new(&[("f", Some(FILE))]);
    // the commit renames `f` to `g` and adds another file under the name that the new base gives `f`
    let work: Files = &[("f", None), ("g", Some(&own)), ("h", Some(third))];
    let r = fx.replay(base, &[work], &[("f", None), ("h", Some(FILE))]);
    assert_eq!(r.files(0), ["h"]);
    assert_eq!(r.file(0, "h").unwrap(), FILE);
    assert_eq!(last_side(&r, "h").unwrap(), third);
    assert_eq!(last_side(&r, "g").unwrap(), own);
    assert!(r.kept[0].open.iter().all(|one| !one.in_tree && !one.view));
}

/// The folder of the new base stays where the conflict is, and with it a file that the commit deleted there. The
/// deletion would be gone without a word.
#[test]
fn a_deletion_that_the_result_would_undo_has_its_own_row() {
    let (fx, base) = Fx::new(&[("d/e", Some(FILE)), ("d/f", Some("a\nb\nc\nd\ne\n"))]);
    let work: Files = &[("d/e", None), ("d/f", None), ("d", Some("now a file\n"))];
    let r = fx.replay(base, &[work], &[("d/e", None), ("moved", Some(FILE))]);
    assert_eq!(r.files(0), ["d/f", "moved"]);
    assert_eq!(last_side(&r, "d").unwrap(), "now a file\n");
    assert!(r.kept[0]
        .open
        .iter()
        .any(|o| o.path == "d/f" && o.terms.terms().last().unwrap().side.is_none()));
}

#[test]
fn two_files_on_one_name_are_shown_together() {
    let other = "a\nb\nc\nd\ne\n";
    let (fx, base) = Fx::new(&[("a", Some(FILE)), ("c", Some(other))]);
    let r = fx.replay(
        base,
        &[&[("c", None), ("z", Some(other))]],
        &[("a", None), ("z", Some(FILE))],
    );
    assert_eq!(r.open(0), [row("z", Kind::AddAdd, true, 3)]);
    assert_eq!(r.files(0), ["z"]);
}

#[test]
fn a_new_file_in_a_renamed_folder_stays_and_its_place_is_named() {
    let (fx, base) = Fx::new(&[("old/a", Some(FILE))]);
    let moved: Files = &[("old/a", None), ("moved/a", Some(FILE))];
    let r = fx.replay(base, &[&[("old/new", Some("mine\n"))]], moved);
    assert_eq!(r.files(0), ["moved/a", "old/new"]);
    assert_eq!(rows(&r), [one_row("old/new", &[], false, true)]);
    let suggested = suggested_name(&r.kept[0].open[0].terms).unwrap();
    assert_eq!(suggested, "moved/new");
    // the other way round
    let (fx, base) = Fx::new(&[("old/a", Some(FILE))]);
    let r = fx.replay(base, &[moved], &[("old/new", Some("upstream\n"))]);
    assert_eq!(r.files(0), ["moved/a", "old/new"]);
    assert_eq!(rows(&r), [one_row("old/new", &[], false, false)]);
}

#[test]
fn a_renamed_binary_file_has_the_name_and_the_bytes_of_the_new_base() {
    let text = "\0base 0123456789012345678901234567890123456789012345678901234567890123456789";
    let (mine, upstream) = (format!("{text} mine"), format!("{text} upstream"));
    let (fx, base) = Fx::new(&[("f", Some(text))]);
    let r = fx.replay(
        base,
        &[&[("f", Some(&mine))]],
        &[("f", None), ("g", Some(&upstream))],
    );
    assert_eq!(rows(&r), [one_row("g", &["f"], false, false)]);
    assert_eq!(r.file(0, "g").unwrap(), upstream);
    assert_eq!(last_side(&r, "g").unwrap(), mine);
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
        let mut own = fx.commit("work", &[]);
        // every third case has a second commit, which builds on what may be in conflict
        let two = seed % 3 == 0;
        if two {
            scramble(dir, &mut random, "more");
            own = fx.commit("more work", &[]);
        }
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
                if git_conflicts.is_empty() && !two {
                    failures.push(format!("{seed}: refused a clean case"));
                }
                continue;
            }
            Err(other) => panic!("{seed}: {other}"),
        };
        let tree = tree_of(&mem, tip);
        let now: std::collections::BTreeMap<String, String> = paths(&tree)
            .into_iter()
            .map(|path| {
                let (mode, oid) = entry(&tree, &path).unwrap();
                (path, format!("{mode:06o} {oid}"))
            })
            .collect();
        let open = &kept.last().unwrap().open;
        if kept.iter().all(|k| k.open.is_empty()) {
            clean += 1;
            // two commits one by one can differ from Git's merge of both at once
            if !two && (!git_conflicts.is_empty() || now != git_tree) {
                failures.push(format!(
                    "{seed}: clean here, git: {git_conflicts:?}\n{now:?}\n{git_tree:?}"
                ));
            }
            continue;
        }
        kept_conflicts += 1;
        let before = listing(dir, &base.to_string());
        let owned = listing(dir, &own.to_string());
        for (path, version) in &owned {
            if before.get(path) == Some(version) || now.get(path) == Some(version) {
                continue;
            }
            // only renamed or copied, not edited: the name is there, with the content of the new base
            if before.values().any(|v| v == version) && now.contains_key(path) {
                continue;
            }
            let (path, version) = (path.clone(), version.clone());
            let recorded =
                kept.iter().flat_map(|k| &k.open).any(|o| {
                    (o.path == path.as_str()
                        || o.own.as_ref().is_some_and(|own| own == path.as_str()))
                        && o.terms.terms().last().unwrap().side.is_some_and(|side| {
                            format!("{:06o} {}", side.mode, side.oid) == version
                        })
                });
            // at its path, or where a rename of the other side took it; across two commits one by one Git's merge of
            // both at once is no measure for that
            let moved = two && now.values().any(|blob| *blob == version);
            let merged = now.iter().any(|(at, blob)| {
                *blob == version
                    && !git_conflicts.contains(&at.as_str())
                    && git_tree.get(at) == Some(blob)
            }) || (!git_conflicts.contains(&path.as_str())
                && now.contains_key(&path)
                && now.get(&path) == git_tree.get(&path));
            if !recorded && !merged && !moved {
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
        clean > 40 && kept_conflicts > 40 && refusals < 30,
        "{clean} {kept_conflicts} {refusals}"
    );
}

#[test]
fn an_own_file_at_the_place_that_a_renamed_folder_suggests_stays() {
    let (fx, base) = Fx::new(&[("dir/a", Some(FILE))]);
    let r = fx.replay(
        base,
        &[&[("dir/neu", Some("one\n")), ("e/neu", Some("two\n"))]],
        &[("dir/a", None), ("e/a", Some(FILE))],
    );
    assert_eq!(r.files(0), ["dir/neu", "e/a", "e/neu"]);
    assert_eq!(r.file(0, "e/neu").unwrap(), "two\n");
    assert_eq!(r.file(0, "dir/neu").unwrap(), "one\n");
    assert_eq!(rows(&r), [one_row("dir/neu", &[], false, true)]);
}

#[test]
fn a_rename_onto_a_folder_keeps_the_folder_and_records_the_file() {
    let own = FILE.replace("one", "mine");
    for upstream in ["two", "seven"] {
        let theirs = FILE.replace(upstream, "upstream");
        let (fx, base) = Fx::new(&[("f", Some(FILE))]);
        let r = fx.replay(
            base,
            &[&[("f", None), ("n", Some(&own))]],
            &[("f", Some(&theirs)), ("n/i", Some("i\n"))],
        );
        assert!(
            r.open(0).contains(&row("f", Kind::Rename, false, 3)),
            "{:?}",
            r.open(0)
        );
        assert!(
            r.open(0).contains(&row("n", Kind::FileDirectory, false, 3)),
            "{:?}",
            r.open(0)
        );
        assert_eq!(r.files(0), ["f", "n/i"]);
        assert_eq!(r.file(0, "f").unwrap(), theirs);
        assert_eq!(r.file(0, "n/i").unwrap(), "i\n");
        assert_eq!(last_side(&r, "n").unwrap(), own);
    }
    // a folder of the commit against a file of the new base, and a folder of the commit where the new base renames to
    let file = "a\nb\nc\nd\ne\n";
    let (fx, base) = Fx::new(&[("f", Some(FILE))]);
    let r = fx.replay(
        base,
        &[&[("f", None), ("n/f", Some(&own))]],
        &[("n", Some(file))],
    );
    assert_eq!(r.files(0), ["n"]);
    assert_eq!(last_side(&r, "n/f").unwrap(), own);
    assert!(r.kept[0].open.iter().all(|o| !o.view && !o.in_tree));
    let (fx, base) = Fx::new(&[("f", Some(FILE))]);
    let r = fx.replay(
        base,
        &[&[("f", Some(&own)), ("n/i", Some("i\n"))]],
        &[("f", None), ("n", Some(FILE))],
    );
    assert_eq!(r.files(0), ["n"]);
    assert_eq!(r.file(0, "n").unwrap(), FILE);
    assert_eq!(last_side(&r, "f").unwrap(), own);
    assert_eq!(last_side(&r, "n/i").unwrap(), "i\n");
}

#[test]
fn an_edit_of_the_new_base_to_a_file_that_another_replaces_has_a_row() {
    let theirs = FILE.replace("two", "upstream");
    let other = "a\nb\nc\nd\ne\n";
    let (fx, base) = Fx::new(&[("f", Some(FILE))]);
    let r = fx.replay(
        base,
        &[&[("f", None), ("z", Some(FILE))]],
        &[("f", Some(&theirs)), ("z", Some(other))],
    );
    assert_eq!(r.file(0, "f").unwrap(), theirs);
    assert!(
        rows(&r).contains(&one_row("f", &[], false, false)),
        "{:?}",
        rows(&r)
    );
    assert!(rows(&r).iter().any(|row| row.0 == "z"), "{:?}", rows(&r));
}

#[test]
fn a_record_does_not_move_onto_a_file_of_the_new_base() {
    let (own, theirs) = (FILE.replace("two", "mine"), FILE.replace("two", "upstream"));
    let (fx, base) = Fx::new(&[("f", Some(FILE))]);
    let r = fx.replay(
        base,
        &[&[("f", Some(&own))], &[("f", None), ("g2", Some(&own))]],
        &[("f", Some(&theirs)), ("g2", Some("a\nb\nc\nd\ne\n"))],
    );
    assert_eq!(r.file(1, "f").unwrap(), theirs);
    assert_eq!(r.file(1, "g2").unwrap(), "a\nb\nc\nd\ne\n");
    assert_eq!(
        r.kept[1]
            .open
            .iter()
            .find(|row| row.path == "g2")
            .unwrap()
            .terms
            .terms()
            .last()
            .unwrap()
            .side
            .unwrap()
            .oid,
        r.mem.write_blob(&own).unwrap().detach()
    );
}

/// The new base renames a file that the commit edits, and the commit adds a file under the new name.
#[test]
fn an_own_edit_of_a_file_whose_new_name_the_commit_uses_has_a_row() {
    let own = FILE.replace("two", "mine");
    let other = "a\nb\nc\nd\ne\n";
    let (fx, base) = Fx::new(&[("f", Some(FILE))]);
    let r = fx.replay(
        base,
        &[&[("f", Some(&own)), ("z", Some(other))]],
        &[("f", None), ("z", Some(FILE))],
    );
    assert_eq!(last_side(&r, "f").unwrap(), own);
}

#[test]
fn a_file_that_a_later_commit_renames_is_counted_once() {
    let (own, theirs) = (FILE.replace("two", "mine"), FILE.replace("two", "upstream"));
    let (fx, base) = Fx::new(&[("f", Some(FILE))]);
    let r = fx.replay(
        base,
        &[&[("f", Some(&own))], &[("f", None), ("f2", Some(&own))]],
        &[("f", Some(&theirs))],
    );
    assert_eq!(r.open(1).len(), 1);
    assert_eq!(former_names(&r.kept[1].open[0].terms), ["f"]);
}

/// Lines of one file; `token` marks who wrote a line.
fn lines(file: usize, edits: &[(usize, String)]) -> String {
    let mut lines: Vec<String> = (0..8)
        .map(|line| format!("file {file} line {line}"))
        .collect();
    for (at, token) in edits {
        lines[*at] = token.clone();
    }
    lines.join("\n") + "\n"
}

/// Names that are files and folders of one another, so that every change can meet another one.
const NAMES: [&str; 6] = ["a", "b", "d", "d/a", "e/a", "e"];

/// Write, edit, delete or rename; whatever is in the way of a name goes.
fn shuffle(dir: &Path, random: &mut Random, token: &str) {
    for step in 0..1 + random.below(2) {
        let name = NAMES[random.below(6) as usize];
        let path = dir.join(name);
        let clear = |path: &Path| {
            if let Some(folder) = path.parent().filter(|folder| folder.is_file()) {
                std::fs::remove_file(folder).unwrap();
            }
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            if path.is_dir() {
                std::fs::remove_dir_all(path).unwrap();
            }
        };
        let token = format!("{token}-{step}");
        match (random.below(4), std::fs::read_to_string(&path)) {
            (0, Ok(text)) => {
                let mut text: Vec<&str> = text.lines().collect();
                let at = random.below(text.len() as u64) as usize;
                text[at] = &token;
                std::fs::write(&path, text.join("\n") + "\n").unwrap();
            }
            (1, Ok(_)) => std::fs::remove_file(&path).unwrap(),
            (2, Ok(text)) => {
                let to = dir.join(NAMES[random.below(6) as usize]);
                if to != path {
                    std::fs::remove_file(&path).unwrap();
                    clear(&to);
                    std::fs::write(&to, text).unwrap();
                }
            }
            _ => {
                clear(&path);
                let at = random.below(8) as usize;
                std::fs::write(&path, lines(9, &[(at, token)])).unwrap();
            }
        }
    }
}

/// A replay is refused, or every line that the new base or the Change wrote and still has is in a file of the result
/// or in a side of a conflict.
#[test]
fn random_names_never_lose_a_line() {
    let (mut kept_conflicts, mut clean, mut refusals) = (0, 0, 0);
    let mut failures = Vec::new();
    for seed in 0..400_u64 {
        let mut random = Random(seed * 6271 + 17);
        let start: Vec<(&str, String)> = ["a", "b", "d/a"]
            .iter()
            .enumerate()
            .map(|(file, name)| (*name, lines(file, &[])))
            .collect();
        let start: Vec<(&str, Option<&str>)> = start
            .iter()
            .map(|(name, text)| (*name, Some(text.as_str())))
            .collect();
        let (fx, base) = Fx::new(&start);
        let dir = fx.dir.path();
        let mut own = base;
        for commit in 0..2 + random.below(2) {
            shuffle(dir, &mut random, &format!("own-{commit}"));
            own = fx.commit("work", &[]);
        }
        git(dir, &["checkout", "-q", &base.to_string()]);
        shuffle(dir, &mut random, "main");
        let onto = fx.commit("upstream", &[]);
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
                continue;
            }
            Err(other) => panic!("{seed}: {other}"),
        };
        if kept.iter().all(|one| one.open.is_empty()) {
            clean += 1;
        } else {
            kept_conflicts += 1;
        }
        let text =
            |id: ObjectId| String::from_utf8_lossy(&mem.find_blob(id).unwrap().data).into_owned();
        let all = |commit: ObjectId| -> Vec<String> {
            let tree = tree_of(&mem, commit);
            paths(&tree)
                .iter()
                .map(|path| text(entry(&tree, path).unwrap().1))
                .collect()
        };
        // A conflict view is an intermediate rendering, never an input file.
        // Look in every replayed commit, including those below a clean tip.
        for one in &kept {
            let Some(id) = one.new else { continue };
            let tree = tree_of(&mem, id);
            for path in paths(&tree) {
                let content = text(entry(&tree, &path).unwrap().1);
                if content.contains("<<<<<<< STW conflict")
                    && !one
                        .open
                        .iter()
                        .any(|row| row.path == path.as_str() && row.view)
                {
                    failures.push(format!("{seed}: unannounced view in {id}:{path}"));
                }
            }
        }
        let mut found = all(tip);
        for row in kept.iter().flat_map(|one| &one.open) {
            let sides = row.terms.terms().iter().filter_map(|term| term.side);
            found.extend(sides.map(|side| text(side.oid)));
        }
        for written in all(own).iter().chain(&all(onto)) {
            for line in written
                .lines()
                .filter(|line| line.starts_with("own-") || line.starts_with("main-"))
            {
                if !found.iter().any(|text| text.lines().any(|at| at == line)) {
                    failures.push(format!(
                        "{seed}: `{line}` is gone: {:?}",
                        kept.last().unwrap().open
                    ));
                }
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} cases: {:#?}",
        failures.len(),
        &failures[..failures.len().min(4)]
    );
    eprintln!("names: {clean} {kept_conflicts} {refusals}");
    assert!(
        clean > 40 && kept_conflicts > 40 && refusals < 200,
        "{clean} {kept_conflicts} {refusals}"
    );
}

#[test]
fn a_folder_blocking_the_view_keeps_the_parent_without_markers() {
    let (own, theirs) = (FILE.replace("one", "mine"), FILE.replace("one", "upstream"));
    let (fx, base) = Fx::new(&[("f", Some(FILE))]);
    let r = fx.replay(
        base,
        &[&[("f", Some(&own)), ("n/i", Some("i\n"))]],
        &[("f", None), ("n", Some(&theirs))],
    );
    assert_eq!(r.files(0), ["n"]);
    assert_eq!(r.file(0, "n").unwrap(), theirs);
    assert!(r.kept[0].open.iter().all(|one| !one.view));
    assert_eq!(last_side(&r, "f").unwrap(), own);
    assert_eq!(last_side(&r, "n/i").unwrap(), "i\n");
}

/// Lines from a very small set, so that many repeat, and one that only this side wrote.
fn repeated(random: &mut Random, from: &[String], token: &str) -> Vec<String> {
    let mut lines = from.to_vec();
    for step in 0..1 + random.below(3) {
        let at = random.below(lines.len() as u64 + 1) as usize;
        match random.below(3) {
            0 if at < lines.len() => drop(lines.remove(at)),
            1 if at < lines.len() => lines[at] = format!("{token}{step}"),
            _ => lines.insert(at, ["a", "}", ""][random.below(3) as usize].to_string()),
        }
    }
    lines
}

/// What merges without a conflict is never refused, and it comes out as the merge engine makes it, the same as the
/// plain replay, also with a `merge=union` attribute, many equal lines, and another file of the commit that is in
/// conflict. The cases are those that `git rebase` takes without a conflict in that file. The engine compares lines
/// as `myers` does and Git as `histogram` does, so among many equal lines a few results differ from Git's.
#[test]
fn what_git_merges_cleanly_is_never_refused() {
    let (mut clean, mut beside) = (0, 0);
    let mut failures = Vec::new();
    for seed in 0..150_u64 {
        let mut random = Random(seed * 3571 + 11);
        let start: Vec<String> = (0..4 + random.below(10))
            .map(|_| ["a", "}", ""][random.below(3) as usize].to_string())
            .collect();
        let text = |lines: &[String]| lines.join("\n") + "\n";
        // every second case has a second file, which is in conflict
        let conflict = seed % 2 == 0;
        let attributes = if seed % 3 == 0 {
            "cl merge=union\n"
        } else {
            ""
        };
        let (fx, base) = Fx::new(&[
            (".gitattributes", Some(attributes)),
            ("cl", Some(&text(&start))),
            ("x", Some(FILE)),
        ]);
        let mine = text(&repeated(&mut random, &start, "mine"));
        let theirs = text(&repeated(&mut random, &start, "theirs"));
        let (own_x, their_x) = (FILE.replace("two", "mine"), FILE.replace("two", "upstream"));
        let mut work: Vec<(&str, Option<&str>)> = vec![("cl", Some(&mine))];
        let mut upstream: Vec<(&str, Option<&str>)> = vec![("cl", Some(&theirs))];
        if conflict {
            work.push(("x", Some(&own_x)));
            upstream.push(("x", Some(&their_x)));
        }
        // the same change of `cl` with nothing beside it
        let alone = fx.commit("alone", &[("cl", Some(&mine))]);
        git(fx.dir.path(), &["checkout", "-q", &base.to_string()]);
        let own = fx.commit("work", &work);
        git(fx.dir.path(), &["checkout", "-q", &base.to_string()]);
        let onto = fx.commit("upstream", &upstream);
        let dir = fx.dir.path();
        let merge = Command::new("git")
            .current_dir(dir)
            .args(["merge-tree", "--write-tree", "--name-only", "--no-messages"])
            .arg(format!("--merge-base={base}"))
            .args([onto.to_string(), own.to_string()])
            .output()
            .unwrap();
        let merge = String::from_utf8_lossy(&merge.stdout).into_owned();
        let mut merge = merge.lines().skip(1);
        if merge.any(|path| path == "cl") {
            continue;
        }
        let repo = gix::open(dir).unwrap();
        let mem = sandbox(&repo).unwrap();
        let committer = Signature {
            name: "C".into(),
            email: "c@example.com".into(),
            time: gix::date::Time::new(1_700_000_000, 0),
        };
        // the engine may see a conflict where Git sees none; it is then kept, never refused
        let (_, tip) = match replay_keeping(&mem, onto, base, own, &committer) {
            Ok(done) => done,
            Err(error) => {
                failures.push(format!("{seed}: {error}"));
                continue;
            }
        };
        let plain = replay_range(&mem, onto, base, alone, &committer).unwrap();
        // the engine sees a conflict of its own here
        if plain.tip == onto {
            continue;
        }
        let tree = tree_of(&mem, tip);
        let (mode, oid) = entry(&tree, "cl").unwrap();
        if entry(&tree_of(&plain.repo, plain.tip), "cl") != Some((mode, oid)) {
            failures.push(format!("{seed}: not what the plain replay makes"));
        }
        if conflict {
            beside += 1;
        } else {
            clean += 1;
        }
    }
    assert!(
        failures.is_empty(),
        "{} cases: {:#?}",
        failures.len(),
        &failures[..failures.len().min(8)]
    );
    assert!(clean > 30 && beside > 30, "{clean} {beside}");
}

#[test]
fn replacing_a_folder_after_a_text_conflict_restores_the_original_parent_blob() {
    let own = FILE.replace("two", "mine");
    let upstream = FILE.replace("two", "upstream");
    let (fx, base) = Fx::new(&[("d/a", Some(FILE))]);
    let r = fx.replay(
        base,
        &[
            &[("d/a", Some(&own))],
            &[("d/a", None), ("d", Some("new file\n"))],
        ],
        &[("d/a", Some(&upstream))],
    );
    assert!(r.kept[0].open.iter().any(|row| row.view));
    assert_eq!(r.files(1), ["d/a"]);
    assert_eq!(r.file(1, "d/a").unwrap(), upstream);
    assert!(r.kept[1].open.iter().all(|row| !row.view));
    let row = r.kept[1].open.iter().find(|row| row.path == "d/a").unwrap();
    assert!(row.terms.terms().last().unwrap().side.is_none());
    let saved = r.kept[1].open.iter().find(|row| row.path == "d").unwrap();
    let blob = saved.terms.terms().last().unwrap().side.unwrap();
    assert_eq!(r.mem.find_blob(blob.oid).unwrap().data, b"new file\n");
}
