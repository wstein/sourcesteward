//! CLI arguments, help and handlers for tidy.
use super::*;

#[derive(Subcommand)]
pub(super) enum TidyCommand {
    /// Which local branches and worktree registrations can be cleaned up (read-only, deletes nothing)
    #[command(after_help = EXIT_CODES)]
    Plan(TidyArgs),
    /// Carry out the plan: delete the local branches it marks `delete`, manifest first; undo with `restore`
    #[command(after_help = EXIT_CODES)]
    Apply(ApplyArgs),
    /// Re-create branches deleted by `apply` from the manifest (never overwrites)
    #[command(after_help = EXIT_CODES)]
    Restore(RestoreArgs),
    /// List the stored manifests (the journals of `apply`), newest first, with the number of branches each recorded and
    /// how many `restore` could create now (read-only)
    #[command(after_help = EXIT_CODES)]
    History(HistoryArgs),
}

#[derive(Args)]
pub(super) struct TidyArgs {
    #[command(flatten)]
    pub(super) common: Common,
    /// Also list the branches that are kept
    #[arg(long)]
    pub(super) all: bool,
    /// Backup branches (r9-*, r10-*, pre-restack*, archive/*, backup/*) whose tip commit is at least N days old are `delete`
    #[arg(long, value_name = "N", default_value_t = tidy::DEFAULT_BACKUP_DAYS)]
    pub(super) backup_days: u64,
    /// A branch whose commits without an equal patch on the base all have a patch at least this similar (percent, 1 to 100)
    /// is `review` with the proof `similar-patches` (never `delete`)
    #[arg(long, value_name = "PCT", default_value_t = tidy_similarity::HIGH_PCT as u8,
          value_parser = clap::value_parser!(u8).range(1..=100), conflicts_with = "no_similarity")]
    pub(super) similarity: u8,
    /// Lower threshold in percent (1 to 100, not above --similarity): between the two the class is `modified`, below `partial`
    #[arg(long, value_name = "PCT", default_value_t = tidy_similarity::LOW_PCT as u8,
          value_parser = clap::value_parser!(u8).range(1..=100), conflicts_with = "no_similarity")]
    pub(super) similarity_low: u8,
    /// Do not compare commits by similarity (the plan is as without that stage; saves the time of the comparison)
    #[arg(long)]
    pub(super) no_similarity: bool,
    /// Do not map the commits of a branch to the base by author, time and subject (no `rebase-identity`, no `landed via`
    /// from the commits; no pull request commit reads)
    #[arg(long)]
    pub(super) no_rebase_evidence: bool,
    /// Under each branch of the text plan: the evidence that led to the decision, or the evidence that is missing
    /// (read-only; the decision and the JSON are the same, which already holds the data)
    #[arg(long)]
    pub(super) explain: bool,
}

#[derive(Args)]
pub(super) struct ApplyArgs {
    #[command(flatten)]
    pub(super) common: Common,
    /// Act on this `stw tidy plan --json` output (each entry is verified again first) [default: a fresh plan]
    #[arg(value_name = "FILE")]
    pub(super) plan: Option<PathBuf>,
    /// Compatibility with earlier versions, which accepted only --plan FILE.
    #[arg(
        long = "plan",
        value_name = "FILE",
        hide = true,
        conflicts_with = "plan"
    )]
    pub(super) legacy_plan: Option<PathBuf>,
    /// Where the manifest goes [default: the user's data directory, stw/manifests]
    #[arg(long, value_name = "DIR")]
    pub(super) manifest_dir: Option<PathBuf>,
    /// Backup branches whose tip commit is at least N days old are `delete`
    #[arg(long, value_name = "N", default_value_t = tidy::DEFAULT_BACKUP_DAYS)]
    pub(super) backup_days: u64,
}

#[derive(Args)]
pub(super) struct RestoreArgs {
    /// Print one JSON object instead of text
    #[arg(long)]
    pub(super) json: bool,
    /// Run ID printed by `apply` [default: the newest run]
    #[arg(long, value_name = "ID")]
    pub(super) run: Option<String>,
    /// Only this branch
    #[arg(long, value_name = "NAME")]
    pub(super) branch: Option<String>,
    /// Where the manifests are [default: the user's data directory, stw/manifests]
    #[arg(long, value_name = "DIR")]
    pub(super) manifest_dir: Option<PathBuf>,
}

#[derive(Args)]
pub(super) struct HistoryArgs {
    /// Print one JSON object instead of text
    #[arg(long)]
    pub(super) json: bool,
    /// Most journals listed, 1 to 1024
    #[arg(long, value_name = "N", default_value_t = tidy_history::DEFAULT_LIMIT as u16,
          value_parser = clap::value_parser!(u16).range(1..=tidy_history::MAX_LIMIT as i64))]
    pub(super) limit: u16,
    /// Where the manifests are [default: the user's data directory, stw/manifests]
    #[arg(long, value_name = "DIR")]
    pub(super) manifest_dir: Option<PathBuf>,
}

pub(super) fn run_apply(a: ApplyArgs) -> Result<u8> {
    let ws = workspace(&a.common, None)?;
    let dir = manifest_dir(a.manifest_dir.clone())?;
    let wanted = match a.plan.as_ref().or(a.legacy_plan.as_ref()) {
        Some(f) => Some(tidy_apply::read_plan_file(f)?),
        None => None,
    };
    let now = tidy::now_secs();
    let popts = tidy::PlanOpts {
        backup_days: a.backup_days,
        now,
        similarity: None,
        rebase: false,
    };
    let aopts = tidy_apply::ApplyOpts {
        manifest_dir: dir,
        run_id: tidy_apply::new_run_id(),
        now,
    };
    let plans = repo::for_each(&ws.repos, |r| {
        tidy::plan_repo(r, ws.github.client(), a.common.offline, &popts)
    });
    let mut list = Vec::new();
    for (r, plan) in ws.repos.iter().zip(&plans) {
        let w: Option<&[tidy_apply::Planned]> = match &wanted {
            None => None,
            Some(all) => Some(
                all.iter()
                    .find(|(p, _)| same_path(p, &r.path))
                    .map(|(_, l)| l.as_slice())
                    .unwrap_or(&[]),
            ),
        };
        list.push(tidy_apply::apply_repo(r, plan, w, &aopts));
    }
    if let Some(all) = &wanted {
        for (p, _) in all {
            if !ws.repos.iter().any(|r| same_path(p, &r.path)) {
                list.push(tidy_apply::ApplyRepo {
                    name: p.clone(),
                    path: p.clone(),
                    error: Some("the plan names a repository that is not in this workspace".into()),
                    ..Default::default()
                });
            }
        }
    }
    if a.common.json {
        let mut v = tidy_apply::apply_to_json(&ws.root, &aopts.run_id, &list);
        if let Value::Object(m) = &mut v {
            m.insert("rejected_paths".into(), rejected_json(&ws.rejected));
        }
        print_json(&v);
    } else {
        print!("{}", tidy_apply::apply_render_human(&aopts.run_id, &list));
        print_notices(&ws.rejected);
    }
    Ok(if list.iter().any(|r| r.failed()) {
        exit::FAILED
    } else {
        exit::OK
    })
}
