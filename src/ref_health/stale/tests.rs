//! A stale entry cannot be made on a normal file system: `Stale` plays it on the loose names it is given. The
//! repository, the lock, the rename target and the check with Git are real.
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use gix::ObjectId;

use super::super::inspect_with;
use super::{Kind, RealFs, RefFs};

const MAIN: &str = "refs/heads/main";

type Hook = Box<dyn Fn(&Path, &Path)>;

#[derive(Default)]
struct Stale {
    names: RefCell<BTreeSet<PathBuf>>,
    listed: bool,
    /// What `read` and `listed` of a stale name fail with instead.
    read_error: Option<ErrorKind>,
    list_error: Option<ErrorKind>,
    /// Gone as soon as the lock of the ref exists.
    until_locked: bool,
    /// Runs at a read while the lock exists.
    locked_read: Option<Box<dyn Fn()>>,
    /// Takes the place of the "no such file" of the rename.
    rename: Option<Hook>,
    renamed: RefCell<Vec<PathBuf>>,
}

fn lock_of(path: &Path) -> PathBuf {
    PathBuf::from(format!("{}.lock", path.display()))
}

impl Stale {
    fn is(&self, path: &Path) -> bool {
        self.names.borrow().contains(path) && !(self.until_locked && lock_of(path).exists())
    }
}

impl RefFs for Stale {
    fn lstat(&self, path: &Path) -> io::Result<Kind> {
        if self.is(path) {
            Ok(Kind::File)
        } else {
            RealFs.lstat(path)
        }
    }

    fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        if let Some(hook) = self.locked_read.as_ref().filter(|_| lock_of(path).exists()) {
            hook();
        }
        if self.is(path) {
            Err(self.read_error.unwrap_or(ErrorKind::NotFound).into())
        } else {
            RealFs.read(path)
        }
    }

    fn listed(&self, path: &Path) -> io::Result<bool> {
        if self.is(path) {
            if let Some(error) = self.list_error {
                return Err(error.into());
            }
            Ok(self.listed)
        } else {
            RealFs.listed(path)
        }
    }

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        assert!(lock_of(from).exists(), "renamed without the lock");
        self.renamed.borrow_mut().push(to.to_path_buf());
        self.names.borrow_mut().remove(from);
        if let Some(hook) = &self.rename {
            hook(from, to);
            // the hook moved a file there: the rename worked
            if to.exists() {
                return Ok(());
            }
        }
        Err(ErrorKind::NotFound.into())
    }
}

struct Repo {
    _tmp: tempfile::TempDir,
    repo: gix::Repository,
    git: PathBuf,
    head: ObjectId,
    other: ObjectId,
}

fn commit(repo: &gix::Repository, message: &str) -> ObjectId {
    let tree = repo
        .write_object(gix::objs::Tree::empty())
        .unwrap()
        .detach();
    let who = gix::actor::Signature {
        name: "T".into(),
        email: "t@example.com".into(),
        time: gix::date::Time::new(1, 0),
    };
    repo.write_object(&gix::objs::Commit {
        tree,
        parents: Default::default(),
        author: who.clone(),
        committer: who,
        encoding: None,
        message: message.into(),
        extra_headers: Vec::new(),
    })
    .unwrap()
    .detach()
}

impl Repo {
    /// `names` are packed at one commit (a `data` name at a blob) and have no loose file; `main` has a reflog.
    fn new(names: &[&str]) -> Repo {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().canonicalize().unwrap();
        gix::init(&dir).unwrap();
        let repo = crate::repo::open(&dir).unwrap();
        let git = repo.git_dir().to_path_buf();
        let head = commit(&repo, "one\n");
        let other = commit(&repo, "two\n");
        let blob = repo.write_blob(b"data").unwrap().detach();
        let mut lines: Vec<(&str, ObjectId)> = names
            .iter()
            .map(|n| (*n, if n.contains("/data/") { blob } else { head }))
            .collect();
        lines.sort();
        let packed: String = lines.iter().map(|(n, id)| format!("{id} {n}\n")).collect();
        fs::write(git.join("packed-refs"), packed).unwrap();
        fs::write(git.join("HEAD"), format!("ref: {MAIN}\n")).unwrap();
        for name in names {
            fs::create_dir_all(git.join(name).parent().unwrap()).unwrap();
        }
        let r = Repo {
            _tmp: tmp,
            repo,
            git,
            head,
            other,
        };
        r.log(MAIN, head);
        r
    }

    fn log(&self, name: &str, id: ObjectId) {
        let log = self.git.join("logs").join(name);
        fs::create_dir_all(log.parent().unwrap()).unwrap();
        fs::write(log, format!("{id} {id} T <t@e> 1 +0000\tx\n")).unwrap();
    }

    fn stale(&self, names: &[&str]) -> Stale {
        Stale {
            names: RefCell::new(names.iter().map(|n| self.git.join(n)).collect()),
            ..Stale::default()
        }
    }

    /// The names cleared, the names reported as unreadable, the stderr line.
    fn run(&self, fs: &dyn RefFs) -> (Vec<String>, Vec<String>, String) {
        let (found, line) = inspect_with(fs, &self.repo, &[]);
        (
            found.cleared,
            found.broken.iter().map(|b| b.text()).collect(),
            line.unwrap_or_default(),
        )
    }
}

/// Nothing was cleared, the line and the report of `main` say why, nothing was renamed.
fn left(r: &Repo, fs: &Stale, why: &str) {
    let (cleared, broken, line) = r.run(fs);
    assert!(cleared.is_empty(), "{cleared:?}");
    assert!(line.contains(why), "{line}");
    assert!(broken.len() == 1 && broken[0].contains(why), "{broken:?}");
    assert!(fs.renamed.borrow().is_empty(), "{:?}", fs.renamed);
}

#[test]
fn a_stale_entry_is_cleared_and_no_ref_is_written() {
    let r = Repo::new(&[MAIN]);
    let packed = fs::read(r.git.join("packed-refs")).unwrap();
    let fake = r.stale(&[MAIN]);
    let (cleared, broken, line) = r.run(&fake);
    assert_eq!(cleared, [MAIN]);
    assert!(broken.is_empty(), "{broken:?}");
    assert_eq!(
        line,
        format!("stw: cleared 1 stale ref entry, packed-refs answers again: {MAIN}")
    );
    let renamed = fake.renamed.borrow();
    assert_eq!(renamed.len(), 1);
    assert!(renamed[0].starts_with(r.git.join("stw/stale-refs")));
    assert!(!r.git.join(MAIN).exists() && !lock_of(&r.git.join(MAIN)).exists());
    assert!(!r.git.join("stw/stale-refs").exists());
    assert_eq!(fs::read(r.git.join("packed-refs")).unwrap(), packed);
}

#[test]
fn every_stale_entry_is_cleared_in_one_call_the_needed_ones_first() {
    let mut names = vec![
        "refs/heads/aaa".to_string(),
        MAIN.to_string(),
        "refs/stw/data/entry".to_string(),
        "refs/tags/v1".to_string(),
    ];
    names.extend((0..44).map(|i| format!("refs/stw/changes/C{i:02}")));
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let r = Repo::new(&names);
    let (cleared, broken, line) = r.run(&r.stale(&names));
    assert!(broken.is_empty(), "{broken:?}");
    assert_eq!(cleared.len(), 48, "{line}");
    assert_eq!(cleared[0], MAIN);
    assert!(cleared[1].starts_with("refs/stw/"), "{cleared:?}");
    assert_eq!(cleared[47], "refs/tags/v1");
    assert!(line.contains("cleared 48 stale ref entries") && line.ends_with(" and 40 more"));
}

#[test]
fn a_lock_that_is_there_stays_and_nothing_is_done() {
    let r = Repo::new(&[MAIN]);
    let lock = lock_of(&r.git.join(MAIN));
    fs::write(&lock, "other").unwrap();
    left(&r, &r.stale(&[MAIN]), "a lock file is there");
    assert_eq!(fs::read_to_string(&lock).unwrap(), "other");
}

#[test]
fn a_reflog_that_ends_elsewhere_only_gets_a_report() {
    for id in [None, Some(ObjectId::null(gix::hash::Kind::Sha1))] {
        let r = Repo::new(&[MAIN]);
        r.log(MAIN, id.unwrap_or(r.other));
        left(&r, &r.stale(&[MAIN]), "the reflog ends at another value");
    }
    // no reflog at all is fine
    let r = Repo::new(&[MAIN]);
    fs::remove_file(r.git.join("logs").join(MAIN)).unwrap();
    assert_eq!(r.run(&r.stale(&[MAIN])).0, [MAIN]);
}

#[test]
fn without_a_usable_packed_value_the_entry_stays() {
    let r = Repo::new(&[]);
    let fake = r.stale(&[MAIN]);
    let (cleared, broken, _) = r.run(&fake);
    assert!(cleared.is_empty() && broken.len() == 1, "{broken:?}");
    assert!(fake.renamed.borrow().is_empty());

    let r = Repo::new(&[MAIN]);
    let missing = "0123456789012345678901234567890123456789";
    fs::write(r.git.join("packed-refs"), format!("{missing} {MAIN}\n")).unwrap();
    r.log(MAIN, ObjectId::from_hex(missing.as_bytes()).unwrap());
    left(
        &r,
        &r.stale(&[MAIN]),
        "object of the packed value is missing",
    );
}

#[test]
fn the_conditions_are_looked_at_again_under_the_lock() {
    let r = Repo::new(&[MAIN]);
    let mut fake = r.stale(&[MAIN]);
    fake.until_locked = true;
    let (cleared, _, line) = r.run(&fake);
    assert!(cleared.is_empty() && line.is_empty(), "{line}");
    assert!(fake.renamed.borrow().is_empty());
    assert!(!lock_of(&r.git.join(MAIN)).exists());

    let r = Repo::new(&[MAIN]);
    let mut fake = r.stale(&[MAIN]);
    let (log, id) = (r.git.join("logs").join(MAIN), r.other);
    fake.locked_read = Some(Box::new(move || {
        fs::write(&log, format!("{id} {id} T <t@e> 2 +0000\tx\n")).unwrap()
    }));
    let (cleared, _, line) = r.run(&fake);
    assert!(cleared.is_empty() && line.contains("reflog ends"), "{line}");
    assert!(fake.renamed.borrow().is_empty());
}

#[test]
fn a_listed_name_a_readable_file_and_a_link_are_not_touched() {
    let r = Repo::new(&[MAIN]);
    let mut fake = r.stale(&[MAIN]);
    fake.listed = true;
    let (cleared, _, line) = r.run(&fake);
    assert!(cleared.is_empty() && line.is_empty(), "{line}");

    let file = r.git.join(MAIN);
    fs::write(&file, format!("{}\n", r.other)).unwrap();
    let fake = r.stale(&[]);
    assert!(r.run(&fake).2.is_empty() && fake.renamed.borrow().is_empty());
    assert_eq!(fs::read_to_string(&file).unwrap(), format!("{}\n", r.other));

    fs::remove_file(&file).unwrap();
    std::os::unix::fs::symlink("/nonexistent/stw-test", &file).unwrap();
    let (cleared, broken, line) = r.run(&RealFs);
    assert!(cleared.is_empty() && line.is_empty(), "{line}");
    assert_eq!(broken.len(), 1);
    assert!(file.symlink_metadata().unwrap().file_type().is_symlink());
}

#[test]
fn a_file_that_turns_out_to_be_real_is_put_back() {
    let r = Repo::new(&[MAIN]);
    let mut fake = r.stale(&[MAIN]);
    let value = format!("{}\n", r.other);
    let written = value.clone();
    fake.rename = Some(Box::new(move |from, to| {
        fs::write(from, &written).unwrap();
        fs::rename(from, to).unwrap();
    }));
    let (cleared, _, line) = r.run(&fake);
    assert!(
        cleared.is_empty() && line.contains("was put back"),
        "{line}"
    );
    assert_eq!(fs::read_to_string(r.git.join(MAIN)).unwrap(), value);
    assert!(!fake.renamed.borrow()[0].exists());
}

#[test]
fn a_real_file_never_writes_over_a_newer_one() {
    let r = Repo::new(&[MAIN]);
    let mut fake = r.stale(&[MAIN]);
    fake.rename = Some(Box::new(|from, to| {
        fs::write(from, "moved\n").unwrap();
        fs::rename(from, to).unwrap();
        fs::write(from, "newer\n").unwrap();
    }));
    let (cleared, _, line) = r.run(&fake);
    assert!(cleared.is_empty() && line.contains("kept as"), "{line}");
    assert_eq!(fs::read_to_string(r.git.join(MAIN)).unwrap(), "newer\n");
    let kept = fake.renamed.borrow()[0].clone();
    assert_eq!(fs::read_to_string(kept).unwrap(), "moved\n");
}

#[test]
fn a_taken_name_is_not_used() {
    let r = Repo::new(&[MAIN]);
    let dir = r.git.join("stw/stale-refs");
    fs::create_dir_all(&dir).unwrap();
    let taken = dir.join(format!("refs%2Fheads%2Fmain.{}.0", std::process::id()));
    fs::write(&taken, "kept\n").unwrap();
    let fake = r.stale(&[MAIN]);
    assert_eq!(r.run(&fake).0, [MAIN]);
    assert_ne!(fake.renamed.borrow()[0], taken);
    assert_eq!(fs::read_to_string(&taken).unwrap(), "kept\n");
}

#[test]
fn cleared_counts_only_when_git_reads_the_packed_value() {
    let r = Repo::new(&[MAIN]);
    let mut fake = r.stale(&[MAIN]);
    fake.rename = Some(Box::new(|from, _| fs::write(from, "no value\n").unwrap()));
    let (cleared, _, line) = r.run(&fake);
    assert!(cleared.is_empty(), "{line}");
    assert!(line.contains("does not read the packed value"), "{line}");
    assert_ne!(r.head, r.other);
}

#[test]
fn a_ref_that_can_be_read_after_a_failure_is_not_reported() {
    // `pack-refs` or a commit on the other side: another value than the one stw looked at
    let r = Repo::new(&[MAIN]);
    let mut fake = r.stale(&[MAIN]);
    let value = format!("{}\n", r.other);
    fake.rename = Some(Box::new(move |from, _| fs::write(from, &value).unwrap()));
    let (cleared, broken, line) = r.run(&fake);
    assert!(cleared.is_empty() && broken.is_empty(), "{broken:?}");
    assert!(line.is_empty(), "{line}");
    assert_ne!(r.head, r.other);
}

#[test]
fn a_file_or_a_directory_that_may_not_be_read_is_not_touched() {
    for in_listing in [false, true] {
        let r = Repo::new(&[MAIN]);
        let mut fake = r.stale(&[MAIN]);
        let denied = Some(ErrorKind::PermissionDenied);
        if in_listing {
            fake.list_error = denied;
        } else {
            fake.read_error = denied;
        }
        let (cleared, _, line) = r.run(&fake);
        assert!(
            cleared.is_empty() && line.is_empty(),
            "{in_listing}: {line}"
        );
        assert!(fake.renamed.borrow().is_empty());
        assert!(!lock_of(&r.git.join(MAIN)).exists());
    }
}

/// The state an interrupted run leaves: the file is moved, the lock is still there.
fn interrupted(r: &Repo, name: &str) -> (PathBuf, PathBuf) {
    let dir = r.git.join("stw/stale-refs");
    fs::create_dir_all(&dir).unwrap();
    let file = dir.join(format!("{}.7.0", name.replace('/', "%2F")));
    fs::write(&file, format!("{}\n", r.other)).unwrap();
    let lock = lock_of(&r.git.join(name));
    fs::write(&lock, "").unwrap();
    (file, lock)
}

#[test]
fn a_moved_file_that_was_not_put_back_is_reported_with_the_way_back() {
    let r = Repo::new(&[MAIN]);
    let (file, lock) = interrupted(&r, MAIN);
    let (found, _) = inspect_with(&RealFs, &r.repo, &[]);
    assert_eq!(found.broken.len(), 1);
    assert!(found.aside.is_empty());
    let report = found.broken[0].json();
    assert_eq!(report["ref"], MAIN);
    assert_eq!(report["head"], true);
    let message = report["message"].as_str().unwrap();
    for part in [
        "did not put it back",
        &r.other.to_string(),
        "do not delete",
        lock.to_str().unwrap(),
        file.to_str().unwrap(),
    ] {
        assert!(message.contains(part), "{part}: {message}");
    }
    // nothing is repaired by itself
    assert!(file.exists() && lock.exists() && !r.git.join(MAIN).exists());
    let repair = report["repair"].as_str().unwrap();
    let source = super::super::word(file.to_str().unwrap()).unwrap();
    let target = r.git.join(MAIN);
    let target = super::super::word(target.to_str().unwrap()).unwrap();
    assert!(
        repair.contains(&format!(" && ln {source} {target} && rm ")),
        "{repair}"
    );
    assert!(message.contains(repair));
}

#[test]
fn a_moved_file_next_to_a_newer_one_or_of_another_ref_is_for_status_only() {
    let r = Repo::new(&[MAIN, "refs/tags/v1"]);
    let (file, _) = interrupted(&r, "refs/tags/v1");
    let (found, _) = inspect_with(&RealFs, &r.repo, &[]);
    assert!(found.broken.is_empty());
    assert_eq!(found.aside.len(), 1);
    assert!(found.aside[0].text().contains("did not put it back"));

    fs::write(r.git.join("refs/tags/v1"), format!("{}\n", r.head)).unwrap();
    let (found, _) = inspect_with(&RealFs, &r.repo, &[]);
    let text = found.aside[0].text();
    assert!(text.contains("has a file again"), "{text}");
    assert_eq!(found.aside[0].json()["repair"], serde_json::Value::Null);
    assert!(file.exists());
}

#[test]
fn reftable_refs_are_left_alone() {
    let mut r = Repo::new(&[MAIN]);
    let mut config = r.repo.config_snapshot_mut();
    config
        .set_raw_value("extensions.refStorage", "reftable")
        .unwrap();
    config.commit().unwrap();
    let fake = r.stale(&[MAIN]);
    let (cleared, broken, line) = r.run(&fake);
    assert!(cleared.is_empty() && broken.is_empty() && line.is_empty());
    assert!(fake.renamed.borrow().is_empty());
}

#[test]
fn a_name_keeps_its_literal_percent_while_separators_are_decoded() {
    assert_eq!(
        super::decode_leaf("release%2Fnotes%252Fdraft"),
        "release/notes%2Fdraft"
    );
    assert_eq!(super::decode_leaf("release%2F100%25"), "release/100%");
}
