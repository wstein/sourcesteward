//! `stw change publish`: push the work head to a branch of a remote with a lease, without creating a
//! local branch. It is the only command of `stw change` that reaches a remote. Opening the pull request
//! is left to the user.
use std::fmt::Write as _;

use gix::ObjectId;
use serde_json::json;

use super::close::{self, OPERATION_MARKERS};
use super::proof::work_heads;
use super::store::{Ctx, LIVE};
use super::{printable, write_update, Refusal, Report, Result};
use crate::git_runner::{self, BranchRef, GitError, Hex40, Op, RemoteName};
use crate::output::short;

pub struct Options {
    pub branch: Option<String>,
    pub remote: Option<String>,
    pub dry_run: bool,
}

/// A branch name from the name of the change.
fn slug(name: &str, fallback: &str) -> String {
    let mut out = String::new();
    for c in name.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    let cut: String = out.trim_matches('-').chars().take(48).collect();
    let cut = cut.trim_matches('-');
    if cut.is_empty() {
        fallback.to_string()
    } else {
        cut.to_string()
    }
}

fn branch_ref(branch: &str) -> Option<BranchRef> {
    let reserved = branch.starts_with(['-', '+'])
        || branch.starts_with("refs/")
        || branch.starts_with("stw/")
        || branch.ends_with('/')
        || branch == "HEAD";
    BranchRef::parse(&format!("refs/heads/{branch}")).filter(|_| !reserved)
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
    super::require_open(&change)?;
    let look = format!("stw change show {cid}");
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
                "workspace-on-branch",
                format!("{} is on {branch}; workspaces stay detached", ws.display()),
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
            ))
        }
        many => {
            return Err(Refusal::new(
                "several-work-heads",
                format!("change {cid} has {} unrelated work heads", many.len()),
                look,
            ))
        }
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
    let branch = options
        .branch
        .or_else(|| last_of("branch"))
        .unwrap_or_else(|| slug(change.name(), &cid.to_lowercase()));
    let reference = branch_ref(&branch).ok_or_else(|| {
        Refusal::usage(
            "bad-branch",
            format!("branch name {} is not allowed", printable(&branch)),
            format!("stw change publish {cid} --branch NAME"),
        )
    })?;
    // the lease: what this change pushed there last, else the branch must not exist
    let expected = last_of("sha")
        .filter(|_| {
            last_of("remote").as_deref() == Some(remote.as_str())
                && last_of("branch").as_deref() == Some(branch.as_str())
        })
        .and_then(|s| ObjectId::from_hex(s.as_bytes()).ok());
    let kind = if expected.is_some() {
        "update"
    } else {
        "create"
    };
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
    if options.dry_run {
        report.text = format!(
            "would {kind} {remote}/{branch} at {}\nnothing was written or sent\n",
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
            expected: expected.map(hex).transpose()?,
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
            Refusal::new(
                "lease-rejected",
                format!(
                    "{remote}/{branch} is not what this change pushed last (it exists or has moved); nothing was pushed: {text}"
                ),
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
    record.add_fact("status", json!({"v": "published"}));
    let recorded = ctx.write_record(&record.meta).and_then(|meta| {
        ctx.update_refs(&[(format!("{LIVE}{cid}/meta"), change.meta_oid, Some(meta))])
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
    report.next(look, "the change and its history");
    report.next(
        format!("stw change land {cid}"),
        "once the pull request is merged and the main line is synced",
    );
    Ok(report)
}
