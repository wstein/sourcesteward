//! Which branches are default branches and where Changes have landed: one answer for every command that must leave
//! them alone.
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
