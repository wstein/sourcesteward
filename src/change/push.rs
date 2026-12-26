//! Send a workspace from the leaves up. Each branch update names the inspected object.
use super::{
    data,
    report::{render_report, Report},
    Ctx, Refusal, Result,
};
use crate::{
    git_runner::{self, BranchRef, Hex40, Op, RemoteName},
    repo::{self, RepoRef},
};
use clap::Args;
use serde_json::json;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Args)]
pub(crate) struct PushArgs {
    /// Send every workspace repository, submodules before their parents
    #[arg(long, conflicts_with = "repo")]
    all: bool,
    /// Also send public records
    #[arg(long)]
    data: bool,
    /// List outgoing commits and records without changing refs
    #[arg(long, visible_alias = "plan")]
    dry_run: bool,
    /// Print JSON
    #[arg(long)]
    json: bool,
    /// Workspace root
    #[arg(long)]
    root: Option<PathBuf>,
    /// Select a workspace repository
    #[arg(long)]
    repo: Option<String>,
}

pub(crate) fn run(
    args: PushArgs,
    select: impl FnOnce(Option<&Path>, Option<&str>) -> crate::error::Result<RepoRef>,
) -> u8 {
    let result = (|| {
        let mut repos = if args.all {
            let cwd = std::env::current_dir()?;
            let root = args
                .root
                .clone()
                .or_else(|| repo::default_root(&cwd))
                .ok_or_else(|| Refusal::failed("no workspace root"))?
                .canonicalize()?;
            if !repo::rejected_paths(&root).is_empty() {
                return Err(Refusal::failed("workspace has unavailable submodules"));
            }
            repo::list_repos_checked(&root)?
        } else {
            vec![select(args.root.as_deref(), args.repo.as_deref())?]
        };
        repos.sort_by_key(|r| std::cmp::Reverse(r.path.components().count()));
        let mut report = Report::new("done");
        let mut rows = Vec::new();
        let mut sent = Vec::new();
        let mut available = BTreeMap::new();
        for r in repos {
            let ctx = Ctx::open(&r.path)?;
            let remote = origin_refs(&ctx)?;
            let (branch, old) = default_branch(&ctx, &remote)?;
            let tip = ctx
                .reference(&branch)?
                .ok_or_else(|| Refusal::failed(format!("{}: missing {branch}", r.name)))?;
            let mut commits = Vec::new();
            if old != Some(tip) {
                let mut walk = ctx.repo.rev_walk([tip]);
                if let Some(base) = old {
                    if !repo::is_ancestor(&ctx.repo, base, tip)? {
                        return Err(Refusal::failed(format!(
                            "{}: sync before pushing {branch}",
                            r.name
                        )));
                    }
                    walk = walk.with_hidden([base]);
                }
                let membership = super::membership::Membership::read(&ctx)?;
                let mut reviewed = BTreeMap::new();
                for info in walk.all()? {
                    let id = info?.id;
                    let commit = ctx.repo.find_commit(id)?;
                    let owner = membership.of(&ctx, id)?;
                    let clear = if let [cid] = owner.ids.as_slice() {
                        let range = reviewed.entry(cid.clone()).or_insert_with(|| {
                            let change = ctx.load(cid).ok()?;
                            let base = change.base().ok()?;
                            super::local_review::reviewed_landing(&ctx, cid, base, change.head)
                                .ok()?;
                            Some((base, change.head))
                        });
                        if let Some((base, head)) = *range {
                            repo::is_ancestor(&ctx.repo, id, head)?
                                && !repo::is_ancestor(&ctx.repo, id, base)?
                        } else {
                            false
                        }
                    } else {
                        false
                    };
                    check_links(&ctx, &commit.tree()?, &available)?;
                    commits.push(json!({"id":id.to_string(),"clear":clear}));
                }
            }
            let mut records = Vec::new();
            if args.data {
                for (cat, id) in data::list(&ctx, None)? {
                    if data::is_public(&cat) {
                        let name = data::record_ref(&cat, &id)?;
                        if ctx.reference(&name)?.map(|oid| oid.to_string()).as_ref()
                            != remote.get(&name)
                        {
                            records.push(format!("{cat}/{id}"));
                        }
                    }
                }
            }
            report
                .text
                .push_str(&format!("{} {branch} -> origin\n", r.name));
            for c in &commits {
                report.text.push_str(&format!(
                    "  {} {}\n",
                    c["id"].as_str().unwrap_or_default(),
                    if c["clear"] == true {
                        "CLEAR"
                    } else {
                        "without CLEAR"
                    }
                ));
            }
            for record in &records {
                report.text.push_str(&format!("  {record}\n"));
            }
            if !args.dry_run {
                if !args.json {
                    print!("{}", report.text);
                    report.text.clear();
                }
                if !commits.is_empty() {
                    git_runner::shared()
                        .run(
                            &ctx.top,
                            Op::PushFastForward {
                                remote: RemoteName::parse("origin").unwrap(),
                                branch: BranchRef::parse(&branch)
                                    .ok_or_else(|| Refusal::failed("invalid default branch"))?,
                                new: Hex40::parse(&tip.to_string())
                                    .ok_or_else(|| Refusal::failed("invalid tip"))?,
                            },
                        )
                        .map_err(|e| Refusal::failed(format!("{}: {e}", r.name)))?;
                }
                if args.data {
                    sent.extend(data::push(&ctx, "origin")?);
                }
            }
            available.insert(ctx.top.clone(), tip);
            rows.push(
                json!({"repository":r.name,"branch":branch,"commits":commits,"records":records}),
            );
        }
        report.field("repositories", json!(rows));
        report.field("dry_run", json!(args.dry_run));
        report.field("pushed", json!(sent));
        Ok(report)
    })();
    render_report("push", args.json, result)
}

type Refs = BTreeMap<String, String>;
fn origin_refs(ctx: &Ctx) -> Result<Refs> {
    let out = git_runner::shared()
        .run(&ctx.top, Op::OriginRefs)
        .map_err(|e| Refusal::failed(format!("{}: {e}", ctx.top.display())))?;
    Ok(String::from_utf8_lossy(&out.stdout)
        .lines()
        .rev()
        .filter_map(|line| line.split_once('\t'))
        .map(|(value, name)| (name.to_owned(), value.to_owned()))
        .collect())
}

fn default_branch(ctx: &Ctx, refs: &Refs) -> Result<(String, Option<gix::ObjectId>)> {
    let branch = if let Some(head) = refs.get("HEAD") {
        head.strip_prefix("ref: ")
            .ok_or_else(|| Refusal::failed("origin HEAD is detached"))?
            .to_owned()
    } else if refs.keys().any(|name| name.starts_with("refs/heads/")) {
        return Err(Refusal::failed("origin has no default branch"));
    } else {
        repo::base_ref(&ctx.repo)
            .and_then(|name| {
                name.strip_prefix("refs/remotes/origin/")
                    .map(|b| format!("refs/heads/{b}"))
            })
            .unwrap_or_else(|| "refs/heads/main".to_string())
    };
    if BranchRef::parse(&branch).is_none() {
        return Err(Refusal::failed("invalid default branch"));
    }
    let old = refs
        .get(&branch)
        .map(|oid| gix::ObjectId::from_hex(oid.as_bytes()))
        .transpose()?;
    Ok((branch, old))
}

fn check_links(
    ctx: &Ctx,
    tree: &gix::Tree<'_>,
    available: &BTreeMap<PathBuf, gix::ObjectId>,
) -> Result<()> {
    for entry in tree.traverse().breadthfirst.files()? {
        if entry.mode.is_commit() {
            let path = ctx.top.join(std::str::from_utf8(&entry.filepath)?);
            if !path.starts_with(&ctx.top) || path.canonicalize()? != path {
                return Err(Refusal::failed("unsafe submodule path"));
            }
            let child = Ctx::open(&path)?;
            if child.top != path {
                return Err(Refusal::failed("unavailable submodule"));
            }
            let tip = if let Some(tip) = available.get(&path) {
                Some(*tip)
            } else {
                default_branch(&child, &origin_refs(&child)?)?.1
            };
            if !repo::is_ancestor(
                &child.repo,
                entry.oid,
                tip.ok_or_else(|| Refusal::failed("missing remote submodule branch"))?,
            )? {
                return Err(Refusal::failed(format!(
                    "unsent gitlink {} in {}",
                    entry.oid,
                    path.display()
                )));
            }
        }
    }
    Ok(())
}
