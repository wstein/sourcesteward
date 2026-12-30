//! CLI arguments, help and handlers for sync.
use super::*;

#[derive(Subcommand)]
pub(super) enum SyncCommand {
    /// Move the branches of a sync run back to the tips they had before it: only where a branch still stands on the tip
    /// the run left (else `changed-since`, nothing touched). Pruned refs, stash reapplies and submodule moves stay
    #[command(after_help = EXIT_CODES)]
    Restore(SyncRestoreArgs),
}

#[derive(Args)]
pub(super) struct SyncRestoreArgs {
    /// Workspace root (same as --root)
    #[arg(value_name = "PATH")]
    pub(super) path: Option<PathBuf>,
    /// Run ID printed by `sync` [default: the highest run ID found in the workspace]
    #[arg(long, value_name = "ID")]
    pub(super) run: Option<String>,
    /// Print one JSON object instead of text
    #[arg(long)]
    pub(super) json: bool,
    /// Workspace root [default: repository or superproject of the current directory, else $STW_ROOT]
    #[arg(long, value_name = "PATH")]
    pub(super) root: Option<PathBuf>,
}

#[derive(Args)]
pub(super) struct SyncArgs {
    #[command(subcommand)]
    pub(super) sub: Option<SyncCommand>,
    #[command(flatten)]
    pub(super) common: Common,
    /// Fetch the remote-tracking refs of origin (not with --offline) and print what a run would do; change nothing else
    /// (alias: --dry-run)
    #[arg(long, conflicts_with = "apply", overrides_with = "plan")]
    pub(super) plan: bool,
    /// Alias of --plan
    #[arg(long, conflicts_with = "apply", overrides_with = "dry_run")]
    pub(super) dry_run: bool,
    /// Accepted and ignored: sync runs by default (kept so that earlier calls still work); not in the help
    #[arg(long, hide = true)]
    pub(super) apply: bool,
    /// Fetch with --prune: delete remote-tracking refs of origin (refs/remotes/origin/* only) that are gone there.
    /// Overrides fetch.prune. With --plan it prunes as a run does
    #[arg(long, conflicts_with = "no_prune")]
    pub(super) prune: bool,
    /// Fetch without pruning (overrides fetch.prune for a fetch by the installed git)
    #[arg(long)]
    pub(super) no_prune: bool,
    /// Rebase a diverged branch (ahead and behind its upstream) onto the fetched upstream, with the installed git: a
    /// conflict stops the rebase as git leaves it. Without --rebase a diverged branch is only reported.
    /// The Git configuration (pull.rebase, branch.<name>.rebase, rebase.autoStash, ...) is not followed
    #[arg(long)]
    pub(super) rebase: bool,
    /// Pin tracked edits and the index around a rebase and restore both if they apply cleanly
    #[arg(long, conflicts_with = "no_autostash")]
    pub(super) autostash: bool,
    /// Never stash (the default): --rebase refuses a repository with local changes of tracked files
    #[arg(long)]
    pub(super) no_autostash: bool,
    /// Also move each pinned (detached) submodule to the commit the superproject records when that is a
    /// fast-forward: git submodule sync and update --no-fetch --checkout; never a clone, init or extra fetch. An
    /// uninitialized submodule or a missing commit is reported as unreachable. --plan says what would move
    #[arg(long)]
    pub(super) submodules: bool,
    /// Also handle the agent-rules checkout (the submodule .agents of a whr workspace): fetch it and
    /// fast-forward HEAD to origin's default branch; with --plan it fetches origin and only reports. Refuses only to protect local
    /// changes or local commits. Never runs install.sh
    #[arg(long)]
    pub(super) rules: bool,
    /// agent-rules checkout [default: <workspace>/.agents]
    #[arg(long, value_name = "PATH")]
    pub(super) rules_path: Option<PathBuf>,
    /// With --rules: accepted `Name <email>` (repeatable). Not enforced. An author or committer other than the
    /// configured git identity is listed and does not refuse the update. Committer enforcement is deferred
    #[arg(long = "owner-identity", value_name = "NAME <EMAIL>")]
    pub(super) owner_identity: Vec<String>,
    /// With --rules: accepted `Name <email>` (repeatable). Not enforced. Committer enforcement is deferred
    #[arg(long = "allowed-committer", value_name = "NAME <EMAIL>")]
    pub(super) allowed_committer: Vec<String>,
}

/// `stw sync restore`: any sync option given with it is a usage error (nothing is done).
pub(super) fn run_sync_restore(
    r: SyncRestoreArgs,
    common: &Common,
    sync_flags: [(&str, bool); 13],
) -> Result<u8> {
    let given = sync_flags
        .iter()
        .find(|(_, on)| *on)
        .map(|(n, _)| *n)
        .or(common.offline.then_some("--offline"))
        .or((!common.repos.is_empty()).then_some("--repo"));
    if let Some(name) = given {
        return Err(Error::usage(format!(
            "{name} does not apply to stw sync restore"
        )));
    }
    if let Some(id) = &r.run {
        if git_runner::RunId::parse(id).is_none() {
            return Err(Error::usage(
                "--run needs a run ID as printed by stw sync (YYYYMMDDTHHMMSS[uuuuuu]Z-xxxxxxxx)",
            ));
        }
    }
    let roots = [r.path.clone(), r.root.clone(), common.root.clone()];
    if roots.iter().flatten().count() > 1 {
        return Err(Error::usage(
            "name the workspace once: PATH or --root, not both",
        ));
    }
    let json = r.json || common.json;
    let c = Common {
        json,
        offline: true,
        root: roots.into_iter().flatten().next(),
        repos: Vec::new(),
    };
    let ws = workspace(&c, None)?;
    let result = sync::restore::restore(&ws.repos, r.run.as_deref());
    let no_run = result
        .error
        .as_ref()
        .is_some_and(|(code, _)| *code == "sync-restore-no-run")
        && !result
            .repos
            .iter()
            .any(|repo| repo.result == sync::restore::FAILED);
    if json {
        print_json(&sync::restore::to_json(
            &ws.root,
            &result,
            rejected_json(&ws.rejected),
        ));
    } else if let Some((code, message)) = &result.error {
        let message = format!("sync: {code}: {message}");
        return Err(if no_run {
            Error::usage(message)
        } else {
            Error::repository(message)
        });
    } else {
        print!("{}", sync::restore::render_human(&result));
        for n in rejected_notices(&ws.rejected) {
            println!("({n})");
        }
    }
    Ok(if no_run {
        exit::USAGE
    } else if result.failed() {
        exit::FAILED
    } else {
        exit::OK
    })
}
