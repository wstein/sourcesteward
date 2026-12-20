//! `stw change publish`: push the saved work head to a branch of a remote with a lease, without creating
//! a local branch, once the head has an independent CLEAR (the check of `stw review check`). It then records
//! the fact `published` (remote, branch, head, time); the status of the change stays as it is. It is the only
//! command of `stw change` that reaches a remote. Opening the pull request is left to the user.
use std::fmt::Write as _;

use gix::ObjectId;
use serde_json::json;

use super::close::{self, OPERATION_MARKERS};
use super::edges;
use super::proof::work_heads;
use super::store::{Ctx, CLOSED, LIVE};
use super::{printable, write_update, Change, Refusal, Report, Result};
use crate::git_runner::{self, BranchRef, GitError, Hex40, Op, RemoteName};
use crate::output::short;

pub struct Options {
    pub branch: Option<String>,
    pub remote: Option<String>,
    /// The commit the remote branch must be at: sets the lease explicitly (`--expect`).
    pub expect: Option<String>,
    pub dry_run: bool,
}

/// `--expect`: a full SHA-1 in lower-case hex.
fn checked_expect(cid: &str, expect: Option<&str>) -> Result<Option<Hex40>> {
    expect
        .map(|text| {
            Hex40::parse(text).ok_or_else(|| {
                Refusal::usage(
                    "bad-expect",
                    format!(
                        "--expect needs a full 40-digit lower-case hex commit id, not {}",
                        printable(text)
                    ),
                    format!("stw change publish {cid} --branch NAME --expect SHA"),
                )
            })
        })
        .transpose()
}

fn reserved_branch(branch: &str) -> bool {
    let lower = branch.to_ascii_lowercase();
    lower.starts_with("refs/") || lower == "stw" || lower.starts_with("stw/")
}

fn branch_ref(branch: &str) -> Option<BranchRef> {
    let reserved = reserved_branch(branch)
        || branch.starts_with(['-', '+'])
        || branch.ends_with('/')
        || branch == "HEAD";
    BranchRef::parse(&format!("refs/heads/{branch}")).filter(|_| !reserved)
}

fn checked_branch(cid: &str, branch: &str) -> Result<BranchRef> {
    branch_ref(branch).ok_or_else(|| {
        let reason = if reserved_branch(branch) {
            ": refs/stw/ is local state and never pushed"
        } else {
            ""
        };
        Refusal::usage(
            "bad-branch",
            format!("branch name {} is not allowed{reason}", printable(branch)),
            format!("stw change publish {cid} --branch NAME"),
        )
    })
}

fn select_branch(change: &super::Change, branch: Option<&str>) -> Result<BranchRef> {
    let cid = &change.id;
    let branch = branch.ok_or_else(|| {
        Refusal::usage(
            "bad-branch",
            "name the branch with --branch",
            format!("stw change publish {cid} --branch NAME"),
        )
    })?;
    let reference = checked_branch(cid, branch)?;
    if let Some(recorded) = change
        .published()
        .as_ref()
        .and_then(|p| p["branch"].as_str())
    {
        checked_branch(cid, recorded)?;
    }
    Ok(reference)
}

fn check_config(ctx: &Ctx, cid: &str) -> Result<()> {
    git_runner::check_config_for_publish(&ctx.main).map_err(|e| {
        Refusal::new(
            "push-failed",
            format!("git push: {e}"),
            format!("stw change show {cid}"),
        )
    })
}

/// An open change, or a landed one (its record is in the closed namespace). An abandoned change is
/// dropped work: it is brought back with `reopen` first.
fn require_publishable(change: &Change) -> Result<()> {
    if change.closed && change.status() == "abandoned" {
        return Err(Refusal::new(
            "change-abandoned",
            format!("change {} is abandoned; its work was dropped", change.id),
            format!("stw change reopen {}", change.id),
        ));
    }
    if change.closed && change.status() != "landed" {
        return super::require_open(change);
    }
    Ok(())
}

/// Check pure input and local configuration before taking the Change lock.
pub(super) fn preflight(ctx: &Ctx, cid: &str, options: &Options) -> Result<()> {
    let change = ctx.load(cid)?;
    require_publishable(&change)?;
    select_branch(&change, options.branch.as_deref())?;
    checked_expect(cid, options.expect.as_deref())?;
    check_config(ctx, cid)
}

/// A word for a shell, in single quotes: nothing in it is expanded.
fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

fn hex(id: ObjectId) -> Result<Hex40> {
    Hex40::parse(&id.to_string())
        .ok_or_else(|| Refusal::failed("only SHA-1 repositories are supported"))
}

pub fn publish(ctx: &Ctx, cid: &str, options: Options) -> Result<Report> {
    let change = ctx.load(cid)?;
    require_publishable(&change)?;
    let look = format!("stw change show {cid}");
    let reference = select_branch(&change, options.branch.as_deref())?;
    let explicit = checked_expect(cid, options.expect.as_deref())?;
    check_config(ctx, cid)?;
    // a landed change has no worktree: its stored head is the head to publish
    let (update, tip) = if change.closed {
        (edges::Update::none(&change), change.head)
    } else {
        let place = close::place(ctx, &change)?;
        if let Some((ws, admin)) = place.here() {
            if let Some(marker) = OPERATION_MARKERS.iter().find(|m| admin.join(m).exists()) {
                return Err(Refusal::new(
                    "operation-in-progress",
                    format!(
                        "{marker} is present in {}; finish or abort it",
                        ws.display()
                    ),
                    look,
                ));
            }
            if let (_, Some(branch)) = ctx.head_of(admin)? {
                return Err(Refusal::new(
                    "worktree-on-branch",
                    format!("{} is on {branch}; worktrees stay detached", ws.display()),
                    look,
                ));
            }
        }
        let update = close::unsaved(ctx, &change, &place)?;
        let tips = work_heads(ctx, &update.change)?;
        let tip = match tips.as_slice() {
            [tip] => *tip,
            [] => {
                return Err(Refusal::new(
                    "no-commits",
                    format!("change {cid} has no commits of its own"),
                    look,
                ));
            }
            many => {
                return Err(Refusal::new(
                    "several-work-heads",
                    format!("change {cid} has {} unrelated work heads", many.len()),
                    look,
                ));
            }
        };
        (update, tip)
    };
    let last = change.published();
    let last_of = |key: &str| {
        last.as_ref()
            .and_then(|p| p[key].as_str())
            .map(str::to_string)
    };
    let remote = options
        .remote
        .or_else(|| last_of("remote"))
        .unwrap_or_else(|| "origin".to_string());
    let name = RemoteName::parse(&remote)
        .filter(|_| {
            ctx.repo
                .remote_names()
                .iter()
                .any(|n| n.as_slice() == remote.as_bytes())
        })
        .ok_or_else(|| {
            Refusal::new(
                "unknown-remote",
                format!("no remote named {}", printable(&remote)),
                format!("stw change publish {cid} --remote NAME"),
            )
        })?;
    let branch = options.branch.expect("validated explicit branch");
    // the lease: `--expect`, else what this change pushed there last, else the branch must not exist
    let recorded = last_of("sha")
        .filter(|_| {
            last_of("remote").as_deref() == Some(remote.as_str())
                && last_of("branch").as_deref() == Some(branch.as_str())
        })
        .and_then(|s| ObjectId::from_hex(s.as_bytes()).ok())
        .map(hex)
        .transpose()?;
    let expected = explicit.or(recorded);
    let kind = if expected.is_some() {
        "update"
    } else {
        "create"
    };
    if change.head != tip {
        return Err(Refusal::new(
            "unsaved-commits",
            format!("{cid} has commits that are not saved; the review covers the saved head"),
            format!("stw change save {cid}"),
        ));
    }
    super::local_review::published_gate(ctx, cid, tip)?;
    let base = ["main", "master"]
        .into_iter()
        .find(|b| {
            ctx.reference(&format!("refs/heads/{b}"))
                .is_ok_and(|r| r.is_some())
        })
        .unwrap_or("TARGET");
    let title = if change.name().is_empty() {
        cid.to_string()
    } else {
        printable(change.name())
    };
    let gh = format!(
        "gh pr create --head {} --base {base} --title {}",
        quoted(&branch),
        quoted(&title)
    );

    let mut report = Report::new(if options.dry_run { "planned" } else { "done" });
    report.field("id", json!(cid));
    report.field("remote", json!(remote));
    report.field("branch", json!(branch));
    report.field("sha", json!(tip.to_string()));
    report.field("kind", json!(kind));
    if let Some(expect) = &explicit {
        report.field("expect", json!(expect.as_str()));
    }
    if options.dry_run {
        let lease = explicit.as_ref().map_or(String::new(), |e| {
            format!(", only if it is at {}", e.as_str())
        });
        report.text = format!(
            "would {kind} {remote}/{branch} at {}{lease}\nnothing was written or sent\n",
            short(&tip.to_string())
        );
        return Ok(report);
    }

    let change = write_update(ctx, &change, &update)?;
    let pushed = git_runner::shared().run(
        &ctx.main,
        Op::PublishBranch {
            remote: name,
            branch: reference,
            new: hex(tip)?,
            expected,
        },
    );
    if let Err(e) = pushed {
        let text = e.to_string();
        let lease = matches!(e, GitError::Exit { .. })
            && ["stale info", "[rejected]", "already exists"]
                .iter()
                .any(|s| text.contains(s));
        let mut refusal = if crate::signals::stopped() {
            Refusal::interrupted()
        } else if lease {
            let was = match &explicit {
                Some(e) => format!("not at {}", e.as_str()),
                None => "not what this change pushed last (it exists or has moved)".to_string(),
            };
            Refusal::new(
                "lease-rejected",
                format!("{remote}/{branch} is {was}; nothing was pushed: {text}"),
                format!("stw change publish {cid} --branch NAME"),
            )
        } else {
            Refusal::new("push-failed", format!("git push: {text}"), look.clone())
        };
        if update.changed {
            refusal.writes = vec!["local-ref", "file"];
        }
        return Err(refusal);
    }

    let mut record = change.clone();
    record.add_fact(
        "published",
        json!({"remote": remote, "branch": branch, "sha": tip.to_string()}),
    );
    let recorded = ctx.write_record(&record.meta).and_then(|meta| {
        let namespace = if change.closed { CLOSED } else { LIVE };
        ctx.update_refs(&[(
            format!("{namespace}{cid}/meta"),
            change.meta_oid,
            Some(meta),
        )])
    });
    if let Err(mut refusal) = recorded {
        let _ = write!(
            refusal.message,
            "; {remote}/{branch} was pushed but not recorded"
        );
        refusal.next = format!("stw change publish {cid} --branch {branch}");
        refusal.writes = vec!["remote"];
        return Err(refusal);
    }

    report.writes = vec!["local-ref", "remote"];
    if ctx
        .reference(&format!("refs/remotes/{remote}/{branch}"))?
        .is_some()
    {
        report.writes.push("remote-tracking");
    }
    let left = if kind == "create" {
        format!("open the pull request: {gh}")
    } else {
        format!("the pull request of {branch} shows the new head; without one: {gh}")
    };
    report.text = format!(
        "published {cid}: {remote}/{branch} at {}\nleft to you: {left}\nno git hook ran (a pre-push hook included)\nundo: none (stw does not take a push back; delete the branch on {remote})\n",
        short(&tip.to_string())
    );
    report.field("gh", json!(gh));
    // the work is pushed: nobody works on it here any more
    super::claim::forget(ctx, cid, &mut report);
    report.next(look, "the change and its history");
    if !change.closed {
        report.next(
            format!("stw change land {cid}"),
            "once the pull request is merged and the main line is synced",
        );
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn branch_ref_rejects_nul_and_local_state_names() {
        for name in ["x\0y", "refs/stw/x", "Refs/stw/x", "stw", "stw/x"] {
            assert!(branch_ref(name).is_none(), "{name:?}");
        }
        assert!(BranchRef::parse("refs/stw/x").is_none());
        assert_eq!(
            branch_ref("topic/explicit").unwrap().as_str(),
            "refs/heads/topic/explicit"
        );
    }
}
