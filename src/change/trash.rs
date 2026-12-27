//! The trash of closed change worktrees. Closing moves the whole worktree, ignored files included, to
//! `<repo>/.worktrees/.trash/<ID>-<UTC date>` with `git worktree move`, so the git registration follows it;
//! `reopen` moves it back. `purge` empties the trash by age and size: a plan first, then `--apply --plan-sum`.
//! It deletes only folders directly below the trash, never through a link, and never one that a git
//! registration or an open change ties to another place.
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use super::store::{now, Ctx, LIVE};
use super::{id, Refusal, Report, Result};
use crate::git_runner::{self, Op, WorktreeOp};
use crate::output::p2s;

pub const DIR: &str = ".trash";
pub const DEFAULT_MAX_SIZE: &str = "2GiB";
/// How long the worktree of an abandoned Change stays in the trash, and (also for a Change of unknown kind) of a landed one.
pub const KEEP_ABANDONED_DAYS: u64 = 30;
pub const KEEP_LANDED_DAYS: u64 = 3;
const STAMP: usize = 16;

pub fn dir(ctx: &Ctx) -> PathBuf {
    ctx.worktrees().join(DIR)
}

/// `20261219T101500Z`: the UTC date of a closing, sortable as text.
pub fn stamp(secs: u64) -> String {
    crate::lint_pr_cmd::rfc3339_utc(secs as i64).replace(['-', ':'], "")
}

/// The trash must be a real folder: a link (checked without following it) would lead out of `.worktrees/`.
/// `Ok(false)` when there is none yet.
pub fn plain_dir(ctx: &Ctx) -> Result<bool> {
    let trash = dir(ctx);
    match trash.symlink_metadata() {
        Err(_) => Ok(false),
        Ok(m) if m.is_dir() => Ok(true),
        Ok(_) => Err(Refusal::new(
            "unsafe-path",
            format!("{} is not a plain folder (a link?)", trash.display()),
            "stw change",
        )),
    }
}

/// A folder of the trash that nobody else uses; nothing is created. A second closing in the same second
/// gets `-1`, `-2`, ...
pub fn fresh_path(ctx: &Ctx, cid: &str) -> Result<PathBuf> {
    let trash = dir(ctx);
    plain_dir(ctx)?;
    let base = format!("{cid}-{}", stamp(now()));
    let mut path = trash.join(&base);
    let mut n = 0;
    while path.symlink_metadata().is_ok() {
        n += 1;
        path = trash.join(format!("{base}-{n}"));
    }
    Ok(path)
}

/// `<ID>-<YYYYMMDDTHHMMSSZ>[-N]` as (id, stamp, N).
fn parse(name: &str) -> Option<(&str, &str, u64)> {
    let (cid, rest) = name.split_once('-')?;
    if !id::is_canonical(cid) || rest.len() < STAMP || !rest.is_char_boundary(STAMP) {
        return None;
    }
    let (stamp, tail) = rest.split_at(STAMP);
    let b = stamp.as_bytes();
    let shape = b.iter().enumerate().all(|(i, c)| match i {
        8 => *c == b'T',
        15 => *c == b'Z',
        _ => c.is_ascii_digit(),
    });
    let n = match tail {
        "" => 0,
        t => t.strip_prefix('-')?.parse().ok().filter(|n: &u64| *n > 0)?,
    };
    shape.then_some((cid, stamp, n))
}

/// Seconds since the epoch of a stamp (UTC).
fn epoch(stamp: &str) -> Option<u64> {
    let n = |r: std::ops::Range<usize>| stamp.get(r)?.parse::<i64>().ok();
    let (y, m, d) = (n(0..4)?, n(4..6)?, n(6..8)?);
    let (h, mi, s) = (n(9..11)?, n(11..13)?, n(13..15)?);
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) || h > 23 || mi > 59 || s > 60 {
        return None;
    }
    // days from civil (Howard Hinnant)
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    u64::try_from(days * 86_400 + h * 3600 + mi * 60 + s).ok()
}

/// The newest folder of the trash that holds the worktree of `cid`.
pub fn newest(ctx: &Ctx, cid: &str) -> Option<PathBuf> {
    fs::read_dir(dir(ctx))
        .ok()?
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let (id, stamp, n) = parse(&name)?;
            (id == cid && id::is_canonical(id)).then(|| ((stamp.to_string(), n), e.path()))
        })
        .max()
        .map(|(_, path)| path)
}

/// `git worktree move`: the registration follows the folder. Nothing is copied.
pub fn relocate(ctx: &Ctx, from: &Path, to: &Path) -> std::result::Result<(), String> {
    let text = |p: &Path| {
        p.to_str()
            .map(str::to_string)
            .ok_or_else(|| "the path is not UTF-8".to_string())
    };
    let op = WorktreeOp::MoveWorktree {
        from: text(from)?,
        to: text(to)?,
    };
    git_runner::shared()
        .run(&ctx.main, Op::Worktree(op))
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Bytes of the files below `path` (links not followed) and whether a git repository of its own lies below it.
fn size_of(path: &Path, depth: u32) -> (u64, bool) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return (0, false);
    };
    if !meta.is_dir() {
        return (meta.len(), false);
    }
    let mut total = (0u64, false);
    for e in fs::read_dir(path).into_iter().flatten().flatten() {
        let (size, nested) = size_of(&e.path(), depth + 1);
        total.0 = total.0.saturating_add(size);
        total.1 |= nested || (depth > 0 && e.file_name() == ".git");
    }
    total
}

/// `2GiB`, `500MiB`, `10K`, `1024`: powers of 1024.
pub fn parse_size(text: &str) -> Option<u64> {
    let text = text.trim();
    let split = text
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(text.len());
    let (digits, unit) = text.split_at(split);
    let value: u64 = digits.parse().ok()?;
    let shift = match unit.to_ascii_lowercase().as_str() {
        "" | "b" => 0,
        "k" | "kib" => 10,
        "m" | "mib" => 20,
        "g" | "gib" => 30,
        "t" | "tib" => 40,
        _ => return None,
    };
    value.checked_mul(1u64 << shift)
}

/// `14d` as 14.
pub fn parse_days(text: &str) -> Option<u64> {
    text.trim().strip_suffix('d')?.parse().ok()
}

enum Tie {
    /// Registered with git at this folder.
    Registered,
    /// No registration (or one that git pruned): a plain folder.
    Plain,
    /// A repository of its own, or a registration for another place.
    Elsewhere,
}

fn tie(ctx: &Ctx, entry: &Path) -> Tie {
    if ctx.registered_admin(entry).is_some() {
        return Tie::Registered;
    }
    match entry.join(".git").symlink_metadata() {
        Err(_) => Tie::Plain,
        // a `.git` file that names this repository's admin dir for another place
        Ok(m) if m.is_file() && ctx.admin_dir(entry).is_none() => {
            let text = fs::read_to_string(entry.join(".git")).unwrap_or_default();
            let inside = text
                .trim()
                .strip_prefix("gitdir:")
                .map(|t| Path::new(t.trim()).starts_with(ctx.common.join("worktrees")));
            if inside == Some(true) {
                Tie::Plain
            } else {
                Tie::Elsewhere
            }
        }
        Ok(_) => Tie::Elsewhere,
    }
}

struct Item {
    name: String,
    path: PathBuf,
    id: Option<String>,
    stamp: Option<String>,
    secs: Option<u64>,
    size: u64,
    kind: Option<String>,
    notes: Vec<String>,
    tie: Tie,
    keep: Option<&'static str>,
    delete: Option<String>,
}

pub struct Options {
    /// `--older-than`: replaces the days of both kinds.
    pub older_days: Option<u64>,
    pub max_size: u64,
}

impl Options {
    fn days(&self, kind: Option<&str>) -> u64 {
        self.older_days.unwrap_or(match kind {
            Some("landed") => KEEP_LANDED_DAYS,
            _ => KEEP_ABANDONED_DAYS,
        })
    }
}

fn collect(ctx: &Ctx, options: &Options, at: u64) -> Result<Vec<Item>> {
    Ok(collect_with_live(ctx, options, at, &ctx.ids(LIVE)?))
}

fn collect_with_live(ctx: &Ctx, options: &Options, at: u64, live: &BTreeSet<String>) -> Vec<Item> {
    let mut items = Vec::new();
    for entry in fs::read_dir(dir(ctx)).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = entry.path();
        let kind = path.symlink_metadata().map(|m| m.file_type());
        let real = kind.as_ref().is_ok_and(|t| t.is_dir());
        let parsed = parse(&name);
        let tie = if real { tie(ctx, &path) } else { Tie::Plain };
        let keep = if !real {
            Some("not-a-directory")
        } else if parsed.is_none() {
            Some("unknown-name")
        } else if parsed.is_some_and(|(cid, ..)| {
            live.contains(cid) || matches!(ctx.whole_id(LIVE, cid, "/meta"), Ok(Some(_)))
        }) {
            Some("change-open")
        } else if matches!(tie, Tie::Elsewhere) {
            Some("registered-elsewhere")
        } else {
            None
        };
        let record = parsed
            .and_then(|(cid, ..)| id::is_canonical(cid).then(|| ctx.load(cid).ok()).flatten());
        let kind = record.as_ref().and_then(|c| {
            c.facts("closed").last()?["status"]
                .as_str()
                .map(str::to_string)
        });
        let mut notes = Vec::new();
        let (size, nested) = if real { size_of(&path, 0) } else { (0, false) };
        if nested {
            notes.push("holds a git repository of its own below it".to_string());
        }
        if let (Some(change), Tie::Registered) = (&record, &tie) {
            let head = ctx
                .admin_dir(&path)
                .and_then(|admin| ctx.head_of(&admin).ok())
                .and_then(|(head, _)| head);
            if head.is_some_and(|head| head != change.head) {
                notes.push(
                    "HEAD is not the recorded head: commits made there stay only in this folder"
                        .to_string(),
                );
            }
        }
        items.push(Item {
            size,
            kind,
            notes,
            id: parsed.map(|p| p.0.to_string()),
            stamp: parsed.map(|p| p.1.to_string()),
            secs: parsed.and_then(|p| epoch(p.1)),
            name,
            path,
            tie,
            keep,
            delete: None,
        });
    }
    // oldest first; a name without a date sorts first and is never deleted
    items.sort_by(|a, b| (&a.stamp, &a.name).cmp(&(&b.stamp, &b.name)));
    for item in items.iter_mut().filter(|i| i.keep.is_none()) {
        let age = item.secs.map(|s| at.saturating_sub(s) / 86_400);
        let days = options.days(item.kind.as_deref());
        if age.is_some_and(|age| age >= days) {
            item.delete = Some(format!("older-than-{days}d"));
        }
    }
    let mut total: u64 = items
        .iter()
        .filter(|i| i.delete.is_none())
        .map(|i| i.size)
        .fold(0, u64::saturating_add);
    for item in items.iter_mut() {
        if total <= options.max_size {
            break;
        }
        if item.keep.is_none() && item.delete.is_none() {
            item.delete = Some("over-max-size".to_string());
            total = total.saturating_sub(item.size);
        }
    }
    items
}

fn plan_doc(ctx: &Ctx, options: &Options, items: &[Item], at: u64) -> Value {
    let entries: Vec<Value> = items
        .iter()
        .map(|i| {
            json!({
                "name": i.name,
                "id": i.id,
                "closed": i.stamp,
                "age_days": i.secs.map(|s| at.saturating_sub(s) / 86_400),
                "size": i.size,
                "kind": i.kind,
                "notes": i.notes,
                "decision": if i.delete.is_some() { "delete" } else { "keep" },
                "reason": i.delete.as_deref().or(i.keep).unwrap_or("kept"),
            })
        })
        .collect();
    let doomed: Vec<&Item> = items.iter().filter(|i| i.delete.is_some()).collect();
    let mut doc = json!({
        "trash": p2s(&dir(ctx)),
        "older_than_days": options.older_days,
        "keep_days": {"abandoned": KEEP_ABANDONED_DAYS, "landed": KEEP_LANDED_DAYS},
        "max_size": options.max_size,
        "entries": entries,
        "delete_count": doomed.len(),
        "delete_bytes": doomed.iter().map(|i| i.size).fold(0, u64::saturating_add),
    });
    doc["plan_sum"] = json!(crate::hunk_select::plan_sum_of(&doc));
    doc
}

fn describe(doc: &Value) -> String {
    let mut out = String::new();
    for e in doc["entries"].as_array().into_iter().flatten() {
        out.push_str(&format!(
            "{:<6} {}  {} bytes  {}\n",
            e["decision"].as_str().unwrap_or(""),
            e["name"].as_str().unwrap_or(""),
            e["size"],
            e["reason"].as_str().unwrap_or("")
        ));
        for note in e["notes"].as_array().into_iter().flatten() {
            out.push_str(&format!("       note: {}\n", note.as_str().unwrap_or("")));
        }
    }
    out.push_str(&format!(
        "{} of {} entries to delete ({} bytes)\n",
        doc["delete_count"],
        doc["entries"].as_array().map_or(0, Vec::len),
        doc["delete_bytes"]
    ));
    out
}

/// Remove one entry that the plan named. The path is checked again here: below the trash, no link.
fn remove(ctx: &Ctx, item: &Item) -> std::result::Result<(), String> {
    plain_dir(ctx).map_err(|e| e.message)?;
    let trash = dir(ctx).canonicalize().map_err(|e| e.to_string())?;
    let meta = item.path.symlink_metadata().map_err(|e| e.to_string())?;
    let inside = item.path.parent().and_then(|p| p.canonicalize().ok()) == Some(trash);
    let plain_name = item
        .path
        .file_name()
        .is_some_and(|n| n.to_string_lossy() == item.name && !item.name.contains(['/', '\\']));
    if !meta.is_dir() || !inside || !plain_name || item.name.starts_with('.') {
        return Err("not a folder directly below the trash".into());
    }
    let path = item
        .path
        .to_str()
        .ok_or("the path is not UTF-8")?
        .to_string();
    if matches!(item.tie, Tie::Registered) {
        git_runner::shared()
            .run(
                &ctx.main,
                Op::Worktree(WorktreeOp::RemoveWorktree { path, force: true }),
            )
            .map_err(|e| e.to_string())?;
        // git leaves nothing, but a folder that stays is removed here, in the same checked place
        if item.path.symlink_metadata().is_ok_and(|m| m.is_dir()) {
            fs::remove_dir_all(&item.path).map_err(|e| e.to_string())?;
        }
    } else {
        fs::remove_dir_all(&item.path).map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub fn purge(
    ctx: &Ctx,
    older_than: Option<&str>,
    max_size: &str,
    apply: bool,
    plan_sum: Option<&str>,
) -> Result<Report> {
    let options = Options {
        older_days: older_than
            .map(|text| {
                parse_days(text).ok_or_else(|| {
                    Refusal::usage(
                        "bad-older-than",
                        format!("--older-than {text:?} is not a number of days like 14d"),
                        "stw change purge --help",
                    )
                })
            })
            .transpose()?,
        max_size: parse_size(max_size).ok_or_else(|| {
            Refusal::usage(
                "bad-max-size",
                format!("--max-size {max_size:?} is not a size like 2GiB or 500MiB"),
                "stw change purge --help",
            )
        })?,
    };
    if apply && plan_sum.is_none() {
        return Err(Refusal::usage(
            "plan-sum-required",
            "--apply needs --plan-sum with the plan_sum of the plan",
            "stw change purge",
        ));
    }
    if let Some(sum) = plan_sum {
        if !apply {
            return Err(Refusal::usage(
                "usage",
                "--plan-sum belongs to --apply",
                "stw change purge --help",
            ));
        }
        if sum.len() != 64 || !sum.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')) {
            return Err(Refusal::usage(
                "bad-plan-sum",
                "--plan-sum must be 64 lower-case hex digits; nothing was deleted",
                "stw change purge",
            ));
        }
    }
    // plan and apply: a trash that is a link would lead the deletion out of `.worktrees/`
    plain_dir(ctx)?;
    let _repository = if apply { Some(ctx.repo_lock()?) } else { None };
    let at = now();
    let items = collect(ctx, &options, at)?;
    let doc = plan_doc(ctx, &options, &items, at);
    let mut report = Report::new(if apply { "done" } else { "planned" });
    if let Some(sum) = plan_sum {
        if doc["plan_sum"].as_str() != Some(sum) {
            return Err(Refusal::new(
                "plan-sum-mismatch",
                "the trash or the options changed since the plan; nothing was deleted",
                "stw change purge",
            ));
        }
        let mut failed = Vec::new();
        let mut gone = 0;
        for item in items.iter().filter(|i| i.delete.is_some()) {
            if crate::signals::stopped() {
                return Err(Refusal::interrupted());
            }
            match remove(ctx, item) {
                Ok(()) => gone += 1,
                Err(why) => failed.push(format!("{}: {why}", item.name)),
            }
        }
        if !failed.is_empty() {
            let mut refusal = Refusal::failed(format!(
                "deleted {gone}, failed {}: {}",
                failed.len(),
                failed.join("; ")
            ));
            refusal.writes = vec!["worktree", "file"];
            return Err(refusal);
        }
        report.writes = vec!["worktree", "file"];
        report.text = format!("deleted {gone} entries of the trash\n");
        report.field("deleted", json!(gone));
    } else {
        report.text = describe(&doc);
        if doc["delete_count"] != 0 {
            report.next(
                format!(
                    "stw change purge{} --max-size {} --apply --plan-sum {}",
                    options
                        .older_days
                        .map_or(String::new(), |d| format!(" --older-than {d}d")),
                    max_size,
                    doc["plan_sum"].as_str().unwrap_or("")
                ),
                "delete these entries",
            );
        }
    }
    for (key, value) in doc.as_object().into_iter().flatten() {
        report.field(key, value.clone());
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_round_trip() {
        let name = format!("W7RX2G077QV40-{}", stamp(1_766_137_500));
        assert_eq!(name, "W7RX2G077QV40-20251219T094500Z");
        let (cid, st, n) = parse(&name).unwrap();
        assert_eq!((cid, n), ("W7RX2G077QV40", 0));
        assert_eq!(epoch(st), Some(1_766_137_500));
        assert!(parse("W7RX2G077QV40-20251219T094500Z-2").is_some());
        assert!(parse("W7RX2G077QV40-20251219T094500Z-0").is_none());
        assert!(parse("W7RX2G077QV40-2025").is_none());
        // the name of a worktree that an older version moved here
        assert!(parse("W7RX2G077QV4-20251219T094500Z").is_some());
        assert!(parse("junk-20251219T094500Z").is_none());
    }

    #[test]
    fn purge_plan_keeps_a_live_change_omitted_from_the_listing() {
        let temp = tempfile::tempdir().unwrap();
        let repo = gix::init(temp.path()).unwrap();
        let cid = "W7RX2G077QV40";
        let reference = repo.git_dir().join(format!("{LIVE}{cid}/meta"));
        fs::create_dir_all(reference.parent().unwrap()).unwrap();
        let oid = repo.write_blob(b"fixture metadata").unwrap();
        fs::write(reference, format!("{oid}\n")).unwrap();
        let ctx = Ctx::open(temp.path()).unwrap_or_else(|e| panic!("{}", e.message));
        let at = 1_766_137_500;
        fs::create_dir_all(dir(&ctx).join(format!("{cid}-{}", stamp(at)))).unwrap();
        let options = Options {
            older_days: Some(0),
            max_size: 0,
        };

        // Model the stale snapshot as an empty listing while the direct ref stays readable.
        let items = collect_with_live(&ctx, &options, at, &BTreeSet::new());
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].keep, Some("change-open"));
        assert!(items[0].delete.is_none());
    }

    #[test]
    fn sizes_and_days() {
        assert_eq!(parse_size("2GiB"), Some(2 << 30));
        assert_eq!(parse_size("500mib"), Some(500 << 20));
        assert_eq!(parse_size("1024"), Some(1024));
        assert_eq!(parse_size("5x"), None);
        assert_eq!(parse_size("GiB"), None);
        assert_eq!(parse_days("14d"), Some(14));
        assert_eq!(parse_days("14"), None);
    }
}

/// A landing leaves the detached checkout registered at its original path.
/// Bind a plan to that path, the recorded head and the closing record.
#[derive(Clone, Debug, serde::Serialize)]
pub struct LandedFolder {
    pub id: String,
    pub path: String,
    pub head: String,
    pub record: String,
    pub bytes: u64,
    pub ignored_count: usize,
    pub ignored_paths: Vec<String>,
    pub blocker: Option<String>,
}

impl LandedFolder {
    pub fn warning(&self) -> String {
        if self.ignored_count == 0 {
            return String::new();
        }
        let paths = self
            .ignored_paths
            .iter()
            .map(|p| crate::status::escape_for_text(p))
            .collect::<Vec<_>>();
        format!("; {} ignored files including {}; purge can delete them after {} days or sooner under the size limit",
            self.ignored_count, paths.join(", "), KEEP_LANDED_DAYS)
    }
}

fn ignored(path: &Path) -> Result<(usize, Vec<String>)> {
    let names = super::close::names(path, WorktreeOp::Untracked { ignored: true })?;
    Ok((names.len(), names.iter().take(10).map(|p| p2s(p)).collect()))
}

fn inspect_landed(ctx: &Ctx, change: &super::store::Change, path: &Path) -> Result<()> {
    let place = super::close::place(ctx, change)?;
    let Some((ws, admin)) = place.here() else {
        return Err(Refusal::failed("worktree disappeared"));
    };
    if path.canonicalize()? != path || ctx.registered_admin(path).as_deref() != Some(admin) {
        return Err(Refusal::failed("worktree registration or path changed"));
    }
    if !change.closed
        || change.status() != "landed"
        || ws != path
        || change.moved_outside()
        || ctx.head_of(admin)?.0 != Some(change.head)
    {
        return Err(Refusal::failed("change or worktree head moved"));
    }
    Ok(())
}

fn check_landed(ctx: &Ctx, change: &super::store::Change) -> Result<()> {
    let place = super::close::place(ctx, change)?;
    super::close::preflight(ctx, change, &place, false, true)?;
    Ok(())
}

pub(crate) fn landed_folders(root: &Path) -> Vec<LandedFolder> {
    let Ok(ctx) = Ctx::open_for_status(root) else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    for cid in ctx.ids(super::store::CLOSED).unwrap_or_default() {
        let path = ctx.worktrees().join(&cid);
        if !id::is_canonical(&cid) || !path.symlink_metadata().is_ok_and(|m| m.is_dir()) {
            continue;
        }
        let Ok(change) = ctx.load_for_status(&cid) else {
            continue;
        };
        if !change.closed
            || change.status() != "landed"
            || ctx.worktree_of(&change).as_ref() != Some(&path)
        {
            continue;
        }
        let mut ignored_count = 0;
        let mut ignored_paths = Vec::new();
        let blocker = inspect_landed(&ctx, &change, &path)
            .and_then(|_| {
                (ignored_count, ignored_paths) = ignored(&path)?;
                check_landed(&ctx, &change)
            })
            .err()
            .map(|e| format!("{}: {}", e.code, e.message));
        rows.push(LandedFolder {
            id: cid,
            path: p2s(&path),
            head: change.head.to_string(),
            record: change.meta_oid.map(|id| id.to_string()).unwrap_or_default(),
            bytes: size_of(&path, 0).0,
            ignored_count,
            ignored_paths,
            blocker,
        });
    }
    rows
}

/// Re-read under the same locks as reopen. The closing already stored the
/// recovery refs. Reopen finds the newest trash entry for a closing in place.
pub(crate) fn move_landed(
    root: &Path,
    folder: &LandedFolder,
) -> std::result::Result<PathBuf, String> {
    let run = || -> Result<PathBuf> {
        let ctx = Ctx::open(root)?;
        let _lock = ctx.lock(&folder.id)?;
        let _repository = ctx.repo_lock()?;
        let change = ctx.load(&folder.id)?;
        let path = ctx.worktrees().join(&folder.id);
        if p2s(&path) != folder.path
            || change.head.to_string() != folder.head
            || change.meta_oid.map(|id| id.to_string()).as_deref() != Some(folder.record.as_str())
        {
            return Err(Refusal::failed("change moved since the plan"));
        }
        inspect_landed(&ctx, &change, &path)?;
        check_landed(&ctx, &change)?;
        if ignored(&path)? != (folder.ignored_count, folder.ignored_paths.clone()) {
            return Err(Refusal::failed("ignored files changed since the plan"));
        }
        let target = fresh_path(&ctx, &folder.id)?;
        fs::create_dir_all(dir(&ctx))?;
        if let Err(why) = relocate(&ctx, &path, &target) {
            // A failed Git command can already have moved the checkout.
            if !path.exists() && target.exists() && relocate(&ctx, &target, &path).is_err() {
                return Err(Refusal::failed(format!(
                    "{why}; run git worktree repair in {}",
                    target.display()
                )));
            }
            return Err(Refusal::failed(why));
        }
        Ok(target)
    };
    run().map_err(|e| format!("{}: {}", e.code, e.message))
}
