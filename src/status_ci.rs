//! The `ci-main` source of `stw status`: the CI state of the head of the default branch of a repository with a
//! GitHub origin. Port of the Go source `ci-main` (`statusremote.ReadCIMain`): read the default branch and its head,
//! read the check runs and the commit statuses of that head and give the one class `none`, `pending`, `green` or
//! `red` (the classification of `stw ready-check`, `ready_check::check_class`, no second rule).
//!
//! New against Go: a token without the permission for check runs (fine-grained tokens have no `Checks`) gets 403 on
//! `check-runs`. Then the runs of Actions workflows of the head (`actions/runs?head_sha=`, `Actions: read`) stand in
//! for the check runs: per workflow and event the newest run counts. Which way was taken is `source`; the choice is
//! made by the answer of GitHub only, never by the kind of the token. When both are refused the read is `forbidden`.
//! The runs of the head then make the class stricter as in `stw ci` (`with_runs`): one request more when check runs were
//! read. A run list that was not read completely is no class at all. A token that may read the check runs but not the
//! Actions runs still learns `red` or `pending`; `none` and `green` become `unknown` with the cause.
//! Read-only (GET), bounded by the `Budget` of the list reads.
use crate::error::{Class, Error};
use std::collections::BTreeMap;

use crate::github::reads::{Budget, CheckRun, Denial, ListUse, Read, WorkflowRun};
use crate::github::Client;
use crate::ready_check::check_class;

/// Where the runs of the class came from.
pub const VIA_CHECK_RUNS: &str = "check-runs";
pub const VIA_ACTIONS_RUNS: &str = "actions-runs";

/// What `stw status` says about both rights when no way to read the CI was left.
pub const NEEDS_RIGHTS: &str =
    "forbidden: the token can read neither check runs nor Actions runs; it needs Checks: Read (classic token: scope repo) or Actions: Read";

/// The CI of the head of the default branch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CiMain {
    pub branch: String,
    /// The full commit id of the head.
    pub head: String,
    /// `none` (no check, no run, no status), `pending`, `green`, `red`, or `unknown` with a `reason`.
    pub class: &'static str,
    /// `check-runs` or `actions-runs`.
    pub source: &'static str,
    /// Why the class is `unknown`, else None.
    pub reason: Option<String>,
}

impl CiMain {
    /// `via check runs` or `via Actions runs`, for the text.
    pub fn via_text(&self) -> &'static str {
        if self.source == VIA_ACTIONS_RUNS {
            "via Actions runs"
        } else {
            "via check runs"
        }
    }
}

/// A list that was read completely, else why it is not usable. A denial is the second half of the `Err`.
fn whole<T>(what: &str, r: Read<T>) -> Result<Vec<T>, Gap> {
    match r {
        Read::Observed(o) if o.incomplete.is_none() => Ok(o.items),
        Read::Observed(o) => Err(Gap::Other(Error::github(format!(
            "{what} read incompletely ({})",
            o.incomplete.unwrap_or_default()
        )))),
        Read::Denied {
            kind: Denial::Forbidden,
            ..
        } => Err(Gap::Forbidden),
        Read::Denied { kind, message, .. } => {
            Err(Gap::Other(Error::github_class(kind.class(), message)))
        }
        Read::NotFound => Err(Gap::Other(Error::github(format!("{what}: not found")))),
        Read::Failed(m) => Err(Gap::Other(Error::github(m))),
    }
}

/// Why a list is missing: the token may not read it (the one case that has a fallback) or something else.
enum Gap {
    Forbidden,
    Other(Error),
}

/// The newest run of every workflow and event of `sha`, as the check runs the classification takes. Runs of another
/// commit are ignored. Newest: `created_at`, then `run_attempt`, then `id`.
pub fn latest_runs(runs: &[WorkflowRun], sha: &str) -> Vec<CheckRun> {
    let mut newest: BTreeMap<(u64, &str), &WorkflowRun> = BTreeMap::new();
    for r in runs.iter().filter(|r| r.head_sha.as_deref() == Some(sha)) {
        let key = (r.workflow_id, r.event.as_str());
        let rank = |r: &WorkflowRun| (r.created_at.clone(), r.run_attempt, r.id);
        if newest.get(&key).is_none_or(|old| rank(r) > rank(old)) {
            newest.insert(key, r);
        }
    }
    newest.into_values().map(as_check).collect()
}

/// A workflow run as the check run the classification takes.
fn as_check(r: &WorkflowRun) -> CheckRun {
    CheckRun {
        id: r.id,
        name: format!("{} ({})", r.name, r.event),
        status: r.status.clone(),
        conclusion: r.conclusion.clone(),
        head_sha: r.head_sha.clone(),
        app: None,
        started_at: None,
        completed_at: None,
    }
}

/// Whether a run of a commit counts for `branch`: runs of pull request events and runs of another branch or a tag are
/// left out. A run that names no branch counts.
pub(crate) fn counts(run: &WorkflowRun, branch: &str) -> bool {
    !run.event.starts_with("pull_request")
        && run.head_branch.as_deref().is_none_or(|of| of == branch)
}

/// The runs that decide about one commit: of every workflow and event the run whose current attempt started last, and
/// every other run that is not completed. Sorted by name, event and id.
pub(crate) fn current_runs<'a>(of: &[&'a WorkflowRun]) -> Vec<&'a WorkflowRun> {
    let mut newest: BTreeMap<(u64, &str), &'a WorkflowRun> = BTreeMap::new();
    for &r in of {
        let rank = |r: &WorkflowRun| (r.run_started_at.clone(), r.run_attempt, r.id);
        let pair = (r.workflow_id, r.event.as_str());
        if newest.get(&pair).is_none_or(|held| rank(r) > rank(held)) {
            newest.insert(pair, r);
        }
    }
    let mut current: Vec<_> = newest.into_values().collect();
    let others: Vec<_> = of
        .iter()
        .copied()
        .filter(|r| r.status != "completed" && !current.iter().any(|n| n.id == r.id))
        .collect();
    current.extend(others);
    current.sort_by(|a, b| (&a.name, &a.event, a.id).cmp(&(&b.name, &b.event, b.id)));
    current
}

/// The stricter of a class from check runs and statuses and the class of the listed runs of the same commit: `red`
/// before `pending` before `green` before `none`. Check runs alone miss a job that does not exist yet and a workflow
/// that failed without a job. A commit is not `green` beside a completed run whose result is not `success`, `skipped`
/// or `neutral` (`stale`, an unknown one): that is an error. The one rule of `stw ci` and `stw status` (`ci_main`).
pub(crate) fn with_runs(
    class: &'static str,
    runs: &[&WorkflowRun],
) -> Result<&'static str, String> {
    let checks: Vec<CheckRun> = runs.iter().map(|r| as_check(r)).collect();
    let of_runs = check_class(&checks, &[])?;
    let rank = |c: &str| {
        ["none", "green", "pending", "red"]
            .iter()
            .position(|x| *x == c)
    };
    let class = if rank(of_runs) > rank(class) {
        of_runs
    } else {
        class
    };
    let odd = runs.iter().find(|r| {
        r.status == "completed"
            && !matches!(
                r.conclusion.as_deref(),
                Some("success" | "skipped" | "neutral")
            )
    });
    match odd {
        Some(r) if matches!(class, "none" | "green") => Err(format!(
            "a run ended with the result {}",
            r.conclusion.as_deref().unwrap_or_default()
        )),
        _ => Ok(class),
    }
}

/// Read the CI of the default branch of `slug`. The `Err` is the cause for the notice, already cut to one line.
pub fn read_ci_main(c: &Client, slug: &str) -> Result<CiMain, String> {
    let (branch, head) = c.default_branch_head(slug).map_err(|e| e.to_string())?;
    let (class, source, listed) = read_class(c, slug, &head).map_err(|e| e.to_string())?;
    let listed = match listed {
        Some(runs) => Some(runs),
        None => {
            let actions = c
                .workflow_runs(slug, &head, &Budget::default())
                .map_err(|e| e.to_string())?;
            match whole("Actions runs", actions) {
                Ok(runs) => Some(runs),
                Err(Gap::Forbidden) => None,
                Err(Gap::Other(m)) => return Err(m.to_string()),
            }
        }
    };
    let (class, reason) = match listed {
        Some(runs) => {
            let of: Vec<&WorkflowRun> = runs
                .iter()
                .filter(|r| r.head_sha.as_deref() == Some(head.as_str()) && counts(r, &branch))
                .collect();
            (with_runs(class, &current_runs(&of))?, None)
        }
        // the runs can only make a class stricter, so `red` and `pending` hold without them
        None if matches!(class, "red" | "pending") => (class, None),
        None => (
            "unknown",
            Some("forbidden: the token cannot read Actions runs; it needs Actions: Read".into()),
        ),
    };
    Ok(CiMain {
        branch,
        head,
        class,
        source,
        reason,
    })
}

/// The class of one commit and the way it was read (check runs, or Actions runs after a 403, and the commit statuses):
/// the one read of `stw status` (the head of the default branch) and `stw ci` (every tested commit). The third value is
/// the Actions runs of the commit when they had to be read.
pub(crate) fn read_class(
    c: &Client,
    slug: &str,
    sha: &str,
) -> Result<(&'static str, &'static str, Option<Vec<WorkflowRun>>), Error> {
    let mut listed = None;
    let budget = Budget::default();
    let direct = c.check_runs_for(slug, sha, &budget, ListUse::RequireComplete)?;
    let (runs, source) = match whole("check runs", direct) {
        Ok(runs) => (runs, VIA_CHECK_RUNS),
        Err(Gap::Other(m)) => return Err(m),
        Err(Gap::Forbidden) => {
            let actions = c.workflow_runs_for(slug, sha, &budget, ListUse::RequireComplete)?;
            match whole("Actions runs", actions) {
                Ok(runs) => {
                    let latest = latest_runs(&runs, sha);
                    listed = Some(runs);
                    (latest, VIA_ACTIONS_RUNS)
                }
                Err(Gap::Forbidden) => {
                    return Err(Error::github_class(Class::Forbidden, NEEDS_RIGHTS))
                }
                Err(Gap::Other(m)) => return Err(m),
            }
        }
    };
    let statuses = c.commit_statuses_for(slug, sha, &budget, ListUse::RequireComplete)?;
    let statuses = match whole("commit statuses", statuses) {
        Ok(s) => s,
        Err(Gap::Forbidden) => {
            return Err(Error::github_class(
                Class::Forbidden,
                "forbidden: the token cannot read commit statuses",
            ))
        }
        Err(Gap::Other(m)) => return Err(m),
    };
    Ok((
        check_class(&runs, &statuses).map_err(Error::github)?,
        source,
        listed,
    ))
}
