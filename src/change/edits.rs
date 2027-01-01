//! List local autostash pins and return their two layers to the owning checkout.
use super::*;
use std::fmt::Write as _;
use std::path::Path;

#[derive(Args)]
pub(crate) struct EditsArgs {
    #[command(subcommand)]
    command: Action,
    #[command(flatten)]
    place: Place,
}

#[derive(Subcommand)]
enum Action {
    /// List the full refs of edits kept aside in this repository
    List,
    /// Apply both layers on the current head of the original checkout. The ref stays until drop.
    Restore {
        /// Full ref from stw edits list
        #[arg(value_name = "REF")]
        name: String,
        /// Check for conflicts without changing the checkout
        #[arg(long)]
        dry_run: bool,
    },
    /// Remove only the named private ref. Check the restored files first.
    Drop {
        /// Full ref from stw edits list
        #[arg(value_name = "REF")]
        name: String,
    },
}

/// Run the suggested command from the superproject root even for a submodule pin.
pub(crate) fn restore_hint(path: &Path, name: &str, preview: bool) -> String {
    let unverified = owner(name).filter(|id| linked_unverified(id));
    let mut command = if let Some(id) = unverified {
        format!("stw change recover {id} {name}")
    } else {
        format!("stw edits restore {name}")
    };
    if preview && unverified.is_none() {
        command.push_str(" --dry-run");
    }
    let cwd = std::env::current_dir().unwrap_or_default();
    if crate::repo::top_level(&cwd).as_deref() == Some(path) {
        return command;
    }
    if let Some(root) = crate::repo::default_root(&cwd) {
        if let Some(repo) = path.strip_prefix(&root).ok().and_then(Path::to_str) {
            if root.file_name() != Some(std::ffi::OsStr::new(repo))
                && crate::repo::path_rejection(&root, repo).is_none()
            {
                return format!("{command} --repo {repo}");
            }
        }
    }
    let dir = crate::oplog::undo_plan::shell_word(&path.to_string_lossy());
    format!("{command} -C {dir}")
}

pub(crate) fn run(
    args: EditsArgs,
    repository: impl FnOnce(Option<&Path>, &str) -> crate::error::Result<PathBuf>,
) -> u8 {
    let command = match args.command {
        Action::List => "edits list",
        Action::Restore { .. } => "edits restore",
        Action::Drop { .. } => "edits drop",
    };
    let json = args.place.json;
    let result =
        open_place(args.place, "stw edits --help", repository).and_then(|ctx| match args.command {
            Action::List => {
                let mut report = Report::new("listed");
                let rows = rows(&ctx)?;
                for row in &rows {
                    let files = row["files"]
                        .as_u64()
                        .map_or_else(|| "unknown".to_owned(), |n| n.to_string());
                    let _ = write!(
                        report.text,
                        "{}  {}  {}  base {}  {} files",
                        row["ref"].as_str().unwrap(),
                        row["oid"].as_str().unwrap(),
                        row["time"].as_str().unwrap_or("unknown"),
                        row["base"].as_str().unwrap_or("unknown"),
                        files,
                    );
                    if row["origin"] == "unverified" {
                        let _ = write!(
                            report.text,
                            "  origin unverified; {}",
                            row["recovery"].as_str().unwrap()
                        );
                    }
                    report.text.push('\n');
                }
                if rows.is_empty() {
                    report.text = "no edits kept aside\n".into();
                }
                report.field("edits", json!(rows));
                Ok(report)
            }
            Action::Restore { name, dry_run } => apply(&ctx, &name, dry_run),
            Action::Drop { name } => {
                let owner = owner(&name).ok_or_else(missing)?;
                recover::run(&ctx, owner, None, false, Some(&name))
            }
        });
    render_report(command, json, result)
}

fn missing() -> Refusal {
    Refusal::new(
        "autostash-not-found",
        "name the full ref of the edits to use",
        "stw edits list",
    )
}

fn owner(name: &str) -> Option<&str> {
    let (owner, suffix) = name.strip_prefix(recover::PREFIX)?.split_once('/')?;
    recover::timestamp(suffix)?;
    (id::is_canonical(owner) || standalone(owner)).then_some(owner)
}

pub(super) fn linked_unverified(id: &str) -> bool {
    standalone(id) && id.contains('-')
}

pub(crate) fn unverified_pin(name: &str) -> bool {
    owner(name).is_some_and(linked_unverified)
}

pub(super) fn standalone(id: &str) -> bool {
    if matches!(id, "undo" | "sync") {
        return true;
    }
    let Some((kind, key)) = id.split_once('-') else {
        return false;
    };
    matches!(kind, "sync" | "undo")
        && !key.is_empty()
        && key.len().is_multiple_of(2)
        && key.bytes().all(|b| b.is_ascii_hexdigit())
}

fn rows(ctx: &Ctx) -> Result<Vec<Value>> {
    let mut rows = Vec::new();
    for (name, oid) in ctx.refs_below(recover::PREFIX)? {
        if let Some(id) = owner(&name) {
            let (time, base, files) = metadata(ctx, oid);
            let mut row = json!({"id":id, "ref":name, "oid":oid.to_string(),
                "time":time, "base":base, "files":files});
            if linked_unverified(id) {
                row["origin"] = json!("unverified");
                row["recovery"] = json!(format!("stw change recover {id} {name}"));
            }
            rows.push(row);
        }
    }
    Ok(rows)
}

/// Read each value independently; an unreadable or incomplete pin is still listed.
fn metadata(ctx: &Ctx, oid: ObjectId) -> (Option<String>, Option<String>, Option<usize>) {
    let Ok(saved) = ctx.repo.find_commit(oid) else {
        return (None, None, None);
    };
    let time = saved
        .time()
        .ok()
        .and_then(|value| value.format(gix::date::time::format::ISO8601_STRICT).ok());
    let mut parents = saved.parent_ids().map(|id| id.detach());
    let original = parents.next();
    let index = parents.next();
    let extra = parents.next();
    let base = original
        .filter(|id| ctx.repo.find_commit(*id).is_ok())
        .map(|id| id.to_string());
    let files = (|| {
        let original = original?;
        let index = index?;
        if extra.is_some()
            || !ctx
                .repo
                .find_commit(index)
                .ok()?
                .parent_ids()
                .map(|id| id.detach())
                .eq([original])
        {
            return None;
        }
        let mut changed = super::proof::changed_paths(ctx, original, index).ok()?;
        changed.extend(super::proof::changed_paths(ctx, index, oid).ok()?);
        Some(changed.len())
    })();
    (time, base, files)
}

pub(crate) fn status(dir: &Path) -> Vec<Value> {
    Ctx::open_for_status(dir)
        .and_then(|ctx| rows(&ctx))
        .unwrap_or_default()
}

/// Pins belonging to this checkout's interrupted sync, not another worktree.
pub(crate) fn sync_pins(dir: &Path) -> std::result::Result<Vec<String>, String> {
    let ctx = Ctx::open(dir).map_err(|error| error.message)?;
    let key = pin_owner(&ctx, "sync", dir).map_err(|error| error.message)?;
    Ok(ctx
        .refs_below(recover::PREFIX)
        .map_err(|error| error.message)?
        .into_iter()
        .filter_map(|(name, _)| (owner(&name) == Some(key.as_str())).then_some(name))
        .collect())
}

pub(crate) fn sync_pin_advice(dir: &Path) -> std::result::Result<Vec<String>, String> {
    let pins = sync_pins(dir)?;
    Ok(pins
        .into_iter()
        .map(|pin| {
            if let Some(id) = owner(&pin).filter(|id| linked_unverified(id)) {
                format!("Preserved Edits at {pin}; origin unverified; run stw edits list, then stw change recover {id} {pin}")
            } else {
                format!("Preserved Edits at {pin}; in this checkout run stw edits list; then run stw edits restore {pin}")
            }
        })
        .collect())
}

fn destination(ctx: &Ctx, owner: &str) -> Result<(PathBuf, PathBuf, ObjectId)> {
    let missing = || {
        Refusal::new(
            "worktree-missing",
            format!("cannot identify the original worktree of {owner}"),
            "git worktree list",
        )
    };
    if !standalone(owner) {
        let change = ctx.load(owner)?;
        resolve::require_closed(ctx, &change)?;
        if change.closed || change.moved_outside() {
            return Err(missing());
        }
        let Worktree::Ok { path, admin } = ctx.worktree_state(&change) else {
            return Err(missing());
        };
        return Ok((path, admin, change.head));
    }
    let (path, admin) = if let Some((_, key)) = owner.split_once('-') {
        // Enumerate registrations from the main checkout: a scan rooted at a
        // linked checkout can omit that very checkout.
        let main = crate::repo::open(&ctx.main)?;
        let linked = crate::repo::worktrees::scan(&main)?
            .linked
            .into_iter()
            .find(|w| linked_key(&w.id) == key)
            .ok_or_else(missing)?;
        if ctx.admin_dir(&linked.dir).as_ref() != Some(&linked.git_dir) {
            return Err(missing());
        }
        (linked.dir, linked.git_dir)
    } else {
        (ctx.main.clone(), ctx.common.clone())
    };
    let head = ctx.head_of(&admin)?.0.ok_or_else(missing)?;
    Ok((path, admin, head))
}

// A ref appears before the operation parks the edits. Wait for the
// publisher before touching either the checkout or the ref.
type PinGuard = (Option<crate::undo::Lock>, Option<store::Lock>);

pub(super) fn guard(ctx: &Ctx, id: &str) -> Result<PinGuard> {
    if id == "undo" || id.starts_with("undo-") {
        let journal = crate::undo::lock_for_pin_drop(&ctx.repo)
            .map_err(|(code, message)| Refusal::new(code, message, "stw edits list"))?;
        return Ok((Some(journal), None));
    }
    let key = if standalone(id) { "sync" } else { id };
    Ok((None, Some(ctx.lock(key)?)))
}

pub(super) fn linked_key(name: &str) -> String {
    let mut out = String::with_capacity(name.len() * 2);
    for b in name.as_bytes() {
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn apply(ctx: &Ctx, name: &str, dry: bool) -> Result<Report> {
    let id = owner(name).ok_or_else(missing)?;
    let _guard = guard(ctx, id)?;
    if !standalone(id) {
        repair::require_owner(ctx, id, "may restore edits")?;
    }
    let _repo = ctx.repo_lock()?;
    let oid = ctx.reference(name)?.ok_or_else(missing)?;
    if linked_unverified(id) {
        return Err(Refusal::new(
            "worktree-missing",
            "cannot verify the original linked worktree; the saved edits remain unchanged",
            format!("stw change recover {id} {name}"),
        ));
    }
    let (ws, admin, head) = destination(ctx, id)?;
    let mut report = Report::new(if dry { "preview" } else { "done" });
    report.field("ref", json!(name));
    report.field("oid", json!(oid.to_string()));
    report.field("worktree", json!(ws));
    report.field("head", json!(head.to_string()));
    recover::validate(ctx, name, oid, "stw edits list")?;
    // Linked owners carry a suffix in the ref. Move selects the checkout
    // conversion and submodule rules by operation, just as when parking.
    let item = autostash::Move {
        id: id.split_once('-').map_or(id, |(operation, _)| operation),
        ws: &ws,
        old: head,
        new: oid,
    };
    let (merge_conflicts, loose_conflicts) = autostash::restore_conflicts(ctx, item, oid)?;
    let conflicts = [merge_conflicts, loose_conflicts.clone()].concat();
    let _ = writeln!(report.text, "{} at {head}", ws.display());
    for path in &conflicts {
        let _ = writeln!(report.text, "conflicting file: {path}");
    }
    report.field("conflicts", json!(conflicts));
    if dry {
        return Ok(report);
    }
    if !loose_conflicts.is_empty() {
        return Err(Refusal::new(
            "untracked-in-the-way",
            report.text.trim_end(),
            "stw edits list",
        ));
    }
    if !conflicts.is_empty() {
        return Err(Refusal::new(
            "edits-conflict",
            report.text.trim_end(),
            "stw edits list",
        ));
    }
    let look = "stw edits list";
    if admin.join("locked").exists()
        || close::OPERATION_MARKERS
            .iter()
            .any(|marker| admin.join(marker).exists())
    {
        return Err(Refusal::new(
            "worktree-busy",
            "a Git operation is in progress or the checkout is locked",
            look,
        ));
    }
    if !standalone(id) && ctx.head_of(&admin)? != (Some(head), None) {
        return Err(Refusal::new(
            "unsaved-head",
            "the worktree must be detached at the saved head",
            look,
        ));
    }
    if item.needs_clean_checkout(ctx)? {
        return Err(Refusal::new(
            "uncommitted-work",
            "save the local tracked changes first",
            look,
        ));
    }
    autostash::restore_pin(ctx, item, name)?;
    report.writes = vec!["index", "worktree"];
    report.text.push_str(&format!(
        "restored staged and unstaged edits; kept {name}\n"
    ));
    report.next(
        format!("stw edits drop {name}"),
        "remove the saved copy after checking the files",
    );
    Ok(report)
}

pub(super) fn pin_owner(ctx: &Ctx, id: &str, ws: &Path) -> Result<String> {
    if !standalone(id) || ws.canonicalize()? == ctx.main.canonicalize()? {
        return Ok(id.to_owned());
    }
    let admin = ctx
        .admin_dir(ws)
        .ok_or_else(|| Refusal::failed("unknown checkout"))?;
    let key = admin
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| Refusal::failed("unknown checkout id"))?;
    Ok(format!("{id}-{}", linked_key(key)))
}
