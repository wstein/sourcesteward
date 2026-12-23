//! A ref that exists but cannot be read by Git. Seen on a shared virtiofs volume after `git pack-refs` on the other
//! side deleted the loose file: `lstat` of `refs/heads/main` still succeeds, `open` says "no such file". Git takes
//! the value of `packed-refs` only when `lstat` says ENOENT (`refs/files-backend.c`), so for Git the branch looks
//! unborn (every file new, a commit would have no parent), while gix opens at once and resolves. The check therefore
//! asks what Git would get, not what gix gets. That one state is cleared first (`stale`): the entry goes, no ref
//! value is written. Everything else is left as it is: stw writes no ref here, it names the command for the person.
//! Refs in the reftable format are not looked at.
//!
//! A ref is reported only with evidence that it exists: `lstat` finds its loose file and it cannot be read or holds
//! no value, or it has neither a loose file nor a `packed-refs` entry while its reflog names a value. A branch that
//! was never born has none of these.
use std::io::{ErrorKind, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use gix::bstr::ByteSlice;
use gix::ObjectId;
use serde_json::{json, Value};

use crate::github::reads::escape_untrusted;

mod stale;

use stale::{Kind, RealFs, RefFs};

/// How long to wait before a finding is looked at a second time.
const RECHECK: std::time::Duration = std::time::Duration::from_millis(50);

/// The local default branches: what `land` moves and `save` bounds the own commits with.
pub(crate) const MAIN_LINES: [&str; 2] = ["refs/heads/main", "refs/heads/master"];

const PACKED: &str = "packed-refs";
const REFLOG: &str = "reflog";

/// One ref that exists and cannot be read.
#[derive(Clone, Debug)]
pub(crate) struct Broken {
    /// The full ref name.
    pub refname: String,
    /// HEAD of this work tree stands on it.
    pub head: bool,
    reason: String,
    /// The values other places know, with the place.
    known: Vec<(&'static str, ObjectId)>,
    /// The command for the person; only for one known value whose object is there.
    repair: Option<String>,
    note: String,
    /// The command that reads the ref again; None when a word of it cannot be written.
    read_again: Option<String>,
    /// The text of a finding that is not about an unreadable file.
    message: Option<String>,
}

impl Broken {
    /// The one text of every place that reports or refuses; all text from outside is escaped.
    pub fn text(&self) -> String {
        if let Some(message) = &self.message {
            return message.clone();
        }
        let name = escape(&self.refname);
        let read = self
            .read_again
            .as_ref()
            .map_or_else(String::new, |command| format!("`{command}`; "));
        let mut out = format!(
            "{name} exists but cannot be read: {}; {}. Do not commit: a commit made now could have no parent or a \
             stale one. Read it again first ({read}a shared or network file system may answer from a stale cache)",
            escape(&self.reason),
            self.note
        );
        match &self.repair {
            Some(command) => out += &format!("; to repair it yourself: {command}"),
            None => out += "; no repair command is proposed",
        }
        out
    }

    pub fn json(&self) -> Value {
        json!({
            "ref": self.refname,
            "head": self.head,
            "reason": self.reason,
            "known": self.known.iter().map(|(source, id)| json!({"source": source, "value": id.to_string()}))
                .collect::<Vec<_>>(),
            "repair": self.repair,
            "message": self.text(),
        })
    }
}

/// All findings as one text.
pub(crate) fn text(found: &[Broken]) -> String {
    found
        .iter()
        .map(Broken::text)
        .collect::<Vec<_>>()
        .join("\n")
}

fn escape(s: &str) -> String {
    escape_untrusted(s, 4096).0
}

/// What one look found.
#[derive(Debug, Default)]
pub(crate) struct Inspection {
    pub broken: Vec<Broken>,
    /// Refs whose stale entry was cleared by this call.
    pub cleared: Vec<String>,
    /// Moved files of refs that were not asked for, or that have an available file: for `status` only.
    pub aside: Vec<Broken>,
}

/// Clear the stale entries of packed refs, then look at the branch of HEAD and at `refs`, each with its upstream.
/// What was cleared or could not be is one line on stderr.
pub(crate) fn inspect(repo: &gix::Repository, refs: &[&str]) -> Inspection {
    let (found, line) = inspect_with(&RealFs, repo, refs);
    if let Some(line) = line {
        eprintln!("{line}");
    }
    found
}

fn inspect_with(
    fs: &dyn RefFs,
    repo: &gix::Repository,
    refs: &[&str],
) -> (Inspection, Option<String>) {
    let format = repo.config_snapshot().string("extensions.refStorage");
    if format.is_some_and(|f| f.eq_ignore_ascii_case(b"reftable")) {
        return (Inspection::default(), None);
    }
    let head = std::fs::read_to_string(repo.git_dir().join("HEAD")).ok();
    let head = head.as_deref().and_then(|t| symref_target(t.as_bytes()));
    let mut wanted: Vec<(String, bool)> = head.iter().map(|h| (h.clone(), true)).collect();
    wanted.extend(refs.iter().map(|r| (r.to_string(), false)));
    for (name, _) in wanted.clone() {
        if let Some(upstream) = upstream(repo, &name) {
            wanted.push((upstream, false));
        }
    }
    let cleared = stale::clear(
        fs,
        repo,
        &wanted.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(),
    );
    let mut seen = std::collections::BTreeSet::new();
    let mut out: Vec<Broken> = Vec::new();
    for (name, is_head) in wanted {
        // a symbolic ref leads on to the ref that holds the value
        let mut at = name;
        for _ in 0..5 {
            if !seen.insert(at.clone()) {
                break;
            }
            match loose(fs, repo.common_dir(), &at) {
                Loose::Symref(next) => at = next,
                Loose::Value => break,
                _ => {
                    out.extend(confirm(fs, repo, &at, is_head, || {
                        std::thread::sleep(RECHECK)
                    }));
                    break;
                }
            }
        }
    }
    for broken in &mut out {
        if let Some((_, why)) = cleared.left.iter().find(|(n, _)| *n == broken.refname) {
            broken.note += &format!("; stw did not clear the stale entry: {why}");
        }
    }
    let line = cleared.line();
    let mut aside = Vec::new();
    for (found, unavailable) in
        moved_files(fs, repo, head.as_deref(), || std::thread::sleep(RECHECK))
    {
        // A held ref without an available file must be part of the requested findings.
        if unavailable && seen.contains(&found.refname) {
            out.retain(|b| b.refname != found.refname);
            out.push(found);
        } else {
            aside.push(found);
        }
    }
    (
        Inspection {
            broken: out,
            cleared: cleared.cleared,
            aside,
        },
        line,
    )
}

/// The files that were moved out of `refs/` and are still there, each with whether its ref file is unavailable. Looked
/// at twice: another stw run may be between its rename and the way back.
fn moved_files(
    fs: &dyn RefFs,
    repo: &gix::Repository,
    head: Option<&str>,
    pause: impl FnOnce(),
) -> Vec<(Broken, bool)> {
    let found = stale::moved(repo.common_dir());
    if found.is_empty() {
        return Vec::new();
    }
    pause();
    found
        .into_iter()
        .filter(|m| m.file.symlink_metadata().is_ok())
        .map(|m| moved_finding(fs, repo, head, m))
        .collect()
}

/// The report of one moved file, with the way back for the person. stw does not take it itself.
fn moved_finding(
    fs: &dyn RefFs,
    repo: &gix::Repository,
    head: Option<&str>,
    moved: stale::Moved,
) -> (Broken, bool) {
    let stale::Moved { refname, file } = moved;
    let common =
        std::path::absolute(repo.common_dir()).unwrap_or_else(|_| repo.common_dir().into());
    let path = common.join(&refname);
    let lock = common.join(format!("{refname}.lock"));
    let entry = fs.lstat(&path);
    let missing = matches!(&entry, Err(e) if e.kind() == ErrorKind::NotFound);
    // A directory is not an available ref file, but it is occupied and must not get a repair action.
    let unavailable = missing || matches!(&entry, Ok(Kind::Dir));
    let locked = lock.symlink_metadata().is_ok();
    let file = std::path::absolute(&file).unwrap_or(file);
    let value = read_start(&file, 1024)
        .ok()
        .and_then(|c| c.fields().next().and_then(|id| ObjectId::from_hex(id).ok()));
    let held = value.map_or_else(String::new, |id| format!(" (value {id})"));
    let shown = |p: &Path| escape(&p.display().to_string());
    let name = escape(&refname);
    let repair = missing
        .then(|| {
            let quoted = |p: &Path| word(p.to_str()?);
            // `ln` never writes over a file
            let mut command = format!(
                "mkdir -p {} && ln {} {} && rm {}",
                quoted(path.parent()?)?,
                quoted(&file)?,
                quoted(&path)?,
                quoted(&file)?
            );
            if locked {
                command += &format!(" {}", quoted(&lock)?);
            }
            Some(command)
        })
        .flatten();
    let message = if missing {
        let mut text = format!(
            "{name} may read as an older value: stw moved its file to {} and did not put it back{held}. Do not \
             commit until it is back",
            shown(&file)
        );
        if locked {
            text += &format!(
                "; do not delete {} by itself, Git would then take the value of packed-refs",
                shown(&lock)
            );
        }
        match &repair {
            Some(command) => text + &format!("; to put it back yourself: {command}"),
            None => text + &format!("; move it back to {} yourself", shown(&path)),
        }
    } else {
        let mut text = occupied_moved_message(&name, &shown(&file), &held, entry.ok());
        if locked {
            text += &format!("; the lock {} is there too", shown(&lock));
        }
        text
    };
    let broken = Broken {
        head: head == Some(refname.as_str()),
        refname,
        reason: "its file was moved away by stw and is still there".into(),
        known: value.map(|id| ("moved file", id)).into_iter().collect(),
        repair,
        note: String::new(),
        read_again: None,
        message: Some(message),
    };
    (broken, unavailable)
}

fn occupied_moved_message(name: &str, file: &str, held: &str, entry: Option<Kind>) -> String {
    if entry == Some(Kind::Dir) {
        return format!(
            "{name} has a directory at its path, and stw still holds the file it moved away: {file}{held}. Inspect the directory and the held file before making changes"
        );
    }
    format!(
        "{name} has a file again, and stw still holds one it had moved away: {file}{held}. Compare the two values, then delete the moved file"
    )
}

/// A finding counts when it is there twice: Git writes the reflog of a new branch before it renames the ref
/// into place, so one look can fall between the two.
fn confirm(
    fs: &dyn RefFs,
    repo: &gix::Repository,
    refname: &str,
    head: bool,
    pause: impl FnOnce(),
) -> Option<Broken> {
    let look = || match loose(fs, repo.common_dir(), refname) {
        Loose::Value | Loose::Symref(_) => None,
        state => judge(repo, refname.to_string(), head, state),
    };
    look()?;
    pause();
    look()
}

fn upstream(repo: &gix::Repository, refname: &str) -> Option<String> {
    refname.strip_prefix("refs/heads/")?;
    let name = gix::refs::FullName::try_from(refname).ok()?;
    let tracking = repo
        .branch_remote_tracking_ref_name(name.as_ref(), gix::remote::Direction::Fetch)?
        .ok()?;
    Some(tracking.as_bstr().to_str_lossy().into_owned())
}

/// The target of `ref: <name>`, if it is a well-formed ref name.
fn symref_target(content: &[u8]) -> Option<String> {
    let target = content.strip_prefix(b"ref:")?.trim();
    let name = gix::refs::FullName::try_from(target.as_bstr()).ok()?;
    let name = name.as_bstr().to_str().ok()?;
    name.starts_with("refs/").then(|| name.to_string())
}

/// What the loose file of a ref says.
enum Loose {
    Value,
    Symref(String),
    /// `lstat` finds no file (or a directory in its place): `packed-refs` answers for it, for Git too.
    Absent,
    /// `lstat` finds the file, but it gives no value. `in_the_way`: Git refuses to update the ref while the file is there.
    Defect {
        reason: String,
        in_the_way: bool,
    },
    /// `lstat` itself fails, not with "no such file": Git cannot read the ref, and no command would help.
    Hidden(String),
}

/// The first `limit` bytes of a file; a FIFO does not block.
fn read_start(path: &Path, limit: u64) -> std::io::Result<Vec<u8>> {
    let file = crate::review_body::open_review_body_file(path)?;
    if !file.metadata()?.is_file() {
        return Err(std::io::Error::other("not a regular file"));
    }
    let mut out = Vec::new();
    file.take(limit).read_to_end(&mut out)?;
    Ok(out)
}

fn loose(fs: &dyn RefFs, common: &Path, refname: &str) -> Loose {
    let path = common.join(refname);
    // the order of Git: `lstat` first; only its ENOENT leads to `packed-refs`
    let kind = match fs.lstat(&path) {
        Ok(kind) => kind,
        // a part of the name is a file: the ref does not exist
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            return Loose::Absent
        }
        Err(e) => return Loose::Hidden(format!("stat on its file fails ({e})")),
    };
    if kind == Kind::Dir {
        return Loose::Absent;
    }
    // Git reads a link into `refs/` as a symbolic ref
    if kind == Kind::Link {
        if let Some(target) = std::fs::read_link(&path)
            .ok()
            .and_then(|t| symref_target(format!("ref: {}", t.to_str()?).as_bytes()))
        {
            return Loose::Symref(target);
        }
    }
    let defect = |reason: String, in_the_way| Loose::Defect { reason, in_the_way };
    match fs.read(&path) {
        Ok(content) if content.starts_with(b"ref:") => match symref_target(&content) {
            Some(target) => Loose::Symref(target),
            None => defect("its file names no valid ref".into(), true),
        },
        Ok(content) if content.trim().is_empty() => defect("its file is empty".into(), true),
        Ok(content) => match content.fields().next().map(ObjectId::from_hex) {
            Some(Ok(id)) if !id.is_null() => Loose::Value,
            _ => defect("its file holds no object name".into(), true),
        },
        // removed while we looked (`git pack-refs`): `lstat` says so now
        Err(e) if e.kind() == ErrorKind::NotFound && fs.lstat(&path).is_err() => Loose::Absent,
        Err(e) => defect(
            format!("stat finds its file, but it cannot be opened ({e})"),
            e.kind() != ErrorKind::NotFound,
        ),
    }
}

/// What one of the other places knows.
enum Source {
    Nothing,
    Value(ObjectId),
    Unreadable,
}

fn packed(common: &Path, refname: &str) -> Source {
    let path = common.join(PACKED);
    let content = match read_start(&path, 64 << 20) {
        Ok(content) => content,
        Err(e) if e.kind() == ErrorKind::NotFound && path.symlink_metadata().is_err() => {
            return Source::Nothing
        }
        Err(_) => return Source::Unreadable,
    };
    content
        .lines()
        .find_map(|line| {
            let (id, name) = line.split_once_str(" ")?;
            (name == refname.as_bytes()).then(|| ObjectId::from_hex(id).ok())?
        })
        .map_or(Source::Nothing, Source::Value)
}

/// The new value of the last reflog entry.
fn reflog(common: &Path, refname: &str) -> Source {
    let path = common.join("logs").join(refname);
    if path.is_dir() {
        return Source::Nothing;
    }
    let tail = || -> std::io::Result<Vec<u8>> {
        let mut file = crate::review_body::open_review_body_file(&path)?;
        let meta = file.metadata()?;
        if !meta.is_file() {
            return Err(std::io::Error::other("not a regular file"));
        }
        file.seek(SeekFrom::Start(meta.len().saturating_sub(64 << 10)))?;
        let mut out = Vec::new();
        file.take(64 << 10).read_to_end(&mut out)?;
        Ok(out)
    };
    let content = match tail() {
        Ok(content) => content,
        // no reflog; a link that leads nowhere is one that cannot be read
        Err(e) if e.kind() == ErrorKind::NotFound && path.symlink_metadata().is_err() => {
            return Source::Nothing
        }
        Err(_) => return Source::Unreadable,
    };
    let last = content.lines().rev().find(|l| !l.trim().is_empty());
    match last.and_then(|l| l.fields().nth(1)).map(ObjectId::from_hex) {
        Some(Ok(id)) if !id.is_null() => Source::Value(id),
        Some(Ok(_)) | None => Source::Nothing,
        Some(Err(_)) => Source::Unreadable,
    }
}

/// A shell word; None for text that must not reach a command line of a person (control or invisible characters).
fn word(s: &str) -> Option<String> {
    (escape_untrusted(s, usize::MAX).0 == s).then(|| crate::oplog::undo_plan::shell_word(s))
}

fn judge(repo: &gix::Repository, refname: String, head: bool, state: Loose) -> Option<Broken> {
    let common = repo.common_dir();
    let sources = [
        (PACKED, packed(common, &refname)),
        (REFLOG, reflog(common, &refname)),
    ];
    let mut known = Vec::new();
    let mut unreadable = Vec::new();
    for (source, found) in sources {
        match found {
            Source::Value(id) => known.push((source, id)),
            Source::Unreadable => unreadable.push(source),
            Source::Nothing => {}
        }
    }
    let (reason, in_the_way) = match state {
        Loose::Defect { reason, in_the_way } => (reason, in_the_way),
        Loose::Hidden(reason) => {
            unreadable.push("its file");
            (reason, false)
        }
        // `packed-refs` holds it: the ref resolves
        _ if known.iter().any(|(source, _)| *source == PACKED) => return None,
        _ if known.is_empty() => return None,
        _ if unreadable.contains(&PACKED) => (
            "there is no file for it and packed-refs cannot be read, but it has a reflog"
                .to_string(),
            false,
        ),
        _ => (
            "there is no file for it and no packed-refs entry, but it has a reflog".to_string(),
            false,
        ),
    };
    let mut values: Vec<ObjectId> = known.iter().map(|(_, id)| *id).collect();
    values.dedup();
    let listing = known
        .iter()
        .map(|(source, id)| format!("{id} ({source})"))
        .collect::<Vec<_>>()
        .join(", ");
    let mut note = match values.len() {
        0 => "no value is known from packed-refs or the reflog".to_string(),
        1 => format!("known value {listing}"),
        _ => format!("the known values differ: {listing}; check which one is right"),
    };
    for source in unreadable.iter().filter(|s| **s != "its file") {
        note += &format!("; {source} cannot be read either");
    }
    let mut value = (values.len() == 1 && unreadable.is_empty()).then(|| values[0]);
    if value.is_some_and(|id| !repo.has_object(id)) {
        note += "; the object of that value is missing";
        value = None;
    }
    let packed = known.iter().find(|(source, _)| *source == PACKED);
    let repair =
        value.and_then(|id| command(repo, &refname, id, packed.map(|(_, id)| *id), in_the_way));
    let read_again = git_line(repo, &["rev-parse", "--verify", &refname]);
    Some(Broken {
        refname,
        head,
        reason,
        known,
        repair,
        note,
        read_again,
        message: None,
    })
}

/// The one way to write a `git` command that the person pastes: `git -C DIR ARGS`, every word quoted.
fn git_line(repo: &gix::Repository, args: &[&str]) -> Option<String> {
    let dir: PathBuf = repo.workdir().unwrap_or_else(|| repo.git_dir()).into();
    let dir = std::path::absolute(dir).ok()?;
    let mut line = format!("git -C {}", word(dir.to_str()?)?);
    for arg in args {
        line.push(' ');
        line += &word(arg)?;
    }
    Some(line)
}

fn command(
    repo: &gix::Repository,
    refname: &str,
    id: ObjectId,
    packed: Option<ObjectId>,
    in_the_way: bool,
) -> Option<String> {
    // the expected old value: a ref that is readable again by the time of the paste must stay as it is. Without
    // its file the ref is what `packed-refs` says, else it does not exist (zeros).
    let old = packed
        .filter(|_| in_the_way)
        .unwrap_or_else(|| ObjectId::null(id.kind()));
    let update = git_line(
        repo,
        &["update-ref", refname, &id.to_string(), &old.to_string()],
    )?;
    if !in_the_way {
        return Some(update);
    }
    // Git refuses to update a ref whose file it cannot use: move the file out of `refs/` first
    let common = std::path::absolute(repo.common_dir()).ok()?;
    let common = std::fs::canonicalize(&common).unwrap_or(common);
    let leaf = refname.replace('/', "-");
    // nothing is moved when Git can read the ref again
    let probe = git_line(repo, &["rev-parse", "--verify", "-q", refname])?;
    Some(format!(
        "! {probe} >/dev/null && mv -n {} {} && {update}",
        word(common.join(refname).to_str()?)?,
        word(common.join(format!("stw-broken-{leaf}")).to_str()?)?
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_occupied_directory_is_named_as_a_directory() {
        let text = occupied_moved_message("entry", "saved item", "", Some(Kind::Dir));
        assert!(text.contains("directory"), "{text}");
        assert!(!text.contains("has a file again"), "{text}");
        assert!(!text.contains("delete"), "{text}");
        let file = occupied_moved_message("entry", "saved item", "", Some(Kind::File));
        assert!(file.contains("has a file again"), "{file}");
    }

    #[test]
    fn the_directory_diagnostic_has_no_repair_action() {
        struct DirectoryEntry;
        impl RefFs for DirectoryEntry {
            fn lstat(&self, _path: &Path) -> std::io::Result<Kind> {
                Ok(Kind::Dir)
            }
            fn read(&self, _path: &Path) -> std::io::Result<Vec<u8>> {
                unreachable!("diagnosis needs only the entry kind")
            }
            fn listed(&self, _path: &Path) -> std::io::Result<bool> {
                unreachable!("diagnosis needs only the entry kind")
            }
            fn rename(&self, _from: &Path, _to: &Path) -> std::io::Result<()> {
                unreachable!("diagnosis must not rename anything")
            }
        }
        let tmp = tempfile::tempdir().unwrap();
        gix::init(tmp.path()).unwrap();
        let repo = crate::repo::open(tmp.path()).unwrap();
        let held = tmp.path().join("held-item");
        std::fs::write(&held, "example\n").unwrap();
        let (finding, unavailable) = moved_finding(
            &DirectoryEntry,
            &repo,
            None,
            stale::Moved {
                refname: "refs/heads/topic".into(),
                file: held,
            },
        );
        assert!(unavailable);
        assert!(finding.repair.is_none());
        let message = finding.text();
        assert!(message.contains("directory"), "{message}");
        assert!(!message.contains("has a file again"), "{message}");
    }

    #[test]
    fn a_moved_file_returned_between_looks_is_not_reported() {
        let tmp = tempfile::tempdir().unwrap();
        gix::init(tmp.path()).unwrap();
        let repo = crate::repo::open(tmp.path()).unwrap();
        let dir = repo.common_dir().join("stw/stale-refs");
        std::fs::create_dir_all(&dir).unwrap();
        let returned = dir.join("refs%2Fheads%2Freturned.1.0");
        let remaining = dir.join("refs%2Fheads%2Fremaining.1.0");
        std::fs::write(&returned, "example\n").unwrap();
        std::fs::write(&remaining, "example\n").unwrap();
        let result = moved_files(&RealFs, &repo, None, || {
            std::fs::remove_file(&returned).unwrap();
        });
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].0.refname, "refs/heads/remaining");
    }

    #[test]
    fn a_ref_that_is_there_at_the_second_look_is_not_reported() {
        let tmp = tempfile::tempdir().unwrap();
        gix::init(tmp.path()).unwrap();
        let repo = crate::repo::open(tmp.path()).unwrap();
        let name = "refs/heads/main";
        let log = repo.common_dir().join("logs").join(name);
        std::fs::create_dir_all(log.parent().unwrap()).unwrap();
        let id = "0123456789012345678901234567890123456789";
        std::fs::write(&log, format!("{id} {id} T <t@e> 1 +0000\tx\n")).unwrap();
        assert!(confirm(&RealFs, &repo, name, true, || {}).is_some());
        // the branch is being made: the reflog is there, the file follows
        let file = repo.common_dir().join(name);
        let late = confirm(&RealFs, &repo, name, true, || {
            std::fs::write(&file, format!("{id}\n")).unwrap()
        });
        assert!(late.is_none(), "{late:?}");
    }
}
