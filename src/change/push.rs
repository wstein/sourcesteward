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
    /// Also send public records and records authorized by workspace settings
    #[arg(long)]
    data: bool,
    /// Override the workspace visibility file ($XDG_CONFIG_HOME/stw/workspace.json or ~/.config/stw/workspace.json)
    #[arg(long, requires = "data", value_name = "FILE")]
    workspace_settings: Option<PathBuf>,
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

#[derive(serde::Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct WorkspaceSettings {
    repositories: Vec<Destination>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Destination {
    path: PathBuf,
    origin: String,
    visibility: Visibility,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "lowercase")]
enum Visibility {
    Public,
    Private,
}

impl WorkspaceSettings {
    fn default_path() -> Option<PathBuf> {
        let absolute = |key: &str| {
            std::env::var_os(key)
                .map(PathBuf::from)
                .filter(|dir| dir.is_absolute())
        };
        absolute("XDG_CONFIG_HOME")
            .or_else(|| absolute("HOME").map(|dir| dir.join(".config")))
            .map(|config| config.join("stw/workspace.json"))
    }

    /// The override replaces the user settings instead of merging permissions.
    fn read(path: Option<&Path>, repos: &[RepoRef]) -> Result<Self> {
        let default = Self::default_path();
        let Some(file) = path.or(default.as_deref()) else {
            return Ok(Self::default());
        };
        if path.is_none()
            && !file
                .try_exists()
                .map_err(|error| Refusal::failed(format!("{}: {error}", file.display())))?
        {
            return Ok(Self::default());
        }
        Self::read_file(file, repos).map_err(|mut error| {
            error.message = format!("{}: {}", file.display(), error.message);
            error
        })
    }

    fn read_file(file: &Path, repos: &[RepoRef]) -> Result<Self> {
        let file = file.canonicalize()?;
        if !file.is_file() || file.metadata()?.len() > 1024 * 1024 {
            return Err(Refusal::usage(
                "failed",
                "workspace settings must be a regular file of at most 1 MiB",
                "stw change",
            ));
        }
        // A linked checkout can be anywhere. Its .git file still identifies the
        // same common directory, including when a nested repository hides it.
        let mut enclosing = std::collections::BTreeSet::new();
        for dir in file.ancestors().skip(1) {
            if dir.join(".git").try_exists()? {
                enclosing.insert(Ctx::open(dir)?.common);
            }
        }
        for r in repos {
            let ctx = Ctx::open(&r.path)?;
            if enclosing.contains(&ctx.common)
                || [&ctx.top, &ctx.main, &ctx.common]
                    .iter()
                    .any(|dir| file.starts_with(dir))
            {
                return Err(Refusal::usage(
                    "failed",
                    "workspace settings must be outside the repositories being sent",
                    "stw change",
                ));
            }
        }
        let settings: Self = serde_json::from_slice(&std::fs::read(file)?).map_err(|_| {
            Refusal::usage("failed", "invalid workspace settings JSON", "stw change")
        })?;
        let mut seen = std::collections::BTreeSet::new();
        for dest in &settings.repositories {
            if !dest.path.is_absolute()
                || dest.origin.is_empty()
                || dest.origin.contains(['\n', '\r'])
                || !seen.insert((&dest.path, &dest.origin))
            {
                return Err(Refusal::usage("failed", "workspace settings need a unique absolute checkout path and origin URL per destination", "stw change"));
            }
        }
        Ok(settings)
    }

    fn is_private(&self, ctx: &Ctx, url: &str) -> bool {
        self.repositories.iter().any(|r| {
            r.path == ctx.main && r.origin == url && matches!(r.visibility, Visibility::Private)
        })
    }
}

/// A private destination needs an exact checkout and effective remote URL in the settings.
/// Unreadable settings or ambiguous URLs remain unknown.
pub(crate) fn private_destination(path: &Path, remote: &str, override_file: Option<&Path>) -> bool {
    let Some(remote) = git_runner::RemoteName::parse(remote) else {
        return false;
    };
    let Ok(ctx) = Ctx::open(path) else {
        return false;
    };
    let repos = [RepoRef {
        name: String::new(),
        path: ctx.main.clone(),
    }];
    let Ok(settings) = WorkspaceSettings::read(override_file, &repos) else {
        return false;
    };
    if settings.repositories.is_empty() {
        return false;
    }
    let read = |push| {
        git_runner::shared()
            .run(
                &ctx.top,
                Op::RemoteUrls {
                    remote: remote.clone(),
                    push,
                },
            )
            .ok()
            .map(|out| out.stdout)
    };
    let (Some(fetch), Some(push)) = (read(false), read(true)) else {
        return false;
    };
    if fetch != push
        || fetch.is_empty()
        || fetch
            .split(|b| *b == b'\n')
            .filter(|line| !line.is_empty())
            .count()
            != 1
    {
        return false;
    }
    let Ok(url) = std::str::from_utf8(&fetch) else {
        return false;
    };
    settings.is_private(&ctx, url.trim_end_matches('\n'))
}

fn retry_all(args: &PushArgs) -> String {
    let mut command = String::from("stw push --all --root PATH");
    if args.dry_run {
        command.push_str(" --dry-run");
    }
    if args.data {
        command.push_str(" --data");
    }
    if let Some(path) = &args.workspace_settings {
        command.push_str(" --workspace-settings=");
        command.push_str(&path.to_str().map_or_else(
            || "SETTINGS_PATH".to_string(),
            crate::oplog::undo_plan::shell_word,
        ));
    }
    if args.json {
        command.push_str(" --json");
    }
    command
}

pub(crate) fn run(
    args: PushArgs,
    select: impl FnOnce(Option<&Path>, Option<&str>) -> crate::error::Result<RepoRef>,
) -> u8 {
    let mut report = Report::new("done");
    let mut rows = Vec::new();
    let mut sent = Vec::new();
    let result = (|| {
        let mut repos = if args.all {
            let cwd = std::env::current_dir()?;
            let root = args
                .root
                .clone()
                .or_else(|| repo::default_root(&cwd))
                .ok_or_else(|| {
                    Refusal::new(
                        "failed",
                        "no workspace root: pass --root PATH or run inside a workspace",
                        retry_all(&args),
                    )
                })?
                .canonicalize()?;
            let root = if repo::top_level(&root).as_deref() == Some(root.as_path()) {
                Ctx::open(&root)?.main
            } else {
                root
            };
            if let Some((path, reason)) = repo::rejected_paths(&root).first() {
                return Err(Refusal::new(
                    "failed",
                    format!("{}: unavailable submodule {path}: {reason}", root.display()),
                    "stw change",
                ));
            }
            repo::list_repos_checked(&root)?
        } else {
            vec![select(args.root.as_deref(), args.repo.as_deref())?]
        };
        let settings = if args.data {
            WorkspaceSettings::read(args.workspace_settings.as_deref(), &repos)?
        } else {
            // An unreadable default cannot prove a private destination.
            WorkspaceSettings::read(None, &repos).unwrap_or_default()
        };
        repos.sort_by_key(|r| std::cmp::Reverse(r.path.components().count()));
        // Check every selected repository before the first transfer, including --all.
        for r in &repos {
            let mut ctx = Ctx::open(&r.path)?;
            ctx.repo = repo::open_original_objects(&ctx.top)?;
            if crate::task_storage::store::review::private_tip(&ctx.repo)
                .map_err(|_| Refusal::failed("cannot verify private review isolation"))?
                .is_none()
            {
                continue;
            }
            let (remote, url) = origin_refs(&ctx.top)?;
            if settings.is_private(&ctx, &url) {
                continue;
            }
            let (branch, old) = default_branch(&ctx, &remote)?;
            let tip = ctx.reference(&branch)?.ok_or_else(|| {
                Refusal::new(
                    "missing-branch",
                    format!("{}: missing {branch}", r.name),
                    "stw status",
                )
            })?;
            let mut outgoing = Vec::new();
            if let Some(old) = old {
                if old != tip && !repo::is_ancestor(&ctx.repo, tip, old)? {
                    outgoing.push(tip);
                }
            } else {
                outgoing.push(tip);
            }
            if args.data {
                for (category, id) in data::list(&ctx, None)? {
                    if !data::is_public(&category) {
                        continue;
                    }
                    let name = data::record_ref(&category, &id)?;
                    let tip = ctx
                        .reference(&name)?
                        .ok_or_else(|| Refusal::failed("cannot verify private review isolation"))?;
                    let old = remote
                        .get(&name)
                        .map(|id| gix::ObjectId::from_hex(id.as_bytes()))
                        .transpose()?;
                    if old != Some(tip) {
                        outgoing.push(tip);
                    }
                }
            }
            if crate::task_storage::store::review::private_outgoing(&ctx.repo, &outgoing)
                .map_err(|_| Refusal::failed("cannot verify private review isolation"))?
            {
                return Err(Refusal::new(
                    "refused",
                    "private review data would be transmitted",
                    "stw review --help",
                ));
            }
        }
        let mut available = BTreeMap::new();
        for r in repos {
            let mut ctx = Ctx::open(&r.path)?;
            ctx.repo = repo::open_original_objects(&ctx.top)?;
            let (mut remote, url) = origin_refs(&ctx.top)?;
            let private = settings.is_private(&ctx, &url);
            let (branch, old) = default_branch(&ctx, &remote)?;
            let tip = ctx.reference(&branch)?.ok_or_else(|| {
                Refusal::new(
                    "missing-branch",
                    format!("{}: missing {branch}", r.name),
                    "stw status",
                )
            })?;
            let mut commits = Vec::new();
            let behind = if let Some(base) = old {
                let found = ctx.repo.try_find_object(base).map_err(|error| {
                    Refusal::failed(format!(
                        "{} ({}): cannot read {branch} at {base}: {error}",
                        r.name,
                        ctx.top.display()
                    ))
                })?;
                match found {
                    None => {
                        return Err(Refusal::new(
                            "failed",
                            format!(
                                "{} ({}): fetch origin before checking {branch} at {base}",
                                r.name,
                                ctx.top.display()
                            ),
                            "stw change",
                        ));
                    }
                    Some(object) => {
                        object.try_into_commit().map_err(|error| {
                            Refusal::failed(format!(
                                "{} ({}): cannot read {branch} at {base}: {error}",
                                r.name,
                                ctx.top.display()
                            ))
                        })?;
                    }
                }
                repo::is_ancestor(&ctx.repo, tip, base)?
            } else {
                false
            };
            if !behind {
                let mut walk = ctx.repo.rev_walk([tip]);
                if let Some(base) = old {
                    if !repo::is_ancestor(&ctx.repo, base, tip)? {
                        return Err(Refusal::new(
                            "failed",
                            format!("{}: sync before pushing {branch}", r.name),
                            "stw change",
                        ));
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
                            if change.status() == "landed" {
                                let history = data::events(&ctx, "changes", cid).ok()?;
                                let event = history.last()?;
                                let head = change.head.to_string();
                                if event["head"] != head
                                    || event["review"]["head"] != head
                                    || !matches!(
                                        event["review"]["verdict"].as_str(),
                                        Some("clear" | "clear-carried")
                                    )
                                {
                                    return None;
                                }
                            } else {
                                super::local_review::reviewed_landing(&ctx, cid, base, change.head)
                                    .ok()?;
                            }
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
            let mut blocked = Vec::new();
            let mut withheld = Vec::new();
            let mut outgoing = Vec::new();
            if args.data {
                // Git transports original objects. No local replacement may mask
                // a private event, change a tree or change a parent during inspection.
                for (cat, id) in data::list(&ctx, None)? {
                    if !data::is_public(&cat) {
                        continue;
                    }
                    let name = data::record_ref(&cat, &id)?;
                    let oid = ctx
                        .reference(&name)?
                        .ok_or_else(|| Refusal::failed(format!("{name} vanished")))?;
                    let old = remote.get(&name);
                    if old == Some(&oid.to_string()) {
                        continue;
                    }
                    let label = format!("{cat}/{id}");
                    if !private && has_private_event(&ctx.repo, oid)? {
                        withheld.push(label);
                        continue;
                    }
                    if let Some(old) = old {
                        let base = gix::ObjectId::from_hex(old.as_bytes())?;
                        if !repo::is_ancestor(&ctx.repo, base, oid).unwrap_or(false) {
                            blocked.push(label);
                            continue;
                        }
                    }
                    records.push(label);
                    outgoing.push((name, oid));
                }
            }
            if !blocked.is_empty() {
                records.clear();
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
            let reason = "private records";
            let option = "--workspace-settings";
            let default_file = WorkspaceSettings::default_path();
            if !withheld.is_empty() {
                report.text.push_str(&format!(
                    "  withheld: {} {reason} (requires {option})\n",
                    withheld.len()
                ));
                if let Some(path) = &default_file {
                    report
                        .text
                        .push_str(&format!("    default: {}\n", path.display()));
                }
                for id in &withheld {
                    report.text.push_str(&format!("    {id}\n"));
                }
            }
            for name in &blocked {
                report.text.push_str(&format!(
                    "  blocked: {name}, fetch before sending records\n"
                ));
            }
            rows.push(json!({
                "repository": r.name,
                "branch": branch,
                "commits": commits,
                "records": records,
                "blocked_records": blocked,
                "withheld_records":{"count":withheld.len(),"reason":reason,"ids":withheld,"option":option,"default_file":default_file.as_deref().map(|p|p.to_string_lossy())},
                "branch_sent": false,
                "records_sent": []
            }));
            let row = rows.last_mut().expect("repository just added");
            if !args.dry_run {
                if !args.json {
                    print!("{}", report.text);
                    report.text.clear();
                }
                if !commits.is_empty() {
                    git_runner::shared()
                        .run_with_settings(
                            &ctx.top,
                            Op::PushFastForward {
                                remote: RemoteName::parse("origin").unwrap(),
                                branch: BranchRef::parse(&branch)
                                    .ok_or_else(|| Refusal::failed("invalid default branch"))?,
                                new: Hex40::parse(&tip.to_string())
                                    .ok_or_else(|| Refusal::failed("invalid tip"))?,
                            },
                            args.workspace_settings.as_deref(),
                        )
                        .map_err(|e| match e {
                            git_runner::GitError::PrivateReview => Refusal::new(
                                "refused",
                                "private review data would be transmitted",
                                "stw review --help",
                            ),
                            _ => Refusal::failed(format!("{}: {e}", r.name)),
                        })?;
                    if report.writes.is_empty() {
                        report.writes.push("remote-refs");
                    }
                    row["branch_sent"] = json!(true);
                }
                if !blocked.is_empty() {
                    return Err(Refusal::new(
                        "divergent-record",
                        format!("{}: cannot fast-forward {}", r.name, blocked.join(", ")),
                        "stw data fetch",
                    ));
                }
                if !outgoing.is_empty() {
                    let updates = data::push(
                        &ctx,
                        "origin",
                        &outgoing,
                        args.workspace_settings.as_deref(),
                    )?;
                    if !updates.is_empty() && report.writes.is_empty() {
                        report.writes.push("remote-refs");
                    }
                    row["records_sent"] = json!(updates);
                    sent.extend(updates);
                }
            }
            if !commits.is_empty() {
                remote.insert(branch.clone(), tip.to_string());
            }
            available.insert(ctx.main.clone(), remote);
        }
        Ok(())
    })();
    if let Err(mut refusal) = result {
        refusal.writes = report.writes;
        if args.json {
            let outcome = if refusal.failed { "failed" } else { "refused" };
            let next = [(refusal.next.clone(), "see the error".to_string())];
            let mut doc = super::report::document("push", outcome, &refusal.writes, &next);
            doc["error"] =
                json!({"code":refusal.code,"message":refusal.message,"next":refusal.next});
            doc["repositories"] = json!(rows);
            doc["dry_run"] = json!(args.dry_run);
            doc["pushed"] = json!(sent);
            super::print_json(&doc);
            return refusal.exit_code();
        }
        return render_report("push", false, Err(refusal));
    }
    report.field("repositories", json!(rows));
    report.field("dry_run", json!(args.dry_run));
    report.field("pushed", json!(sent));
    render_report("push", args.json, Ok(report))
}

/// A push sends parent commits as well as the tip. Traverse the actual edges,
/// including merge parents. A missing object or malformed tree must stop the send.
fn has_private_event(repo: &gix::Repository, tip: gix::ObjectId) -> Result<bool> {
    let mut pending = vec![tip];
    let mut commits = std::collections::BTreeSet::new();
    let mut events = std::collections::BTreeSet::new();
    while let Some(id) = pending.pop() {
        if !commits.insert(id) {
            continue;
        }
        let commit = repo.find_commit(id)?;
        pending.extend(commit.parent_ids().map(|parent| parent.detach()));
        for event in data::tree_entries(&commit.tree()?)? {
            if events.insert(event.oid) {
                let blob = repo.find_blob(event.oid)?;
                let value: serde_json::Value = serde_json::from_slice(&blob.data)
                    .map_err(|_| Refusal::failed("invalid record event in outgoing history"))?;
                if value["private"] == true {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}

type Refs = BTreeMap<String, String>;
fn origin_refs(path: &Path) -> Result<(Refs, String)> {
    let urls = |push| {
        git_runner::shared()
            .run(path, Op::OriginUrls { push })
            .map_err(|_| {
                Refusal::failed(format!(
                    "{}: cannot inspect origin push URL",
                    path.display()
                ))
            })
    };
    let fetch = urls(false)?.stdout;
    if fetch.is_empty()
        || fetch
            .split(|b| *b == b'\n')
            .filter(|l| !l.is_empty())
            .count()
            != 1
        || urls(true)?.stdout != fetch
    {
        return Err(Refusal::new(
            "refused",
            format!(
                "{}: origin must have one matching fetch and push URL",
                path.display()
            ),
            "git remote -v",
        ));
    }
    let out = git_runner::shared()
        .run(path, Op::OriginRefs)
        .map_err(|e| Refusal::failed(format!("{}: {e}", path.display())))?;
    let url = std::str::from_utf8(&fetch)?
        .trim_end_matches('\n')
        .to_owned();
    Ok((
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .rev()
            .filter_map(|line| line.split_once('\t'))
            .map(|(value, name)| (name.to_owned(), value.to_owned()))
            .collect(),
        url,
    ))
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

/// Git stores a removed checkout under the section name. The same path may have had
/// different names in earlier commits, so only consult the tree containing this gitlink.
fn module_name(ctx: &Ctx, tree: &gix::Tree<'_>, relative: &Path) -> Result<PathBuf> {
    let Some(file) = tree.lookup_entry_by_path(".gitmodules")? else {
        return Ok(relative.to_path_buf());
    };
    if !matches!(file.mode().value(), 0o100644 | 0o100755)
        || ctx.repo.find_header(file.id().detach())?.size() > 1024 * 1024
    {
        return Err(Refusal::failed("invalid .gitmodules blob"));
    }
    let blob = ctx.repo.find_blob(file.id())?;
    let cfg = gix::config::File::from_bytes_no_includes(
        &blob.data,
        gix::config::file::Metadata::from(gix::config::Source::Worktree),
        Default::default(),
    )?;
    let mut matched = None;
    for section in cfg.sections_by_name("submodule").into_iter().flatten() {
        if section.value("path").as_deref().map(|p| p.as_ref())
            != Some(relative.as_os_str().as_encoded_bytes())
        {
            continue;
        }
        let name = section
            .header()
            .subsection_name()
            .ok_or_else(|| Refusal::failed("missing submodule name"))?;
        let name = Path::new(std::str::from_utf8(name)?);
        if name.as_os_str().is_empty()
            || !name
                .components()
                .all(|part| matches!(part, std::path::Component::Normal(_)))
            || matched.replace(name.to_path_buf()).is_some()
        {
            return Err(Refusal::failed(format!(
                "ambiguous or unsafe submodule name at {}",
                relative.display()
            )));
        }
    }
    Ok(matched.unwrap_or_else(|| relative.to_path_buf()))
}

fn check_links(ctx: &Ctx, tree: &gix::Tree<'_>, available: &BTreeMap<PathBuf, Refs>) -> Result<()> {
    for entry in tree.traverse().breadthfirst.files()? {
        if !entry.mode.is_commit() {
            continue;
        }
        let relative = Path::new(std::str::from_utf8(&entry.filepath)?);
        if !relative
            .components()
            .all(|part| matches!(part, std::path::Component::Normal(_)))
        {
            return Err(Refusal::failed("unsafe submodule path"));
        }
        let path = ctx.main.join(relative);
        let missing = || {
            Refusal::failed(format!(
                "{}: cannot verify gitlink {} at {}. Restore this submodule and fetch origin",
                ctx.main.display(),
                entry.oid,
                path.display()
            ))
        };
        let (dir, child) = if path.join(".git").exists() {
            if path.canonicalize()? != path {
                return Err(missing());
            }
            let child = Ctx::open(&path)?;
            if child.top != path {
                return Err(missing());
            }
            (path.clone(), repo::open_original_objects(&path)?)
        } else {
            let modules = ctx.common.join("modules");
            let admin = modules.join(module_name(ctx, tree, relative)?);
            if admin.canonicalize().ok().as_ref() != Some(&admin) {
                return Err(missing());
            }
            let child = repo::open_original_objects(&admin).map_err(|_| missing())?;
            (admin, child)
        };
        let inspected;
        let refs = if let Some(refs) = available.get(&path) {
            refs
        } else {
            inspected = origin_refs(&dir)
                .map_err(|error| {
                    Refusal::failed(format!("{}: {}", missing().message, error.message))
                })?
                .0;
            &inspected
        };
        let mut found = false;
        let mut unknown = false;
        for (name, value) in refs {
            if !name.starts_with("refs/heads/") {
                continue;
            }
            let tip = gix::ObjectId::from_hex(value.as_bytes())?;
            if tip == entry.oid {
                found = true;
                break;
            }
            match repo::is_ancestor(&child, entry.oid, tip) {
                Ok(true) => {
                    found = true;
                    break;
                }
                Ok(false) => {}
                Err(_) => unknown = true,
            }
        }
        if !found {
            if unknown {
                return Err(missing());
            }
            return Err(Refusal::new(
                "failed",
                format!(
                    "{}: unsent gitlink {} in {}. Push the child first",
                    ctx.main.display(),
                    entry.oid,
                    path.display()
                ),
                "stw change",
            ));
        }
    }
    Ok(())
}
