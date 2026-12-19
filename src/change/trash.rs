//! The trash of closed change worktrees. Closing moves the whole worktree, ignored files included, to
//! `<repo>/.worktrees/.trash/<ID>-<UTC date>` with `git worktree move`, so the git registration follows it;
//! `reopen` moves it back.
use std::fs;
use std::path::{Path, PathBuf};

use super::store::{now, Ctx};
use super::{id, Refusal, Result};
use crate::git_runner::{self, Op, WorktreeOp};

pub const DIR: &str = ".trash";
const STAMP: usize = 16;

pub fn dir(ctx: &Ctx) -> PathBuf {
    ctx.worktrees().join(DIR)
}

/// `20261219T101500Z`: the UTC date of a closing, sortable as text.
pub fn stamp(secs: u64) -> String {
    crate::lint_pr_cmd::rfc3339_utc(secs as i64).replace(['-', ':'], "")
}

/// A folder of the trash that nobody else uses. A second closing in the same second gets `-1`, `-2`, ...
pub fn fresh_path(ctx: &Ctx, cid: &str) -> Result<PathBuf> {
    let trash = dir(ctx);
    if trash.symlink_metadata().is_ok_and(|m| !m.is_dir()) {
        return Err(Refusal::new(
            "unsafe-path",
            format!("{} is not a plain folder", trash.display()),
            "stw change",
        ));
    }
    fs::create_dir_all(&trash)?;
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

/// The newest folder of the trash that holds the worktree of `cid`.
pub fn newest(ctx: &Ctx, cid: &str) -> Option<PathBuf> {
    fs::read_dir(dir(ctx))
        .ok()?
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let (id, stamp, n) = parse(&name)?;
            (id == cid).then(|| ((stamp.to_string(), n), e.path()))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_round_trip() {
        let name = format!("W7RX2G077QV4-{}", stamp(1_766_137_500));
        assert_eq!(name, "W7RX2G077QV4-20251219T094500Z");
        let (cid, _, n) = parse(&name).unwrap();
        assert_eq!((cid, n), ("W7RX2G077QV4", 0));
        assert!(parse("W7RX2G077QV4-20251219T094500Z-2").is_some());
        assert!(parse("W7RX2G077QV4-20251219T094500Z-0").is_none());
        assert!(parse("W7RX2G077QV4-2025").is_none());
        assert!(parse("junk-20251219T094500Z").is_none());
    }
}
