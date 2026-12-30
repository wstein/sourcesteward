//! Wake one local recipient. Store access projects only ids and send times.
//! Neither repository contents nor the outcome of an adapter can grant approval.
mod adapter;
mod state;
use crate::watch::{lock, statedir};
use adapter::{Adapter, Delivery};
use state::State;
use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use stw_model::{
    message::{Wake, Wakes},
    Envelope, Outcome, Repo,
};

#[derive(clap::Args)]
pub(crate) struct Args {
    /// Recipient of the fixed user command [default: STW_ACTOR or STW_AGENT]
    #[arg(long = "as", visible_alias = "recipient", value_name = "AGENT")]
    pub agent: Option<String>,
    /// Minimum age of the oldest new unread message in minutes
    #[arg(long, default_value_t = 5.)]
    minutes: f64,
    /// Minutes after the first call before a single repeat
    #[arg(long, default_value_t = 30.)]
    again_minutes: f64,
    /// Seconds between polls
    #[arg(long, default_value_t = 30.)]
    interval: f64,
    /// Maximum calls, including failed attempts, in a rolling hour
    #[arg(long, default_value_t = 4)]
    max_per_hour: usize,
    /// Check once and exit
    #[arg(long)]
    once: bool,
    /// Report one decision without running a program or writing state
    #[arg(long)]
    dry_run: bool,
}

type Inbox = (
    BTreeMap<String, i64>,
    BTreeMap<String, BTreeSet<String>>,
    BTreeSet<String>,
    bool,
    Option<Repo>,
);

fn envelope() -> Envelope<Wakes> {
    Envelope {
        schema_version: 5,
        command: "message wake".into(),
        outcome: Outcome::Ok,
        data: None,
        writes: vec![],
        operation: None,
        next: vec![],
        notices: vec![],
        error: None,
    }
}

fn emit(json: bool, report: &Envelope<Wakes>) -> u8 {
    if json {
        crate::output::print_report(report);
    } else {
        if let Some(data) = &report.data {
            let row = &data.items[0];
            println!(
                "{}: {} ({} unread, {} new, {} repeated)",
                row.recipient, row.action, row.unread, row.first, row.again
            );
        }
        if let Some(e) = &report.error {
            eprintln!("{}: {}", e.code, e.message);
        }
    }
    if report.error.is_none() {
        0
    } else if matches!(report.outcome, Outcome::Refused) {
        crate::error::exit::USAGE
    } else {
        crate::error::exit::FAILED
    }
}

fn problem(report: &mut Envelope<Wakes>, code: &str, message: &str) {
    report.error = Some(stw_model::Error {
        code: code.into(),
        message: message.into(),
        repo: None,
        next: vec![stw_model::Next {
            command: "stw message wake --help".into(),
            why: "Check the recipient, local stores and user adapter".into(),
        }],
    });
}
fn stop(json: bool, message: &str, failed: bool, writes: Vec<String>) -> u8 {
    let mut report = envelope();
    report.outcome = if failed {
        Outcome::Failed
    } else {
        Outcome::Refused
    };
    report.writes = writes;
    problem(
        &mut report,
        if failed {
            "wake-failed"
        } else {
            "wake-refused"
        },
        message,
    );
    emit(json, &report)
}

pub(crate) fn refuse(json: bool, message: &str) -> u8 {
    stop(json, message, false, Vec::new())
}

fn pass(
    opts: &Args,
    agent: &str,
    dir: &Path,
    adapter: &Adapter,
    scan: &mut impl FnMut() -> Inbox,
) -> Result<Envelope<Wakes>, (bool, String)> {
    // A preview never creates state, but it still must not read a tracked state file.
    adapter::outside(dir).map_err(|e| (false, e))?;
    if dir.exists() {
        adapter::outside(
            &dir.canonicalize()
                .map_err(|_| (true, "cannot resolve wake directory".to_string()))?,
        )
        .map_err(|e| (false, e))?;
    }
    for file in ["lock", "state.json"] {
        let path = dir.join(file);
        if path
            .symlink_metadata()
            .is_ok_and(|m| !m.is_file() || m.nlink() != 1)
        {
            return Err((true, "invalid wake state file".into()));
        }
    }
    let _guard = if opts.dry_run {
        None
    } else {
        statedir::ensure_state_dir(dir).map_err(|e| (true, e.to_string()))?;
        Some(
            lock::acquire(dir)
                .map_err(|_| (true, "wake state is busy or unavailable".to_string()))?,
        )
    };
    let mut state = State::load(dir).map_err(|e| (true, e))?;
    let (found, stores, scanned, complete, root) = scan();
    let repo = root.ok_or_else(|| {
        (
            true,
            "cannot open a selected message repository".to_string(),
        )
    })?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| (true, "invalid local clock".to_string()))?
        .as_secs_f64();
    let (changed, pruned) = state.reconcile(&stores, &scanned);
    let batch = state.plan(&found, now, opts);
    let mut report = envelope();
    let mut action = batch.action;
    if opts.dry_run {
        report.outcome = Outcome::Planned;
    } else if action == "planned" {
        let previous = state.clone();
        state.reserve(&batch, &stores, now);
        state.save(dir).map_err(|e| (true, e))?;
        report.writes.push("file".into());
        report.writes.push("process".into());
        report.outcome = Outcome::Done;
        action = match adapter.call() {
            Delivery::Sent => "called",
            Delivery::Unknown => {
                problem(
                    &mut report,
                    "wake-unknown",
                    "adapter timed out or its result was lost; reservation retained",
                );
                "unknown"
            }
            Delivery::Failed => {
                let why = if previous.failed(dir, now).is_ok() {
                    "wake command failed; the attempt counts toward the limit"
                } else {
                    "wake command failed and its reservation could not be released"
                };
                problem(&mut report, "wake-failed", why);
                "failed"
            }
        };
    }
    if !opts.dry_run && batch.action != "planned" && changed && (batch.action != "capped" || pruned)
    {
        state.save(dir).map_err(|e| (true, e))?;
        report.writes.push("file".into());
    }
    if !complete && report.error.is_none() {
        problem(
            &mut report,
            "wake-incomplete",
            "some local message stores could not be read",
        );
    }
    if report.error.is_some() {
        report.outcome = Outcome::Failed;
    }
    report.data = Some(Wakes {
        items: vec![Wake {
            repo,
            dry_run: opts.dry_run,
            changes: vec![],
            recipient: agent.to_string(),
            action: action.into(),
            unread: found.len() as u64,
            first: batch.first.len() as u64,
            again: batch.again.len() as u64,
        }],
    });
    Ok(report)
}

pub(crate) fn run(opts: Args, agent: &str, json: bool, mut scan: impl FnMut() -> Inbox) -> u8 {
    if ![opts.minutes, opts.again_minutes, opts.interval]
        .iter()
        .all(|n| n.is_finite() && *n >= 0.0 && *n <= 1e9)
        || opts.interval < 0.001
    {
        return refuse(
            json,
            "use nonnegative finite minutes and a positive interval of at least 0.001 seconds",
        );
    }
    let once = opts.once || opts.dry_run;
    if json && !once {
        return refuse(json, "use --once or --dry-run with --json");
    }
    let dir = match adapter::home("XDG_STATE_HOME", ".local/state") {
        Ok(d) => d.join("stw-wake").join(agent),
        Err(e) => return refuse(json, &e),
    };
    if !once && crate::signals::arm_watch_stop().is_err() {
        return stop(json, "cannot install wake stop handler", true, Vec::new());
    }
    let mut writes = Vec::new();
    loop {
        let adapter = match Adapter::load(agent) {
            Ok(a) => a,
            Err(e) => return stop(json, &e, !writes.is_empty(), writes),
        };
        let code = match pass(&opts, agent, &dir, &adapter, &mut scan) {
            Ok(report) => {
                for write in &report.writes {
                    if !writes.contains(write) {
                        writes.push(write.clone());
                    }
                }
                emit(json, &report)
            }
            Err((failed, e)) => return stop(json, &e, failed || !writes.is_empty(), writes),
        };
        if once {
            return code;
        }
        let until = std::time::Instant::now() + Duration::from_secs_f64(opts.interval);
        while !crate::signals::watch_stopped() {
            let delay = until.saturating_duration_since(std::time::Instant::now());
            if delay.is_zero() {
                break;
            }
            std::thread::sleep(delay.min(Duration::from_millis(250)));
        }
        if crate::signals::watch_stopped() {
            return 0;
        }
    }
}
