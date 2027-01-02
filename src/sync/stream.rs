//! Pull only the Stream checked out here. Each checked-out gitlink is independent.
use super::{fast_forward, submodules};
use crate::error::{Error, Result};
use crate::git_runner::{self, BranchRef, Hex40, Op, RemoteName};
use crate::github::reads::escape_untrusted;
use crate::{repo, status};
use gix::ObjectId;
use std::path::Path;

fn blocked(e: impl std::fmt::Display) -> Error {
    Error::preflight(e.to_string())
}

fn active(r: &gix::Repository) -> Result<bool> {
    Ok(r.git_dir().join("stw-task-binding").try_exists()?)
}

/// A direct invocation inside a submodule reads exactly one pin. Also protect a
/// nested repository when the enclosing checkout is an active Task.
fn context(root: &Path) -> Result<Option<ObjectId>> {
    let mut current = root.to_owned();
    let mut pin = None;
    for _ in 0..repo::SUPERPROJECT_LEVELS {
        let Some(parent) = repo::superproject_of(&current) else {
            return Ok(pin);
        };
        let top = parent.canonicalize()?;
        let holder = repo::open(&top)?;
        if active(&holder)? {
            return Err(blocked("active Task in the enclosing checkout"));
        }
        if pin.is_none() {
            let rel = current
                .strip_prefix(&top)
                .map_err(blocked)?
                .to_str()
                .ok_or_else(|| blocked("invalid submodule path"))?;
            pin = Some(
                submodules::recorded_commit(&holder, rel)
                    .ok_or_else(|| blocked("the superproject index has no unconflicted entry for this submodule; inspect its staged changes"))?,
            );
        }
        current = top;
    }
    Err(blocked("superproject depth limit reached"))
}

/// A named upstream may use a different local name. Ask the configured remote for the
/// exact source, never fall back to a possibly stale tracking ref when it disappeared.
fn upstream(r: &gix::Repository, root: &Path, name: &str) -> Result<(RemoteName, ObjectId)> {
    crate::task_storage::store::require_stream(r, &format!("refs/heads/{name}"))?;
    let cfg = r.config_snapshot();
    let setting = |key: &str| {
        cfg.string(format!("branch.{name}.{key}").as_str())
            .map(|x| x.to_string())
    };
    let remote = setting("remote")
        .and_then(|v| RemoteName::parse(&v))
        .ok_or_else(|| {
            blocked(
                "no configured upstream remote; set the upstream of this Git branch before pulling",
            )
        })?;
    if remote.as_str() == "."
        || !r
            .remote_names()
            .iter()
            .any(|n| n.as_slice() == remote.as_str().as_bytes())
    {
        return Err(blocked("expected a registered remote"));
    }
    let branch = setting("merge")
        .and_then(|v| BranchRef::parse(&v))
        .ok_or_else(|| {
            blocked("no upstream Stream; configure one for this Git branch before pulling")
        })?;
    let out = git_runner::shared()
        .run(
            root,
            Op::StreamTip {
                remote: remote.clone(),
                branch: branch.clone(),
            },
        )
        .map_err(blocked)?;
    let listing = std::str::from_utf8(&out.stdout).map_err(blocked)?;
    let tip = listing
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .find(|(_, reference)| *reference == branch.as_str())
        .ok_or_else(|| blocked("upstream Stream is missing"))?;
    Ok((
        remote,
        ObjectId::from_hex(tip.0.as_bytes()).map_err(blocked)?,
    ))
}

/// Keep the checked-out Stream's normal tracking ref current. Never honor a fetch
/// destination in the local Stream or Task namespace, or follow a symbolic alias.
pub(crate) fn track(
    r: &gix::Repository,
    name: &str,
    remote: &RemoteName,
    tip: ObjectId,
) -> Result<()> {
    use gix::refs::transaction::PreviousValue;
    let tracking = repo::upstream_of(r, name);
    let Some(full) = tracking.full else {
        return Ok(());
    };
    if !full.starts_with(&format!("refs/remotes/{}/", remote.as_str())) || tracking.tip == Some(tip)
    {
        return Ok(());
    }
    let previous = tracking.tip.map_or(PreviousValue::MustNotExist, |old| {
        PreviousValue::MustExistAndMatch(old.into())
    });
    r.reference(full.as_str(), tip, previous, "pull: upstream Stream")
        .map_err(blocked)?;
    Ok(())
}

fn update(root: &Path, pin: Option<ObjectId>, preview: bool) -> Result<String> {
    let r = repo::open(root)?;
    if let Some(operation) = status::operation(&r) {
        return Err(blocked(format!("{operation} in progress")));
    }
    super::recovery::guard(&r, !preview).map_err(blocked)?;
    let before = r.head_id()?.detach();
    let branch = r.head_name()?.and_then(|n| repo::branch_short(n.as_ref()));
    let (source, tip) = match branch.as_deref() {
        Some(name) => {
            let (remote, tip) = upstream(&r, root, name)?;
            (Some(remote), tip)
        }
        None => (
            None,
            pin.ok_or_else(|| {
                blocked(
                    "detached HEAD outside a submodule; run stw pull in the checkout of a Stream",
                )
            })?,
        ),
    };
    if !r.has_object(tip) {
        if preview {
            return Ok(format!("would fetch {tip}; local edits and divergence are checked only after fetching the objects"));
        }
        let remote = source
            .clone()
            .unwrap_or_else(|| RemoteName::parse("origin").unwrap());
        if !r
            .remote_names()
            .iter()
            .any(|n| n.as_slice() == remote.as_str().as_bytes())
        {
            return Err(blocked("missing origin for the Record named by the superproject; check the submodule remote"));
        }
        let hash =
            Hex40::parse(&tip.to_string()).ok_or_else(|| blocked("unsupported Record ID"))?;
        git_runner::shared()
            .run(root, Op::StreamObject { remote, tip: hash })
            .map_err(blocked)?;
    }
    if !preview {
        if let (Some(name), Some(remote)) = (branch.as_deref(), source.as_ref()) {
            track(&r, name, remote, tip)?;
        }
    }
    if tip == before {
        return Ok(format!("up to date at {tip}"));
    }
    if !repo::is_ancestor(&r, before, tip)? {
        if repo::is_ancestor(&r, tip, before)? {
            if branch.is_none() {
                return Ok(format!(
                    "ahead of the recorded position {tip}; checkout unchanged"
                ));
            }
            return Ok(format!("local Stream ahead of {tip}"));
        }
        return Err(blocked(format!(
            "diverged: {before} cannot fast-forward to {tip}"
        )));
    }
    if preview {
        fast_forward::check(&r, tip).map_err(blocked)?;
        return Ok(format!("would fast-forward {before} to {tip}"));
    }
    let mut pending = None;
    let update = fast_forward::fast_forward_with(&r, tip, "stw pull", &mut |old, _| {
        let current = r
            .head_name()
            .map_err(|e| e.to_string())?
            .and_then(|n| repo::branch_short(n.as_ref()));
        if old != before || current != branch || active(&r).map_err(|e| e.to_string())? {
            return Err("checkout changed during pull; retry".into());
        }
        pending = Some(super::recovery::prepare(
            &r,
            branch.as_deref(),
            before,
            tip,
        )?);
        Ok(())
    });
    if let Err(failure) = update {
        if let Some(mut log) = pending {
            // A failed checkout may have rolled the ref back. Only claim that the
            // operation failed when the previous ref value can still be proved.
            if r.head_id().is_ok_and(|head| head.detach() == before) {
                log.fail().map_err(blocked)?;
            }
        }
        return Err(blocked(failure));
    }
    let mut log = pending.ok_or_else(|| blocked("missing pull journal"))?;
    crate::journal::kill_point("ff-before-complete");
    log.complete(&r).map_err(blocked)?;
    crate::journal::kill_point("ff-complete");
    let directory = if pin.is_some() {
        format!(" -C {:?}", root.to_string_lossy())
    } else {
        String::new()
    };
    Ok(format!(
        "fast-forwarded {before} to {tip}; stw undo{directory} {}",
        log.id()
    ))
}

#[derive(Default)]
struct Report {
    seen: usize,
    failures: usize,
}

impl Report {
    fn line(&mut self, label: &str, result: Result<String>) {
        let text = match result {
            Ok(note) => note,
            Err(error) => {
                self.failures += 1;
                format!("failed: {error}")
            }
        };
        println!(
            "{}  {}",
            escape_untrusted(label, 256).0,
            escape_untrusted(&text, 1024).0
        );
    }

    fn visit(
        &mut self,
        root: &Path,
        label: &str,
        pin: Option<ObjectId>,
        recursive: bool,
        preview: bool,
    ) {
        if self.seen >= repo::REPO_LIMIT {
            return;
        }
        self.seen += 1;
        let r = match repo::open(root) {
            Ok(r) => r,
            Err(e) => return self.line(label, Err(e)),
        };
        let active = active(&r);
        let can_descend = matches!(&active, Ok(false));
        let result = match active {
            Ok(true) => Err(blocked("active Task checkout is protected")),
            Err(error) => Err(error),
            Ok(false) => update(root, pin, preview),
        };
        self.line(label, result);
        match crate::change::edits::sync_pin_advice(root, "") {
            Ok(advice) => {
                for line in advice {
                    println!("  {}", escape_untrusted(&line, usize::MAX).0);
                }
            }
            Err(_) => println!("  could not inspect Preserved Edits; run stw edits list"),
        }
        if !recursive || !can_descend {
            return;
        }
        // Read after the parent step: a fast-forward can change the recorded commits.
        for rel in repo::submodule_paths(root) {
            let name = if label == "." {
                rel.clone()
            } else {
                format!("{label}/{rel}")
            };
            if self.seen >= repo::REPO_LIMIT {
                self.line(&name, Err(blocked("repository limit reached")));
                return;
            }
            if let Some(reason) = repo::path_rejection(root, &rel) {
                self.line(&name, Err(blocked(reason)));
                continue;
            }
            let child = root.join(&rel);
            if !child.join(".git").exists() {
                self.line(&name, Ok("not checked out; skipped".into()));
                continue;
            }
            let Some(target) = submodules::recorded_commit(&r, &rel) else {
                self.line(&name, Err(blocked("the superproject index has no unconflicted entry for this submodule; inspect its staged changes")));
                continue;
            };
            self.visit(&child, &name, Some(target), true, preview);
        }
    }
}

pub(crate) fn run(recursive: bool, preview: bool) -> Result<u8> {
    let root = repo::top_level(&std::env::current_dir()?)
        .ok_or_else(|| blocked("pull needs a Git checkout"))?
        .canonicalize()?;
    let mut report = Report::default();
    match context(&root) {
        Ok(pin) => report.visit(&root, ".", pin, recursive, preview),
        Err(error) => report.line(".", Err(error)),
    }
    let title = if preview { "pull --dry-run" } else { "pull" };
    println!(
        "{title}: {} repositories, {} failed",
        report.seen, report.failures
    );
    Ok(u8::from(report.failures > 0))
}
