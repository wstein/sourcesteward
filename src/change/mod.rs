//! `stw change`: a change instead of a branch as the unit of work (D-20261213-01). Stage 1 of the port of
//! `spikes/stw/change`: `start`, `save`, the overview, `list` and `show`; stage 2: `land`, `publish`,
//! `abandon` and `reopen`. Names and output follow the accepted command line design (D-20261214-09).
mod absorb;
pub(crate) mod claim;
mod close;
mod edges;
mod id;
mod label;
mod land;
pub(crate) mod local_review;
mod lookup;
mod proof;
mod publish;
mod repair;
mod store;
mod trailer;
mod trash;

use std::fmt::Write as _;
use std::fs;
use std::path::PathBuf;

use clap::{Args, Subcommand};
use gix::ObjectId;
use serde_json::{json, Map, Value};

use crate::error::exit;
use crate::git_runner::{self, Hex40, Op, WorktreeOp};
use crate::output::{p2s, print_json, short};
use store::{Change, Ctx, Worktree, CLOSED, LIVE};

pub(crate) use claim::{run as run_claim, ClaimArgs};

const NAME_LIMIT: usize = 120;
const REASON_LIMIT: usize = 240;

pub(crate) const HELP: &str = "\
A change is an id, a base, a current head, its predecessors and a status, kept below refs/stw/changes/.
It works in a detached worktree in .worktrees/, so no branch is blocked and none is created.
`land` closes a change whose work the target has (ancestor, patch ids or the changed paths), else it
moves the local target to it, fast-forward only, after a rebase when the target moved on; a conflict
changes nothing: run `save` before a rebase by hand that may conflict. It never pushes. `publish` pushes
one work head to an explicitly named remote branch (--branch NAME) and creates no local branch;
refs/stw/ stays local. Opening the pull request is left to you. Neither runs a git
hook: a pre-push hook does not stop `publish`, and no merge or checkout hook runs on `land`. `abandon` closes a change without landing it; `--reason TEXT` records why (`show` prints it). `show` takes a commit hash as well as an id:
it names the change that lists the commit (an earlier commit, too, so an old hash leads to the current head); a
trailer `Stw-Id: ID` in the last paragraph of the message names a change for a commit that no record lists.
Use `commit` to author commits with that trailer and `check --base SHA` to verify the exact review range.
Use `label ID add|rm|list` for local categories; `list --label LABEL` filters Changes.
`absorb` (in the worktree of a change) folds the staged hunks into the commits of that change only: the stack is its base up to the
worktree HEAD, a hunk of an older commit is skipped as `outside-change`, there is no --base and no --max-stack; a plan by default,
`--apply --plan-sum SUM` folds it. It moves the detached HEAD and leaves the record alone: run `save` afterwards.
`reopen` is the way back of
`abandon` and `land`; a target that `land` moved stays where it is. A closed change is kept below
refs/stw/recovery/ with its expiry date (nothing deletes it yet). Closing moves the whole worktree, ignored
files included, to .worktrees/.trash/<id>-<UTC date> with `git worktree move`; nothing is copied or deleted,
and `reopen` moves it back. `purge` shows which trash entries are older than 30 days (abandoned) or 3 days
(landed; --older-than Nd replaces both) or beyond 2 GiB in all (--max-size, oldest first);
`purge --apply --plan-sum SUM` deletes them.

Exit codes:
  0  done, also when there was nothing to do; a --dry-run that would go through
  1  refused or failed; the output names a code and the next command
  2  wrong call or no repository; nothing was done
  130  interrupted

--json prints one JSON object with \"schema_version\", \"command\", \"outcome\", \"writes\" and \"next\".";

#[derive(Args)]
pub(crate) struct ChangeArgs {
    #[command(subcommand)]
    command: Option<ChangeCommand>,
    /// Also list closed changes
    #[arg(long)]
    all: bool,
    #[command(flatten)]
    place: Place,
}

/// Which repository, and the output form.
#[derive(Args)]
struct Place {
    /// Print one JSON object instead of text
    #[arg(long, global = true)]
    json: bool,
    /// Run as if stw had been started in PATH
    #[arg(short = 'C', value_name = "PATH", global = true)]
    directory: Option<PathBuf>,
    /// Repository of the workspace (name as printed by stw) [default: that of the current directory]
    #[arg(long, value_name = "NAME", global = true)]
    repo: Option<String>,
    /// Workspace root [default: repository or superproject of the current directory, else $STW_ROOT]
    #[arg(long, value_name = "PATH", global = true)]
    root: Option<PathBuf>,
}

#[derive(Subcommand)]
enum ChangeCommand {
    /// Changes the repository: a new change and its detached worktree in .worktrees/
    Start {
        /// What the change is for (required, not blank)
        #[arg(long, value_name = "TEXT")]
        name: Option<String>,
        /// Where the change starts [default: HEAD]
        #[arg(long, value_name = "REV")]
        base: Option<String>,
        /// Show what would happen and write nothing
        #[arg(long)]
        dry_run: bool,
    },
    /// Changes a change: record the head of its worktree (commit, amend, rebase, rewrite); a pure rebase carries the CLEAR
    Save {
        /// Change id or a unique prefix of at least 4 characters [default: that of the current worktree]
        id: Option<String>,
        /// Refuse unless the recorded head is this full commit id
        #[arg(long, value_name = "SHA")]
        expect_head: Option<String>,
        /// Also record this commit as the base (after a rebase with conflicts); the commits from REV to the head must all be the change's own
        #[arg(long, value_name = "REV")]
        base: Option<String>,
        /// Show what would be recorded and write nothing
        #[arg(long)]
        dry_run: bool,
    },
    /// Changes a change: judge the stored edges again and mark those that replaced their old head
    Repair {
        /// Change id or a unique prefix of at least 4 characters [default: that of the current worktree]
        id: Option<String>,
        /// Show what would be recorded and write nothing
        #[arg(long)]
        dry_run: bool,
    },
    /// Changes the worktree: commit staged files with the Change's Stw-Id trailer
    Commit {
        /// Change id or unique prefix [default: that of the current worktree]
        id: Option<String>,
        /// Commit message (subject and optional body)
        #[arg(short, long, value_name = "TEXT")]
        message: String,
        /// Replace the current commit, which must already carry this Change's trailer
        #[arg(long)]
        amend: bool,
    },
    /// Changes the worktree: fold the staged changes into the commits of this change (a plan; --apply folds)
    Absorb {
        /// The plan is the default; accepted so that `--apply --plan-sum SUM` reads the same way
        #[arg(long)]
        plan: bool,
        /// Fold the staged changes of the plan. Requires `--plan-sum`. Writes a backup ref first.
        #[arg(long)]
        apply: bool,
        /// SHA-256 `plan_sum` of the plan this fold must match
        #[arg(long, value_name = "SUM", requires = "apply")]
        plan_sum: Option<String>,
        /// A hunk whose lines come from several commits goes to the newest of them instead of being skipped as ambiguous
        #[arg(long)]
        ambiguous_newest: bool,
        /// Print the human list (the default)
        #[arg(long, conflicts_with = "json")]
        human: bool,
    },
    /// Reads the worktree: verify Change trailers above an exact base and print the review head
    Check {
        /// Change id or unique prefix [default: that of the current worktree]
        id: Option<String>,
        /// Full commit id of the excluded base
        #[arg(long, value_name = "SHA")]
        base: String,
    },
    /// Reads the open changes (the same as `stw change`)
    List {
        /// Also list closed changes
        #[arg(long)]
        all: bool,
        /// Require this local label (repeatable, all values must match)
        #[arg(long = "label", value_name = "LABEL")]
        labels: Vec<String>,
    },
    /// Rebase and save a Change for review without moving the target; a pure rebase carries the CLEAR
    Prepare {
        /// Change id or a unique prefix of at least 4 characters
        id: String,
        /// Full target branch ref
        #[arg(long, value_name = "REF")]
        into: String,
        /// Exact saved Change head
        #[arg(long, value_name = "SHA")]
        expect_head: String,
        /// Exact current target commit
        #[arg(long, value_name = "SHA")]
        expect_target: String,
    },
    /// Changes the repository: move the target to the work of a change (fast-forward only) and close it
    Land {
        /// Change id or a unique prefix of at least 4 characters
        id: String,
        /// Target branch or full ref [default: main, else master]; a remote-tracking branch is only proved
        #[arg(long, value_name = "BRANCH")]
        into: Option<String>,
        /// Run this shell command in the worktree on the exact head before the move (repeatable)
        #[arg(long, value_name = "CMD")]
        check: Vec<String>,
        /// The reviewed head in full; refuses any other and never rebases; a head that the target has closes the change, older saved heads stay in refs/stw/recovery
        #[arg(long, value_name = "SHA")]
        expect_head: Option<String>,
        /// The target commit in full; requires --expect-head and --into with a full ref name
        #[arg(long, value_name = "SHA", requires_all = ["expect_head", "into"])]
        expect_target: Option<String>,
        /// Require an independent CLEAR for the exact leased landing range: direct, or carried by stw over a pure rebase
        #[arg(long, requires_all = ["expect_head", "expect_target"])]
        reviewed: bool,
        /// How long the closed change is kept
        #[arg(long, value_name = "N", default_value_t = close::DEFAULT_EXPIRY_DAYS)]
        expires_days: u64,
        /// Show what would happen and write nothing
        #[arg(long)]
        dry_run: bool,
    },
    /// Changes GitHub or another remote: push the saved head of an open or landed change with an independent CLEAR to a branch of it (no undo)
    Publish {
        /// Change id or a unique prefix of at least 4 characters
        id: String,
        /// Explicit branch name on the remote (required; refs/stw stays local)
        #[arg(long, value_name = "NAME")]
        branch: Option<String>,
        /// Remote [default: the one published last, else origin]
        #[arg(long, value_name = "NAME")]
        remote: Option<String>,
        /// Update the branch only while it is at this commit (40 lower-case hex digits; sets the lease)
        #[arg(long, value_name = "SHA")]
        expect: Option<String>,
        /// Show what would happen; write and send nothing
        #[arg(long)]
        dry_run: bool,
    },
    /// Reads or modifies repository-local Change labels
    Label {
        /// Change id or a unique prefix of at least 4 characters
        id: String,
        #[command(subcommand)]
        action: Option<label::Action>,
        /// Agent ID [default: STW_AGENT, then human at a terminal, else unknown]
        #[arg(long, alias = "as", global = true)]
        agent: Option<String>,
        /// Preview a label change without writing
        #[arg(long, global = true)]
        dry_run: bool,
    },
    /// Changes the repository: close a change without landing it and remove its worktree
    Abandon {
        /// Change id or a unique prefix of at least 4 characters
        id: String,
        /// How long the closed change is kept
        #[arg(long, value_name = "N", default_value_t = close::DEFAULT_EXPIRY_DAYS)]
        expires_days: u64,
        /// Why the change is given up (optional; at most 240 characters, no control character; blank means none)
        #[arg(long, value_name = "TEXT")]
        reason: Option<String>,
        /// Show what would happen and write nothing
        #[arg(long)]
        dry_run: bool,
    },
    /// Changes the repository: bring a closed change back into a worktree (the way back of abandon and land)
    Reopen {
        /// Change id or a unique prefix of at least 4 characters
        id: String,
        /// Make a clean worktree at the recorded head instead of the one in the trash (its ignored files are not restored)
        #[arg(long)]
        fresh: bool,
        /// Show what would happen and write nothing
        #[arg(long)]
        dry_run: bool,
    },
    /// Changes the repository: delete old or large entries of the trash of closed worktrees (a plan; --apply deletes)
    Purge {
        /// Delete entries closed at least this long ago, as days (30d); replaces the defaults of 30 days for an abandoned and 3 days for a landed Change (30 when the kind is unknown)
        #[arg(long, value_name = "Nd")]
        older_than: Option<String>,
        /// Then delete the oldest entries until the trash is at most this large (2GiB, 500MiB); kept entries count, a hard link once per link, a sparse file at its apparent size
        #[arg(long, value_name = "SIZE", default_value = trash::DEFAULT_MAX_SIZE)]
        max_size: String,
        /// Delete what the plan names; needs --plan-sum
        #[arg(long)]
        apply: bool,
        /// The plan_sum of the plan to apply
        #[arg(long, value_name = "SUM")]
        plan_sum: Option<String>,
    },
    /// Reads one change with its history, by its id or by one of its commits
    Show {
        /// Change id (or a unique prefix of at least 4 characters) or commit hash (full or abbreviated, at
        /// least 4 hex digits)
        #[arg(value_name = "ID_OR_HASH")]
        id: String,
    },
}

/// Why a command did not do it, with the next command.
struct Refusal {
    code: &'static str,
    message: String,
    next: String,
    exit: u8,
    failed: bool,
    /// What was written before the refusal.
    writes: Vec<&'static str>,
}

type Result<T> = std::result::Result<T, Refusal>;

impl Refusal {
    fn new(code: &'static str, message: impl Into<String>, next: impl Into<String>) -> Refusal {
        Refusal {
            code,
            message: message.into(),
            next: next.into(),
            exit: exit::FAILED,
            failed: false,
            writes: Vec::new(),
        }
    }

    fn usage(code: &'static str, message: impl Into<String>, next: impl Into<String>) -> Refusal {
        Refusal {
            exit: exit::USAGE,
            ..Refusal::new(code, message, next)
        }
    }

    fn interrupted() -> Refusal {
        Refusal {
            exit: exit::INTERRUPTED,
            ..Refusal::new(
                "interrupted",
                "interrupted; no commit is lost",
                "stw change",
            )
        }
    }

    fn failed(message: impl Into<String>) -> Refusal {
        Refusal {
            failed: true,
            ..Refusal::new("failed", message, "stw change")
        }
    }
}

impl<E: std::error::Error + Send + Sync + 'static> From<E> for Refusal {
    fn from(e: E) -> Refusal {
        Refusal::failed(e.to_string())
    }
}

impl From<crate::error::Error> for Refusal {
    fn from(e: crate::error::Error) -> Refusal {
        let mut out = Refusal::failed(e.to_string());
        if e.kind() == crate::error::Kind::Usage {
            out.code = "usage";
            out.exit = exit::USAGE;
        }
        out
    }
}

/// The result of a command that went through.
struct Report {
    outcome: &'static str,
    writes: Vec<&'static str>,
    next: Vec<(String, String)>,
    /// The fields of this command.
    fields: Map<String, Value>,
    text: String,
}

impl Report {
    fn new(outcome: &'static str) -> Report {
        Report {
            outcome,
            writes: Vec::new(),
            next: Vec::new(),
            fields: Map::new(),
            text: String::new(),
        }
    }

    fn field(&mut self, key: &str, value: Value) {
        self.fields.insert(key.to_string(), value);
    }

    fn next(&mut self, command: impl Into<String>, why: impl Into<String>) {
        self.next.push((command.into(), why.into()));
    }
}

fn document(command: &str, outcome: &str, writes: &[&str], next: &[(String, String)]) -> Value {
    json!({
        "schema_version": 3,
        "command": command,
        "outcome": outcome,
        "writes": writes,
        "operation": null,
        "undo": null,
        "next": next.iter().map(|(c, w)| json!({"command": c, "why": w})).collect::<Vec<_>>(),
    })
}

pub(crate) fn run(
    args: ChangeArgs,
    repository: impl FnOnce(Option<&std::path::Path>, &str) -> crate::error::Result<PathBuf>,
) -> u8 {
    let command = match &args.command {
        None => "change",
        Some(ChangeCommand::Start { .. }) => "change start",
        Some(ChangeCommand::Save { .. }) => "change save",
        Some(ChangeCommand::Absorb { .. }) => "change absorb",
        Some(ChangeCommand::Repair { .. }) => "change repair",
        Some(ChangeCommand::Commit { .. }) => "change commit",
        Some(ChangeCommand::Check { .. }) => "change check",
        Some(ChangeCommand::List { .. }) => "change list",
        Some(ChangeCommand::Label { .. }) => "change label",
        Some(ChangeCommand::Show { .. }) => "change show",
        Some(ChangeCommand::Abandon { .. }) => "change abandon",
        Some(ChangeCommand::Prepare { .. }) => "change prepare",
        Some(ChangeCommand::Land { .. }) => "change land",
        Some(ChangeCommand::Publish { .. }) => "change publish",
        Some(ChangeCommand::Reopen { .. }) => "change reopen",
        Some(ChangeCommand::Purge { .. }) => "change purge",
    };
    let json = args.place.json;
    render_report(command, json, execute(args, repository))
}

fn render_report(command: &str, json: bool, result: Result<Report>) -> u8 {
    match result {
        Ok(report) => {
            if json {
                let mut doc = document(command, report.outcome, &report.writes, &report.next);
                for (key, value) in report.fields {
                    doc[key] = value;
                }
                print_json(&doc);
            } else {
                let mut text = report.text;
                if !report.next.is_empty() {
                    text.push_str("\nnext\n");
                    for (command, why) in &report.next {
                        let _ = writeln!(text, "  {command:<34} {why}");
                    }
                }
                print!("{text}");
            }
            exit::OK
        }
        Err(refusal) => {
            if json {
                let outcome = if refusal.failed { "failed" } else { "refused" };
                let next = [(refusal.next.clone(), "see the error".to_string())];
                let mut doc = document(command, outcome, &refusal.writes, &next);
                doc["error"] =
                    json!({"code": refusal.code, "message": refusal.message, "next": refusal.next});
                print_json(&doc);
            } else {
                eprintln!(
                    "error: {}: {}\nnext:  {}",
                    refusal.code, refusal.message, refusal.next
                );
            }
            refusal.exit
        }
    }
}

fn open_place(
    place: Place,
    command: &str,
    repository: impl FnOnce(Option<&std::path::Path>, &str) -> crate::error::Result<PathBuf>,
) -> Result<Ctx> {
    if let Some(dir) = &place.directory {
        std::env::set_current_dir(dir)
            .map_err(|e| Refusal::usage("usage", format!("-C {}: {e}", dir.display()), command))?;
    }
    let dir = match &place.repo {
        Some(name) => repository(place.root.as_deref(), name)?,
        None => match &place.root {
            Some(root) => root.clone(),
            None => std::env::current_dir()?,
        },
    };
    Ctx::open(&dir)
}

fn execute(
    args: ChangeArgs,
    repository: impl FnOnce(Option<&std::path::Path>, &str) -> crate::error::Result<PathBuf>,
) -> Result<Report> {
    let ctx = open_place(args.place, "stw change", repository)?;
    match args.command {
        None => overview(&ctx, args.all, &[]),
        Some(ChangeCommand::List { all, labels }) => overview(&ctx, all || args.all, &labels),
        Some(_) if args.all => Err(Refusal::usage(
            "usage",
            "--all belongs to the list of changes",
            "stw change --all",
        )),
        Some(ChangeCommand::Label {
            id,
            action,
            agent,
            dry_run,
        }) => label::run(&ctx, &id, action, agent.as_deref(), dry_run),
        Some(ChangeCommand::Start {
            name,
            base,
            dry_run,
        }) => start(&ctx, name.as_deref(), base.as_deref(), dry_run),
        Some(ChangeCommand::Save {
            id,
            expect_head,
            base,
            dry_run,
        }) => save(
            &ctx,
            id.as_deref(),
            expect_head.as_deref(),
            base.as_deref(),
            dry_run,
        ),
        Some(ChangeCommand::Repair { id, dry_run }) => repair::run(&ctx, id.as_deref(), dry_run),
        Some(ChangeCommand::Commit { id, message, amend }) => {
            trailer::commit(&ctx, id.as_deref(), &message, amend)
        }
        Some(ChangeCommand::Absorb {
            apply,
            plan_sum,
            ambiguous_newest,
            ..
        }) => absorb::run(&ctx, apply, plan_sum.as_deref(), ambiguous_newest),
        Some(ChangeCommand::Check { id, base }) => trailer::check(&ctx, id.as_deref(), &base),
        Some(ChangeCommand::Show { id }) => show(&ctx, &id),
        Some(ChangeCommand::Abandon {
            id,
            expires_days,
            reason,
            dry_run,
        }) => abandon(&ctx, &id, expires_days, reason.as_deref(), dry_run),
        Some(ChangeCommand::Reopen { id, fresh, dry_run }) => reopen(&ctx, &id, dry_run, fresh),
        Some(ChangeCommand::Purge {
            older_than,
            max_size,
            apply,
            plan_sum,
        }) => trash::purge(
            &ctx,
            older_than.as_deref(),
            &max_size,
            apply,
            plan_sum.as_deref(),
        ),
        Some(ChangeCommand::Publish {
            id,
            branch,
            remote,
            expect,
            dry_run,
        }) => {
            let options = publish::Options {
                branch,
                remote,
                expect,
                dry_run,
            };
            let cid = ctx.resolve(&id)?;
            publish::preflight(&ctx, &cid, &options)?;
            let (cid, _lock) = open_change(&ctx, &id)?;
            publish::publish(&ctx, &cid, options)
        }
        Some(ChangeCommand::Prepare {
            id,
            into,
            expect_head,
            expect_target,
        }) => {
            let (cid, _lock) = open_change(&ctx, &id)?;
            land::prepare(&ctx, &cid, &into, &expect_head, &expect_target)
        }
        Some(ChangeCommand::Land {
            id,
            into,
            check,
            expect_head,
            expect_target,
            reviewed,
            expires_days,
            dry_run,
        }) => {
            // closing may remove the worktree this was started in: work from the main work tree
            let ctx = Ctx::open(&ctx.main)?;
            let (cid, _lock) = open_change(&ctx, &id)?;
            let options = land::Options {
                into,
                checks: check,
                expect_head,
                expect_target,
                reviewed,
                expires_days,
                dry_run,
            };
            land::land(&ctx, &cid, options)
        }
    }
}

/// The fields of one change, the same in every command.
fn describe(ctx: &Ctx, change: &Change) -> Result<Value> {
    let worktree = ctx.worktree_state(change);
    let unsaved = match &worktree {
        Worktree::Ok { admin, .. } if !change.closed => {
            ctx.head_of(admin)?.0.filter(|head| *head != change.head)
        }
        _ => None,
    };
    let mut predecessors: Vec<Value> = change
        .facts("edge")
        .filter(|e| e["kind"] != "commit")
        .map(|e| e["old"].clone())
        .collect();
    predecessors.extend(change.facts("kept").map(|f| f["v"].clone()));
    let labels = change.labels();
    Ok(json!({
        "id": change.id,
        "labels": labels.labels(),
        "warnings": labels.warnings(),
        "name": change.name(),
        "status": change.status(),
        "base": change.base()?.to_string(),
        "head": change.head.to_string(),
        "first_commit": change.value("first"),
        "predecessors": predecessors,
        "worktree": ctx.worktree_of(change).map(|p| p2s(&p)),
        "worktree_state": worktree.label(),
        "slot": change.slot(),
        "unsaved_head": unsaved.map(|u| u.to_string()),
        "published": change.published(),
        "reason": change
            .closed
            .then(|| change.facts("closed").last().and_then(|f| f["reason"].as_str()))
            .flatten(),
    }))
}

/// A name from a record can come from another tool: no control character reaches the terminal.
fn printable(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { '?' } else { c })
        .collect()
}

fn overview(ctx: &Ctx, all: bool, labels: &[String]) -> Result<Report> {
    for value in labels {
        label::validate(value)?;
    }
    let mut report = Report::new("shown");
    let mut changes = Vec::new();
    let mut findings: Vec<Value> = Vec::new();
    let mut find = |code: &str, id: &str, message: String| {
        findings.push(json!({"code": code, "id": id, "message": message}));
    };
    let live = ctx.ids(LIVE)?;
    let mut ids: Vec<&String> = live.iter().collect();
    let closed = ctx.ids(CLOSED)?;
    if all {
        ids.extend(closed.iter().filter(|c| !live.contains(*c)));
    }
    for cid in ids {
        let change = match ctx.load(cid) {
            Ok(change) => change,
            Err(e) => {
                find("unreadable-record", cid, e.message);
                continue;
            }
        };
        let doc = match describe(ctx, &change) {
            Ok(doc) => doc,
            Err(e) => {
                find("unreadable-record", cid, e.message);
                continue;
            }
        };
        if !change.closed {
            if change.moved_outside() {
                find(
                    "moved-since",
                    cid,
                    format!("the head ref of {cid} moved outside stw"),
                );
            }
            match ctx.worktree_state(&change) {
                Worktree::Ok { admin, path } => {
                    if let (_, Some(branch)) = ctx.head_of(&admin)? {
                        find(
                            "worktree-on-branch",
                            cid,
                            format!("{} is on {branch}; worktrees stay detached", path.display()),
                        );
                    }
                    if doc["unsaved_head"].is_string() {
                        find(
                            "unsaved-commits",
                            cid,
                            format!("{cid} has commits that are not saved"),
                        );
                        report.next(format!("stw change save {cid}"), "record the new head");
                    }
                }
                state => find(
                    match state {
                        Worktree::Foreign => "worktree-foreign",
                        _ => "worktree-missing",
                    },
                    cid,
                    format!("{cid} has no usable worktree ({})", state.label()),
                ),
            }
        }
        if let Some(count) = doc["warnings"][0]["count"].as_u64() {
            find(
                "bad-label-fact",
                cid,
                format!("record of {cid}: {count} invalid label facts"),
            );
        }
        if labels.iter().all(|value| {
            doc["labels"]
                .as_array()
                .is_some_and(|items| items.iter().any(|item| item.as_str() == Some(value)))
        }) {
            let at = change.facts("base").next().and_then(|f| f["at"].as_u64());
            changes.push((at.unwrap_or(0), doc));
        }
    }
    // a start that was interrupted leaves a marked worktree without a change
    if let Ok(admins) = fs::read_dir(ctx.common.join("worktrees")) {
        for admin in admins.flatten() {
            let lines = Ctx::marker(&admin.path());
            if let [kind, cid, ..] = lines.as_slice() {
                if kind == "stw-change" && !live.contains(cid) && !closed.contains(cid) {
                    find(
                        "worktree-without-change",
                        cid,
                        format!("a worktree of {} has no record", printable(cid)),
                    );
                }
            }
        }
    }
    for cid in &closed {
        let unfinished = ctx.load(cid).ok().filter(|c| {
            c.local.contains_key("reopening") && ctx.worktree_of(c).is_some_and(|ws| ws.is_dir())
        });
        if unfinished.is_some() {
            find(
                "reopen-unfinished",
                cid,
                format!("a reopen did not finish; run `stw change reopen {cid}`"),
            );
        }
    }
    changes.sort_by(|a, b| (a.0, a.1["id"].as_str()).cmp(&(b.0, b.1["id"].as_str())));
    let changes: Vec<Value> = changes.into_iter().map(|c| c.1).collect();

    let open = changes
        .iter()
        .filter(|c| live.contains(c["id"].as_str().unwrap_or("")))
        .count();
    let text = &mut report.text;
    let _ = write!(
        text,
        "{open} open change{}",
        if open == 1 { "" } else { "s" }
    );
    if changes.len() > open {
        let _ = write!(text, ", {} closed", changes.len() - open);
    }
    text.push('\n');
    if !changes.is_empty() {
        let _ = writeln!(
            text,
            "\n{:<12}  {:<9}  {:<7}  {:<7}  NAME",
            "ID", "STATE", "HEAD", "UNSAVED"
        );
        for c in &changes {
            let field = |key: &str| c[key].as_str().unwrap_or("");
            let mut name = printable(field("name"));
            if let Some(branch) = c["published"]["branch"].as_str() {
                let remote = c["published"]["remote"].as_str().unwrap_or("");
                let _ = write!(name, " -> {}/{}", printable(remote), printable(branch));
            }
            let _ = writeln!(
                text,
                "{:<12}  {:<9}  {:<7}  {:<7}  {name}",
                field("id"),
                printable(field("status")),
                &field("head")[..7],
                if c["unsaved_head"].is_string() {
                    "yes"
                } else {
                    "no"
                },
            );
        }
    }
    if !findings.is_empty() {
        text.push_str("\nfindings\n");
        for finding in &findings {
            let _ = writeln!(
                text,
                "  {}",
                printable(finding["message"].as_str().unwrap_or(""))
            );
        }
    }
    if let Some(first) = changes.first().and_then(|c| c["id"].as_str()) {
        report.next(format!("stw change show {first}"), "details of one change");
    }
    report.next(
        "stw change start --name \"<what the change does>\"",
        "a new change and its worktree",
    );
    report.field("changes", Value::Array(changes));
    report.field("findings", Value::Array(findings));
    Ok(report)
}

fn show(ctx: &Ctx, typed: &str) -> Result<Report> {
    let found = match lookup::classify(typed)? {
        lookup::Query::Id => None,
        lookup::Query::Hash(hex) => Some(lookup::locate(ctx, &hex)?),
    };
    let cid = match &found {
        Some(found) => found.change.clone(),
        None => ctx.resolve(typed)?,
    };
    let change = ctx.load(&cid)?;
    let mut doc = describe(ctx, &change)?;
    let label_state = change.labels();
    let facts = |kinds: &[&str]| -> Vec<Value> {
        change.meta["facts"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
            .filter(|(index, f)| {
                kinds.iter().any(|k| f["k"] == *k)
                    && (f["k"] != "label" || label_state.accepted.contains(index))
            })
            .map(|(_, f)| f.clone())
            .collect()
    };
    doc["edges"] = Value::Array(facts(&["edge"]));
    doc["history"] = Value::Array(facts(&[
        "name",
        "status",
        "published",
        "closed",
        "restored",
        "label",
    ]));

    let mut report = Report::new("shown");
    let text = &mut report.text;
    if let Some(found) = &found {
        let head = change.head.to_string();
        let sha = found.commit.id.to_string();
        let is_head = found.commit.id == change.head;
        let role = match (found.via.contains(&"record"), is_head) {
            (true, true) => "the head of the change".to_string(),
            (true, false) => format!(
                "an earlier commit of the change; the head is {}",
                short(&head)
            ),
            (false, _) => format!(
                "names the change in its trailer Stw-Id; the record does not list it (the head is {})",
                short(&head)
            ),
        };
        let _ = writeln!(text, "commit {}  {:?}", short(&sha), found.commit.subject);
        let _ = writeln!(text, "  {role}");
        for (other, has_record) in &found.other_trailers {
            let _ = writeln!(
                text,
                "  its trailer names {other}, {}",
                if *has_record {
                    "which does not list it"
                } else {
                    "for which no record can be read"
                }
            );
        }
        if !found.unreadable.is_empty() {
            let _ = writeln!(
                text,
                "  unreadable records: {}",
                found.unreadable.join(", ")
            );
        }
        report.field(
            "lookup",
            json!({
                "query": typed,
                "kind": "hash",
                "commit": sha,
                "subject": found.commit.subject,
                "via": found.via,
                "trailer_ids": found.commit.trailer_ids,
                "is_head": is_head,
                "head": head,
                "unreadable": found.unreadable,
            }),
        );
    }
    let text = &mut report.text;
    let _ = writeln!(text, "change {} (a change id, not a commit)", change.id);
    for key in [
        "name",
        "status",
        "base",
        "head",
        "first_commit",
        "worktree",
        "worktree_state",
        "unsaved_head",
        "slot",
        "reason",
    ] {
        if let Some(value) = doc[key].as_str().filter(|v| !v.is_empty()) {
            let _ = writeln!(text, "  {key:<15} {}", printable(value));
        }
        if key == "status" {
            let values = label_state.labels();
            let _ = writeln!(text, "  {:<15} {}", "labels", values.join(" "));
        }
    }
    if label_state.invalid > 0 {
        let _ = writeln!(
            text,
            "  warning: {} invalid label facts",
            label_state.invalid
        );
    }
    let predecessors: Vec<&str> = doc["predecessors"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(short)
        .collect();
    if !predecessors.is_empty() {
        let _ = writeln!(text, "  {:<15} {}", "predecessors", predecessors.join(" "));
    }
    if let Some(branch) = doc["published"]["branch"].as_str() {
        let _ = writeln!(
            text,
            "  {:<15} {}/{} at {}",
            "published",
            printable(doc["published"]["remote"].as_str().unwrap_or("")),
            printable(branch),
            short(doc["published"]["sha"].as_str().unwrap_or(""))
        );
    }
    if doc["unsaved_head"].is_string() {
        report.next(
            format!("stw change save {}", change.id),
            "record the new head",
        );
    }
    report.field("change", doc);
    Ok(report)
}

/// The commit id of `--expect-head`: in full, so that no abbreviation or name stands for a head
/// that nobody looked at.
fn full_id(typed: &str) -> Result<ObjectId> {
    ObjectId::from_hex(typed.as_bytes()).map_err(|_| {
        Refusal::usage(
            "short-sha",
            format!("--expect-head needs the full commit id, not {typed:?}"),
            "stw change show ID",
        )
    })
}

/// Write what [`edges::update`] found: head, record and predecessors in one ref transaction.
/// Returns the change as it is stored now.
fn write_update(ctx: &Ctx, before: &Change, update: &edges::Update) -> Result<Change> {
    if !update.changed {
        return Ok(before.clone());
    }
    let cid = &before.id;
    let head = update.change.head;
    let meta = ctx.write_record(&update.change.meta)?;
    let mut refs = vec![
        (format!("{LIVE}{cid}/head"), Some(before.head), Some(head)),
        (format!("{LIVE}{cid}/meta"), before.meta_oid, Some(meta)),
    ];
    for (number, commit) in &update.preds {
        refs.push((format!("{LIVE}{cid}/pred/{number}"), None, Some(*commit)));
    }
    ctx.update_refs(&refs)?;
    let mut after = update.change.clone();
    after.meta_oid = Some(meta);
    after
        .local
        .insert("saved_head".into(), json!(head.to_string()));
    ctx.save_local(cid, &after.local)?;
    Ok(after)
}

/// A change that a command is about to write, and its id.
fn open_change(ctx: &Ctx, typed: &str) -> Result<(String, store::Lock)> {
    let cid = ctx.resolve(typed)?;
    let lock = ctx.lock(&cid)?;
    crate::signals::arm_stop().map_err(Refusal::failed)?;
    Ok((cid, lock))
}

fn require_open(change: &Change) -> Result<()> {
    if change.closed {
        return Err(Refusal::new(
            "change-closed",
            format!("change {} is {}", change.id, change.status()),
            format!("stw change reopen {}", change.id),
        ));
    }
    Ok(())
}

fn abandon(
    ctx: &Ctx,
    typed: &str,
    days: u64,
    reason: Option<&str>,
    dry_run: bool,
) -> Result<Report> {
    let reason = clean_reason(reason)?;
    let (cid, _lock) = open_change(ctx, typed)?;
    let change = ctx.load(&cid)?;
    require_open(&change)?;
    let place = close::place(ctx, &change)?;
    let update = close::unsaved(ctx, &change, &place)?;
    let removal = close::preflight(ctx, &update.change, &place)?;
    let way_back = format!("stw change reopen {cid}");
    let kept: Vec<String> = update
        .change
        .facts("kept")
        .filter_map(|f| f["v"].as_str().map(str::to_string))
        .collect();
    if dry_run {
        let mut report = Report::new("planned");
        let to = place
            .here()
            .map(|_| trash::fresh_path(ctx, &cid))
            .transpose()?;
        report.field("trash", json!(to.as_deref().map(p2s)));
        report.text = format!(
            "would abandon {cid} at {}
{}nothing was written
",
            short(&update.change.head.to_string()),
            to.map_or_else(String::new, |to| format!(
                "worktree would move to {}
",
                to.display()
            )),
        );
        return Ok(report);
    }
    let change = write_update(ctx, &change, &update)?;
    let head = change.head;
    let closed = close::close(
        ctx,
        change,
        &place,
        removal,
        close::Ending {
            status: "abandoned",
            proof: None,
            reason: reason.clone(),
            expires_days: days,
        },
    )?;
    let mut report = Report::new("done");
    report.writes = vec!["local-ref", "worktree", "file"];
    report.text = format!(
        "abandoned {cid} at {}
{}",
        short(&head.to_string()),
        closed.text()
    );
    let _ = writeln!(report.text, "way back: {way_back} (kept {days} days)");
    report.next(way_back, "bring the change and its worktree back");
    report.field("id", json!(cid));
    report.field("reason", json!(reason));
    report.field("kept_commits", json!(kept));
    for (key, value) in closed.to_json().as_object().into_iter().flatten() {
        report.field(key, value.clone());
    }
    Ok(report)
}

fn reopen(ctx: &Ctx, typed: &str, dry_run: bool, fresh: bool) -> Result<Report> {
    let (cid, _lock) = open_change(ctx, typed)?;
    let change = ctx.load(&cid)?;
    let done = close::reopen(ctx, &change, dry_run, fresh)?;
    let mut report = Report::new(if dry_run { "planned" } else { "done" });
    if !dry_run {
        report.writes = vec!["local-ref", "worktree", "file"];
    }
    report.text = format!(
        "{} {cid} at {}
worktree   {}
",
        if dry_run { "would reopen" } else { "reopened" },
        short(&change.head.to_string()),
        done.worktree.display()
    );
    if let Some(trash) = &done.trash {
        let _ = writeln!(report.text, "from       {}", trash.display());
    }
    if !done.skipped.is_empty() {
        let _ = writeln!(report.text, "not restored: {}", done.skipped.join(", "));
    }
    if let Some(copy) = &done.copy {
        let _ = writeln!(
            report.text,
            "a copy of ignored files stays at {}",
            copy.display()
        );
    }
    if dry_run {
        report.text.push_str(
            "nothing was written
",
        );
    } else {
        let _ = writeln!(report.text, "way back: stw change abandon {cid}");
        report.next(
            format!("stw change show {cid}"),
            "the change and its history",
        );
        report.next(format!("stw change abandon {cid}"), "close it again");
    }
    report.field("id", json!(cid));
    report.field("status", json!(done.status));
    report.field("worktree", json!(p2s(&done.worktree)));
    report.field("from", json!(done.from));
    report.field("trash", json!(done.trash.as_deref().map(p2s)));
    report.field("ignored_restored", json!(done.restored));
    report.field("skipped", json!(done.skipped));
    report.field("copy", json!(done.copy.as_deref().map(p2s)));
    Ok(report)
}

fn clean_name(name: Option<&str>) -> Result<String> {
    let name = name.unwrap_or("").trim();
    if name.chars().all(is_invisible) {
        return Err(Refusal::usage(
            "name-required",
            "a change needs a name that says what it does",
            "stw change start --name \"<what the change does>\"",
        ));
    }
    if name.chars().count() > NAME_LIMIT || name.chars().any(char::is_control) {
        return Err(Refusal::usage(
            "bad-name",
            format!("a name has at most {NAME_LIMIT} characters and no control character"),
            "stw change start --name TEXT",
        ));
    }
    Ok(name.to_string())
}

/// The reason of `abandon`: none when blank, else trimmed, at most `REASON_LIMIT` characters, no control character.
fn clean_reason(reason: Option<&str>) -> Result<Option<String>> {
    let reason = reason.unwrap_or("").trim();
    if reason.chars().all(is_invisible) {
        return Ok(None);
    }
    if reason.chars().count() > REASON_LIMIT || reason.chars().any(char::is_control) {
        return Err(Refusal::usage(
            "bad-reason",
            format!("a reason has at most {REASON_LIMIT} characters and no control character"),
            "stw change abandon ID --reason TEXT",
        ));
    }
    Ok(Some(reason.to_string()))
}

/// Blanks and invisible format characters (zero-width, direction marks, BOM) say nothing.
fn is_invisible(c: char) -> bool {
    c.is_whitespace()
        || matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2064}' | '\u{FEFF}')
}

/// Remove a worktree that this run created: its folder below `.worktrees/` and its own admin entry.
fn discard_worktree(ctx: &Ctx, path: &std::path::Path) {
    let admin = ctx.registered_admin(path);
    let _ = fs::remove_dir_all(path);
    if let Some(admin) = admin {
        let _ = fs::remove_dir_all(admin);
    }
}

fn start(ctx: &Ctx, name: Option<&str>, rev: Option<&str>, dry_run: bool) -> Result<Report> {
    let name = clean_name(name)?;
    let rev = rev.unwrap_or("HEAD");
    let base = ctx
        .repo
        .rev_parse_single(rev)
        .ok()
        .and_then(|id| id.object().ok()?.peel_to_commit().ok())
        .map(|commit| commit.id)
        .ok_or_else(|| {
            Refusal::new(
                "missing-rev",
                format!("base revision {rev} names no commit"),
                "stw change start --name \"<what the change does>\" --base REV",
            )
        })?;
    if dry_run {
        ctx.local_dir()?;
        let mut report = Report::new("planned");
        report.field("base", json!(base.to_string()));
        report.field("worktrees", json!(p2s(&ctx.worktrees())));
        report.text = format!(
            "would start a change at {}\nworktree   {}/<id>\nnothing was written\n",
            short(&base.to_string()),
            ctx.worktrees().display()
        );
        return Ok(report);
    }

    let mut known = ctx.ids(LIVE)?;
    known.extend(ctx.ids(CLOSED)?);
    let cid = std::iter::repeat_with(|| id::encode(id::random()))
        .take(20)
        .find(|cid| !known.contains(cid) && !ctx.worktrees().join(cid).exists())
        .ok_or_else(|| Refusal::failed("no free change id after 20 tries"))?;
    let _lock = ctx.lock(&cid)?;
    let path = ctx.worktrees().join(&cid);
    let target = path
        .to_str()
        .ok_or_else(|| Refusal::failed("the repository path is not UTF-8"))?
        .to_string();
    let hex = Hex40::parse(&base.to_string())
        .ok_or_else(|| Refusal::failed("only SHA-1 repositories are supported"))?;
    // one `git worktree add` at a time (it races inside git), and nothing left of a refused one
    let _repository = ctx.repo_lock()?;
    let had_worktrees = ctx.worktrees().exists();
    fs::create_dir_all(ctx.worktrees())?;
    fs::create_dir(&path)?;
    let undo = || {
        discard_worktree(ctx, &path);
        if !had_worktrees {
            let _ = fs::remove_dir(ctx.worktrees());
        }
    };
    let added = git_runner::shared().run(
        &ctx.main,
        Op::Worktree(WorktreeOp::AddWorktree {
            path: target.clone(),
            base: hex,
            checkout: true,
        }),
    );
    if let Err(e) = added {
        undo();
        return Err(Refusal {
            code: "git-failed",
            ..Refusal::failed(format!("git worktree add: {e}"))
        });
    }
    let recorded = record_start(ctx, &cid, &name, base, rev, &path);
    let change = match recorded {
        Ok(change) => change,
        Err(e) => {
            undo();
            return Err(e);
        }
    };

    let mut report = Report::new("done");
    report.writes = vec!["local-ref", "worktree", "file"];
    let _ = writeln!(
        report.text,
        "started change {cid}  {}\nworktree   {target}\nbase       {}\nway back: stw change abandon {cid}",
        printable(&name),
        short(&base.to_string()),
    );
    // the worktree stays out of `git status` of the main work tree; a failure costs only that
    let _ = crate::tidy_apply::ensure_worktrees_excluded(&ctx.repo);
    report.next(
        format!("stw change save {cid}"),
        "after committing in the worktree",
    );
    report.field("change", describe(ctx, &change)?);
    Ok(report)
}

/// Marker, record and refs of a worktree that exists.
fn record_start(
    ctx: &Ctx,
    cid: &str,
    name: &str,
    base: ObjectId,
    rev: &str,
    path: &std::path::Path,
) -> Result<Change> {
    let admin = ctx.admin_dir(path).ok_or_else(|| {
        Refusal::failed(format!(
            "new worktree {} has no git dir of its own; it was removed",
            path.display()
        ))
    })?;
    ctx.write_marker(&admin, cid)?;
    let mut change = Change {
        id: cid.to_string(),
        meta: json!({"schema": 1, "id": cid, "facts": []}),
        meta_oid: None,
        head: base,
        closed: false,
        local: Map::new(),
    };
    change.add_fact("name", json!({"v": name}));
    change.add_fact("status", json!({"v": "open"}));
    change.add_fact(
        "base",
        json!({"v": base.to_string(), "why": "start", "rev": rev}),
    );
    change.local.insert("worktree".into(), json!(p2s(path)));
    change
        .local
        .insert("saved_head".into(), json!(base.to_string()));
    change.local.insert("created".into(), json!(store::now()));
    // the local record first: a change whose refs exist always knows its worktree
    ctx.save_local(cid, &change.local)?;
    let meta = ctx.write_record(&change.meta)?;
    let refs = [
        (format!("{LIVE}{cid}/head"), None, Some(base)),
        (format!("{LIVE}{cid}/meta"), None, Some(meta)),
    ];
    if let Err(e) = ctx.update_refs(&refs) {
        let _ = fs::remove_file(ctx.local_dir()?.join(format!("{cid}.json")));
        return Err(e);
    }
    Ok(change)
}

/// The id in the marker of the current worktree.
fn current_id(ctx: &Ctx) -> Result<String> {
    let lines = ctx
        .admin_dir(&ctx.top)
        .map(|admin| Ctx::marker(&admin))
        .unwrap_or_default();
    match lines.as_slice() {
        [kind, cid, ..] if kind == "stw-change" && id::is_canonical(cid) => Ok(cid.clone()),
        _ => Err(Refusal::usage(
            "usage",
            "give a change id or run inside the worktree of a change",
            "stw change",
        )),
    }
}

/// Does the commit carry exactly this change's `Stw-Id`? Only a wrong trailer says no; other errors pass.
fn carries_id(ctx: &Ctx, cid: &str, commit: ObjectId) -> Result<bool> {
    match trailer::verify(ctx, cid, commit) {
        Ok(()) => Ok(true),
        Err(refusal) if refusal.code == "invalid-change-trailer" => Ok(false),
        Err(other) => Err(other),
    }
}

/// The commit that `--base REV` names, checked against the head that is about to be saved: an ancestor
/// of it, with only the change's own commits (merges aside) between the two.
fn explicit_base(ctx: &Ctx, cid: &str, rev: &str, head: ObjectId) -> Result<ObjectId> {
    let look = format!("stw change show {cid}");
    let base = ctx
        .repo
        .rev_parse_single(rev)
        .ok()
        .and_then(|id| id.object().ok()?.peel_to_commit().ok())
        .map(|commit| commit.id)
        .ok_or_else(|| {
            Refusal::new(
                "missing-rev",
                format!("base revision {rev} names no commit"),
                "stw change save --base REV",
            )
        })?;
    if !crate::repo::is_ancestor(&ctx.repo, base, head)? {
        return Err(Refusal::new(
            "base-not-ancestor",
            format!("{base} is not an ancestor of the worktree head {head}"),
            look,
        ));
    }
    // the record stops listing a change's commits at any base it ever had: its own commit is no base
    if base == head || carries_id(ctx, cid, base)? {
        return Err(Refusal::new(
            "base-own-commit",
            format!("{base} is the head or a commit of change {cid}; name the commit below the first one"),
            look,
        ));
    }
    for commit in crate::repo::range_commits(&ctx.repo, head, base)? {
        if ctx.repo.find_commit(commit)?.parent_ids().count() > 1 {
            continue;
        }
        if !carries_id(ctx, cid, commit)? {
            return Err(Refusal::new(
                "base-foreign-commit",
                format!("commit {commit} between {base} and the head has no Stw-Id: {cid}"),
                format!("stw change check {cid} --base {base}"),
            ));
        }
    }
    Ok(base)
}

/// The text line for the carry of a review over a rewrite (`local_review::carry_after_rewrite`).
fn carry_line(row: &Value) -> String {
    let short_head = |key: &str| short(row[key].as_str().unwrap_or_default());
    if row["carried"] == true {
        format!(
            "review: CLEAR of {} carried over the pure rebase to {} (reviewer {}, patch-id {})\n",
            short_head("from"),
            short_head("head"),
            printable(row["reviewer"].as_str().unwrap_or_default()),
            short(row["patch_id"].as_str().unwrap_or_default()),
        )
    } else {
        format!(
            "review: not carried ({})\n",
            printable(row["reason"].as_str().unwrap_or_default())
        )
    }
}

fn save(
    ctx: &Ctx,
    typed: Option<&str>,
    expect: Option<&str>,
    base: Option<&str>,
    dry_run: bool,
) -> Result<Report> {
    let cid = match typed {
        Some(typed) => ctx.resolve(typed)?,
        None => current_id(ctx)?,
    };
    let _lock = (!dry_run).then(|| ctx.lock(&cid)).transpose()?;
    let change = ctx.load(&cid)?;
    let look = format!("stw change show {cid}");
    if change.closed {
        return Err(Refusal::new(
            "change-closed",
            format!("change {cid} is {}", change.status()),
            look,
        ));
    }
    let (path, admin) = match ctx.worktree_state(&change) {
        Worktree::Ok { path, admin } => (path, admin),
        state => {
            let code = match state {
                Worktree::Foreign => "worktree-foreign",
                _ => "worktree-missing",
            };
            return Err(Refusal::new(
                code,
                format!("worktree of {cid}: {}", state.label()),
                look,
            ));
        }
    };
    for marker in close::OPERATION_MARKERS {
        if admin.join(marker).exists() {
            return Err(Refusal::new(
                "operation-in-progress",
                format!(
                    "{marker} is present in {}; finish or abort it",
                    path.display()
                ),
                look,
            ));
        }
    }
    let (head, branch) = ctx.head_of(&admin)?;
    if let Some(branch) = branch {
        return Err(Refusal::new(
            "worktree-on-branch",
            format!("{} is on {branch}; worktrees stay detached", path.display()),
            look,
        ));
    }
    let head = head.ok_or_else(|| Refusal::failed("the worktree has no HEAD commit"))?;
    if let Some(expect) = expect {
        if full_id(expect)? != change.head {
            return Err(Refusal::new(
                "moved-since",
                format!("the head of {cid} is {}, not {expect}", change.head),
                look,
            ));
        }
    } else if change.moved_outside() {
        return Err(Refusal::new(
            "moved-since",
            format!(
                "the head ref of {cid} moved outside stw; check it, then save with --expect-head {}",
                change.head
            ),
            look,
        ));
    }

    let explicit = base
        .map(|rev| explicit_base(ctx, &cid, rev, head))
        .transpose()?;
    let mut update = edges::update(ctx, &change, head, &edges::reflog(&admin))?;
    if let Some(base) = explicit {
        update.set_base(base)?;
    }
    let now_base = update.change.base()?;
    let mut report = Report::new(match (update.changed, dry_run) {
        (false, _) => "unchanged",
        (true, true) => "planned",
        (true, false) => "done",
    });
    report.field("previous_head", json!(change.head.to_string()));
    report.field("new_head", json!(head.to_string()));
    report.field("kind", json!(update.kind));
    if base.is_some() {
        report.field("base", json!(now_base.to_string()));
    }
    let mut warnings: Vec<(Value, String)> = Vec::new();
    if explicit.is_none() {
        warnings.extend(stale_base_warning(ctx, &change, &update, &cid, head));
    }
    warnings.extend(second_head_warning(ctx, &change, &update, &cid));
    report.field(
        "warnings",
        json!(warnings
            .iter()
            .map(|(doc, _)| doc.clone())
            .collect::<Vec<_>>()),
    );
    let mut after = change.clone();
    let mut carry = None;
    if update.changed && !dry_run {
        after = write_update(ctx, &change, &update)?;
        report.writes = vec!["local-ref", "file"];
        if matches!(update.kind, Some("rebase" | "rewrite")) {
            carry = local_review::carry_after_rewrite(ctx, &cid);
        }
    }
    let moved = match update.kind {
        Some(kind) => format!(
            "{} -> {} ({kind})\n",
            short(&change.head.to_string()),
            short(&head.to_string())
        ),
        None => "head unchanged\n".to_string(),
    };
    let rebased = if now_base == change.base()? {
        String::new()
    } else {
        format!(
            "base {} -> {}\n",
            short(&change.base()?.to_string()),
            short(&now_base.to_string())
        )
    };
    let kept = update.preds.len();
    report.text = match report.outcome {
        "unchanged" => format!("{cid} is up to date at {}\n", short(&head.to_string())),
        outcome => format!(
            "{} {cid}: {moved}{rebased}{}{}",
            if outcome == "planned" {
                "would save"
            } else {
                "saved"
            },
            if kept > 0 {
                format!("kept {kept} earlier head(s) as predecessors\n")
            } else {
                String::new()
            },
            if outcome == "planned" {
                "nothing was written\n"
            } else {
                "undo: none (earlier heads are kept as predecessors)\n"
            },
        ),
    };
    if let Some(row) = carry {
        report.text.push_str(&carry_line(&row));
        report.field("carry", row);
    }
    for (_, text) in &warnings {
        report.text.push_str(&format!("warning: {text}\n"));
    }
    report.next(look, "the change and its history");
    report.field("change", describe(ctx, &after)?);
    Ok(report)
}

/// A save that records a rewrite or an amend after a rebase leaves the recorded base where it was.
/// When the chain of own commits is clear, the base that fits is named; the save is not refused.
fn stale_base_warning(
    ctx: &Ctx,
    before: &Change,
    update: &edges::Update,
    cid: &str,
    head: ObjectId,
) -> Option<(Value, String)> {
    if !matches!(update.kind, Some("rewrite" | "amend")) {
        return None;
    }
    let base = before.base().ok()?;
    let suggested = edges::stale_base(ctx, base, before.head, head).ok()??;
    // a base that is a commit of this change is no base
    if carries_id(ctx, cid, suggested).ok()? {
        return None;
    }
    let text = format!(
        "the recorded base {} is older than the parent {} of your first commit; name it with: \
         stw change save {cid} --base {suggested}",
        short(&base.to_string()),
        short(&suggested.to_string())
    );
    let doc = json!({"code": "base-older-than-first-parent", "base": base.to_string(),
        "suggested_base": suggested.to_string(), "message": text});
    Some((doc, text))
}

/// The save leaves the previous head as a second work head: `land` will refuse it. The same
/// `work_heads` that `land` and `repair` use decides; the save itself is not refused.
fn second_head_warning(
    ctx: &Ctx,
    before: &Change,
    update: &edges::Update,
    cid: &str,
) -> Option<(Value, String)> {
    update.kind?;
    let old = before.head;
    let tips = proof::work_heads(ctx, &update.change).ok()?;
    if !(tips.contains(&old) && tips.contains(&update.change.head)) {
        return None;
    }
    let old = short(&old.to_string()).to_string();
    let text = format!(
        "this save does not replace the previous head {old}; land will refuse (several work heads). \
         If this was a rewrite of the same work, run `stw change repair {cid}` or start a fresh change"
    );
    let doc = json!({"code": "previous-head-not-replaced", "previous_head": before.head.to_string(),
        "message": text});
    Some((doc, text))
}
