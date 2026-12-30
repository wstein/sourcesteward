//! Which branches are default branches and where Changes have landed: one answer for every command that must leave
//! them alone.
use super::Change;
use std::collections::BTreeSet;

use gix::ObjectId;

use super::store::{CLOSED, LIVE};
use super::{publish, Ctx, Refusal, Result};

/// The names of the default branches as far as they are known here: `main`, `master`, `init.defaultBranch` and the
/// branch that the HEAD of a remote names. A remote without HEAD adds none: its default is not guessed.
pub(super) fn default_names(ctx: &Ctx) -> Result<Vec<String>> {
    let mut out = vec!["main".to_string(), "master".to_string()];
    let configured = ctx.repo.config_snapshot().string("init.defaultBranch");
    out.extend(configured.map(|name| name.to_string()));
    for remote in ctx.repo.remote_names() {
        out.extend(publish::head_branch(ctx, &remote.to_string()));
    }
    Ok(out)
}

/// Case is ignored, as a remote or a file system may ignore it.
pub(super) fn named(names: &[String], branch: &str) -> bool {
    names.iter().any(|name| name.eq_ignore_ascii_case(branch))
}

/// The tips of the local default branches.
pub(super) fn default_tips(ctx: &Ctx, names: &[String]) -> Result<Vec<ObjectId>> {
    let mut out = Vec::new();
    for found in ctx.repo.references()?.prefixed("refs/heads/")? {
        let mut found = found.map_err(|e| Refusal::failed(e.to_string()))?;
        let name = found.name().as_bstr().to_string();
        let short = name.strip_prefix("refs/heads/").unwrap_or_default();
        if named(names, short) {
            if let Ok(id) = found.peel_to_id() {
                out.push(id.detach());
            }
        }
    }
    Ok(out)
}

/// The tips of the remote-tracking default branches.
pub(super) fn remote_default_tips(ctx: &Ctx, names: &[String]) -> Result<Vec<ObjectId>> {
    let mut out = Vec::new();
    for found in ctx.repo.references()?.prefixed("refs/remotes/")? {
        let mut found = found.map_err(|e| Refusal::failed(e.to_string()))?;
        let name = found.name().as_bstr().to_string();
        let short = name
            .strip_prefix("refs/remotes/")
            .and_then(|rest| rest.split_once('/'));
        if short.is_some_and(|(_, branch)| named(names, branch)) {
            if let Ok(id) = found.peel_to_id() {
                out.push(id.detach());
            }
        }
    }
    Ok(out)
}

/// What the records of the Changes say has landed.
#[derive(Default)]
pub(super) struct Landed {
    /// Landed heads, and the target commits that the landing proofs name. Nothing they reach is rewritten.
    pub(super) tips: Vec<ObjectId>,
    /// The full names of the branches that a Change was landed into.
    pub(super) targets: BTreeSet<String>,
}

impl Landed {
    /// From every record, open ones too: a reopened Change stays in its target. A record that cannot be read is an
    /// error, as it may name landed commits.
    pub(super) fn read(ctx: &Ctx) -> Result<Landed> {
        Self::read_for_stack(ctx, None, &mut Vec::new())
    }

    pub(super) fn read_for_stack(
        ctx: &Ctx,
        stack: Option<(&str, ObjectId, ObjectId)>,
        warnings: &mut Vec<String>,
    ) -> Result<Landed> {
        let mut out = Landed::default();
        let mut ids = ctx.ids(LIVE)?;
        ids.extend(ctx.ids(CLOSED)?);
        for cid in ids {
            let change = match ctx.load(&cid) {
                Ok(change) => change,
                Err(error) => {
                    let Some((own, base, tip)) = stack else {
                        return Err(error);
                    };
                    if cid == own || !outside_stack(ctx, &cid, base, tip)? {
                        return Err(error);
                    }
                    warnings.push(format!("unreadable Change {cid} outside the stack"));
                    continue;
                }
            };
            if change.status() == "landed" {
                out.tips.push(change.head);
            }
            for fact in change.facts("closed").filter(|f| f["status"] == "landed") {
                let proof = &fact["proof"];
                let each = proof["proofs"].as_array().into_iter().flatten();
                for part in std::iter::once(proof).chain(each) {
                    for key in ["against", "target_tip"] {
                        let id = part[key].as_str();
                        out.tips
                            .extend(id.and_then(|id| ObjectId::from_hex(id.as_bytes()).ok()));
                    }
                }
                if let Some(target) = proof["target_ref"].as_str() {
                    out.targets.insert(target.to_string());
                }
            }
        }
        // what a later run has collected cannot be rewritten either
        out.tips.retain(|id| ctx.repo.find_commit(*id).is_ok());
        for target in &out.targets {
            if let Some(tip) = ctx.reference(target)? {
                out.tips.push(tip);
            }
        }
        Ok(out)
    }
}

/// A damaged record can still protect work through its head or a predecessor.
/// A sibling branch is disjoint only if it holds no commit above the stack base.
fn outside_stack(ctx: &Ctx, cid: &str, base: ObjectId, tip: ObjectId) -> Result<bool> {
    let mut held = BTreeSet::new();
    for namespace in [LIVE, CLOSED] {
        let prefix = format!("{namespace}{cid}/");
        if ctx.reference(&format!("{prefix}meta"))?.is_none() {
            continue;
        }
        let Some(head) = ctx.reference(&format!("{prefix}head"))? else {
            return Ok(false);
        };
        held.insert(head);
        for (_, pred) in ctx.refs_below(&format!("{prefix}pred/"))? {
            held.insert(pred);
        }
    }
    if held.is_empty() || ctx.repo.shallow_commits()?.is_some() {
        return Ok(false);
    }
    // Excluding the record's refs must leave the entire stack intact, even
    // if one of the held tips has moved beyond the worktree HEAD.
    let mut hidden = vec![base];
    hidden.extend(held);
    let commits = crate::repo::range_commits(&ctx.repo, tip, base)?;
    let free = crate::repo::range_commits_excluding(&ctx.repo, tip, &hidden)?;
    Ok(commits.len() == free.len())
}

/// Only local branches can receive a landing. A configured list replaces the
/// release wildcard, but cannot remove the default branch.
pub(super) fn durable(ctx: &Ctx, name: &str) -> Result<bool> {
    use gix::bstr::ByteSlice;
    let Some(short) = name.strip_prefix("refs/heads/") else {
        return Ok(false);
    };
    if default_names(ctx)?.iter().any(|branch| branch == short) {
        return Ok(true);
    }
    let config = ctx.repo.config_snapshot();
    let Some(patterns) = config.plumbing().strings("stw.durableBranches") else {
        return Ok(short.starts_with("release/"));
    };
    Ok(patterns.iter().any(|pattern| {
        gix::glob::wildmatch(
            pattern.as_bstr(),
            short.as_bytes().as_bstr(),
            gix::glob::wildmatch::Mode::empty(),
        )
    }))
}

pub(super) fn fallback(ctx: &Ctx) -> Result<String> {
    for name in default_names(ctx)? {
        let branch = format!("refs/heads/{name}");
        if ctx.reference(&branch)?.is_some() {
            return Ok(branch);
        }
    }
    Err(Refusal::new(
        "target-missing",
        "no local default branch",
        "git config --add stw.durableBranches BRANCH",
    ))
}

pub(super) fn branch(ctx: &Ctx, typed: &str) -> Result<String> {
    let full = if typed.starts_with("refs/") {
        typed.to_owned()
    } else {
        format!("refs/heads/{typed}")
    };
    if !durable(ctx, &full)? {
        return Err(Refusal::new(
            "target-not-durable",
            format!("{full} is not a durable local branch"),
            "stw change rebase ID --onto BRANCH",
        ));
    }
    if ctx.reference(&full)?.is_none() {
        return Err(Refusal::new(
            "target-missing",
            format!("target {full} is missing"),
            "stw change rebase ID --onto BRANCH",
        ));
    }
    Ok(full)
}

/// The target of a Change; `None` for a record of an earlier version in a repository that shows none.
pub(super) fn recorded(ctx: &Ctx, change: &Change) -> Result<Option<String>> {
    if let Some(name) = change.value("target") {
        return Ok(Some(name.to_owned()));
    }
    assumed(ctx, &change.meta)
}

/// What a record without a target is taken to mean: the durable branch it was started on, else the default branch.
pub(super) fn assumed(ctx: &Ctx, meta: &serde_json::Value) -> Result<Option<String>> {
    let rev = meta["facts"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|f| f["k"] == "base")
        .and_then(|fact| fact["rev"].as_str());
    if let Some(rev) = rev {
        let full = local_name(rev);
        if durable(ctx, &full)? {
            return Ok(Some(full));
        }
    }
    match fallback(ctx) {
        Ok(name) => Ok(Some(name)),
        Err(refusal) if refusal.code == "target-missing" => Ok(None),
        Err(refusal) => Err(refusal),
    }
}

fn local_name(typed: &str) -> String {
    if typed.starts_with("refs/") {
        typed.to_owned()
    } else {
        format!("refs/heads/{typed}")
    }
}

/// The durable local branch that `typed` is a remote-tracking copy of, if it is one.
pub(super) fn copied(ctx: &Ctx, typed: &str) -> Result<Option<String>> {
    let full = if typed.starts_with("refs/") {
        typed.to_owned()
    } else {
        format!("refs/remotes/{typed}")
    };
    let Some((_, branch)) = full
        .strip_prefix("refs/remotes/")
        .and_then(|rest| rest.split_once('/'))
    else {
        return Ok(None);
    };
    let local = format!("refs/heads/{branch}");
    let known = ctx.reference(&full)?.is_some() && ctx.reference(&local)?.is_some();
    Ok((known && durable(ctx, &local)?).then_some(local))
}

/// The branch that `change` lies on: what it follows, unless that is another durable branch than its target.
/// Then the target counts: it is never replaced by the default branch.
pub(super) fn below(ctx: &Ctx, change: &Change, followed: Option<&str>) -> Result<Option<String>> {
    let target = recorded(ctx, change)?;
    let Some(followed) = followed else {
        return Ok(target);
    };
    let other = target
        .as_deref()
        .is_some_and(|name| name != followed && !tracks(followed, name))
        && (durable(ctx, followed)? || copied(ctx, followed)?.is_some());
    Ok(if other {
        target
    } else {
        Some(followed.to_owned())
    })
}

/// Is `refname` a remote-tracking copy of the local branch `target`?
fn tracks(refname: &str, target: &str) -> bool {
    let short = target.strip_prefix("refs/heads/");
    let copy = refname
        .strip_prefix("refs/remotes/")
        .and_then(|rest| rest.split_once('/'));
    copy.is_some_and(|(_, branch)| Some(branch) == short)
}

/// The branch that `rebase --onto TYPED` makes the target; `None` for a remote-tracking copy of the own target.
pub(super) fn chosen(ctx: &Ctx, change: &Change, typed: &str) -> Result<Option<String>> {
    if let Ok(found) = super::land::target(ctx, Some(typed)) {
        if !found.local && recorded(ctx, change)?.is_some_and(|name| tracks(&found.refname, &name))
        {
            return Ok(None);
        }
    }
    branch(ctx, typed).map(Some)
}

/// Where `land` and `reconcile` look: the own target, or with `into` a remote-tracking copy of it, which proves
/// and never moves. Another branch is refused.
pub(super) fn landing(
    ctx: &Ctx,
    change: &Change,
    into: Option<&str>,
) -> Result<super::land::Target> {
    let Some(name) = recorded(ctx, change)? else {
        return Err(Refusal::new(
            "target-missing",
            format!("{} records no target and no default branch is known; name a durable one in stw.durableBranches and choose it", change.id),
            format!("stw change rebase {} --onto BRANCH", change.id),
        ));
    };
    if let Some(typed) = into {
        let given = super::land::target(ctx, Some(typed))?;
        if tracks(&given.refname, &name) {
            return Ok(given);
        }
        if given.refname != name {
            return Err(Refusal::new(
                "target-differs",
                format!("{} targets {name}, not {}", change.id, given.refname),
                format!(
                    "stw change rebase {} --onto {}",
                    change.id,
                    crate::oplog::undo_plan::shell_word(&given.name)
                ),
            ));
        }
    }
    let full = branch(ctx, &name)?;
    super::land::target(ctx, Some(&full))
}

/// The remote-tracking copy of the own target at `origin`, if there is one.
pub(super) fn published_target(
    ctx: &Ctx,
    target: &super::land::Target,
) -> Option<super::land::Target> {
    let short = target.refname.strip_prefix("refs/heads/")?;
    super::land::target(ctx, Some(&format!("refs/remotes/origin/{short}"))).ok()
}

/// Only an explicit local branch name disambiguates branches at the same commit.
pub(super) fn starting(ctx: &Ctx, rev: Option<&str>) -> Result<(String, Option<String>)> {
    if let Some(rev) = rev.filter(|rev| *rev != "HEAD") {
        let full = if rev.starts_with("refs/") {
            rev.to_owned()
        } else {
            format!("refs/heads/{rev}")
        };
        if durable(ctx, &full)? {
            return Ok((branch(ctx, &full)?, None));
        }
        if let Some(local) = copied(ctx, rev)? {
            return Ok((local, None));
        }
        let link = ctx.repo.rev_parse_single(rev).ok().map(|id| id.detach());
        if let Some(head) = link {
            if let Some(super::follows::Target::Change(id)) =
                super::follows::at_start(ctx, "", head)
            {
                if let Some(name) = recorded(ctx, &ctx.load(&id)?)? {
                    return Ok((name, None));
                }
            }
        }
        return Ok((fallback(ctx)?, None));
    }
    if let Ok(cid) = super::save::current_id(ctx) {
        let parent = ctx.load(&cid)?;
        if let Some(name) = recorded(ctx, &parent)?.filter(|_| !parent.closed) {
            return Ok((name, None));
        }
    }
    if let Some(name) = ctx.repo.head_name()? {
        let full = name.as_bstr().to_string();
        if durable(ctx, &full)? {
            return Ok((full, None));
        }
    }
    let default = fallback(ctx)?;
    Ok((default.clone(), Some(default)))
}
