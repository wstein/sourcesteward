use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::PathBuf;

use clap::{Args, Subcommand};
use gix::ObjectId;
use serde_json::{json, Map, Value};

use super::{
    actor::Actor,
    policy::{self, Review},
    store::{self, oid, text},
    versions::{self, PatchSet, Subject},
    Issue, Result,
};
use crate::change::proof;
use crate::change::store::{Change, Ctx};

#[derive(Args)]
pub(crate) struct Options {
    /// Repository or worktree directory
    #[arg(short = 'C', value_name = "PATH", default_value = ".")]
    repo: PathBuf,
    /// Agent ID (overrides STW_ACTOR)
    #[arg(long = "as", value_name = "AGENT")]
    agent: Option<String>,
    /// Optional display label (overrides STW_MODEL)
    #[arg(long, value_name = "MODEL")]
    model: Option<String>,
    /// Print JSON (Change post/comment: v2; other Change output: v1)
    #[arg(long)]
    json: bool,
}

#[derive(Subcommand)]
pub(crate) enum Command {
    /// Start a review for a saved Change patch set or Task Revision
    Start {
        #[command(flatten)]
        changelog: crate::change::changelog::ChangelogOptions,
        #[command(flatten)]
        options: Options,
        /// Change ID or saved Task Revision [default: the Change of the current worktree]
        change: Option<String>,
        /// Comparison base: a Git revision for a Change (default: saved base) or an earlier TASK/N for a Task
        #[arg(long)]
        base: Option<String>,
        /// Require this exact current saved head and an exact --base
        #[arg(long, requires = "base", conflicts_with = "ps")]
        expect_head: Option<String>,
        /// Require this full local target ref to still point to --base
        #[arg(long, requires = "expect_head")]
        into: Option<String>,
        /// Number of the patch set to review [default: the current one]
        #[arg(long)]
        ps: Option<usize>,
        /// Start a native Task review without creating a checkout
        #[arg(long, requires = "change")]
        no_worktree: bool,
        /// Open the request as work in progress: the claim stays with the author
        #[arg(long)]
        wip: bool,
        /// Agent ID of a reviewer (repeatable, at most 32); the first one takes over the claim
        #[arg(long = "reviewer")]
        reviewers: Vec<String>,
        /// How the reviewed work is delivered: land it locally or publish it
        #[arg(long, default_value="land", value_parser=["land","publish"])]
        deliver: String,
    },
    /// Record review votes for an exact local patch-set head and notify the request owner
    Post {
        #[command(flatten)]
        options: Options,
        /// Numbered patch set (ID/2), or a Change ID to disambiguate --head
        change: Option<String>,
        /// Patch-set address (ID/2) or full lower-case SHA of the head being voted on
        #[arg(long)]
        head: Option<String>,
        /// Vote as LABEL=VALUE, for example Code-Review=+2 (repeatable)
        #[arg(long = "vote", required = true, value_name = "LABEL=VALUE")]
        votes: Vec<String>,
        /// File with the rationale ("-" reads standard input); CLEAR needs one
        #[arg(long, value_name = "FILE|-")]
        body_file: Option<PathBuf>,
        /// Explicitly post to a previously requested historical patch set
        #[arg(long)]
        historical: bool,
    },
    /// Record a finding or reply on a saved review
    ///
    /// A Change finding requires --head, --file, --line, --severity and --text.
    /// A Task finding uses positional text and an optional --revision.
    Comment {
        #[command(flatten)]
        options: Options,
        /// Patch-set address (ID/2) or full SHA of the head the finding is for
        #[arg(long, required_unless_present = "finding")]
        head: Option<String>,
        /// Path of the file in the saved tree
        #[arg(long, required_unless_present = "finding")]
        file: Option<String>,
        /// Line number in the new version of the file
        #[arg(long, required_unless_present = "finding")]
        line: Option<usize>,
        /// A blocking finding keeps the Change from being approved until it is resolved
        #[arg(long, required_unless_present = "finding", value_parser = ["blocking", "nit", "info"])]
        severity: Option<String>,
        /// The finding (at most 2000 characters)
        #[arg(long, required_unless_present = "finding")]
        text: Option<String>,
        /// ID of the finding this one answers
        #[arg(long)]
        reply_to: Option<String>,
        /// Select an open Task review by its saved Revision
        #[arg(long, requires = "finding")]
        revision: Option<String>,
        /// Select an open Task review by session ID or unique prefix
        #[arg(long, requires = "finding")]
        session: Option<String>,
        /// Local Task review finding
        finding: Option<String>,
        /// Mark the finding as a nit
        #[arg(long, conflicts_with = "blocking")]
        nit: bool,
        /// Mark the finding as blocking
        #[arg(long, conflicts_with = "nit")]
        blocking: bool,
    },
    /// Associate a Task Record with an open finding
    ///
    /// Called by the holder of the Task that made the Record, or by who finished that Task.
    Address {
        #[command(flatten)]
        options: Options,
        /// Finding ID or unique prefix
        finding: String,
        /// Record to associate with the finding
        #[arg(long)]
        commit: String,
        /// Search only this Task or saved Task Revision
        #[arg(long)]
        task: Option<String>,
    },
    /// Record a direct vote on a local Task review session
    ///
    /// Called by the actor of that session. A +2 grants CLEAR only from a reviewer who is
    /// independent of the Task.
    Finish {
        #[command(flatten)]
        options: Options,
        /// Select an open Task review by its saved Revision
        #[arg(long)]
        revision: Option<String>,
        /// Select an open Task review by session ID or unique prefix
        #[arg(long)]
        session: Option<String>,
        /// Record +2
        #[arg(long, conflicts_with_all = ["changes", "abstain", "vote"])]
        clear: bool,
        /// Record -1
        #[arg(long, conflicts_with_all = ["clear", "abstain", "vote"])]
        changes: bool,
        /// Record 0
        #[arg(long, conflicts_with_all = ["clear", "changes", "vote"])]
        abstain: bool,
        /// Record an explicit value from -2 to +2
        #[arg(long, allow_hyphen_values = true, conflicts_with_all = ["clear", "changes", "abstain"])]
        vote: Option<i64>,
        /// Confirm a copied commit that never belonged to a Task; repeat for each source and explain with --message
        #[arg(long, value_name = "COMMIT")]
        confirm_foreign_origin: Vec<String>,
        /// Reason for this vote
        #[arg(short = 'm', long)]
        message: String,
    },
    /// Withdraw your own direct vote, preserving the original event
    Withdraw {
        #[command(flatten)]
        options: Options,
        /// Vote ID or unique prefix
        vote: String,
        /// Search only this Task or saved Task Revision
        #[arg(long)]
        task: Option<String>,
        /// Reason for withdrawing the vote
        #[arg(short = 'm', long)]
        message: String,
    },
    /// Resolve, skip, withdraw or reopen a finding
    ///
    /// Change findings require --head. A Task finder can withdraw with --withdrawn and --note.
    /// Without an action, an addressed Task finding is confirmed in your open review session;
    /// the reviewer must be independent of the Task. A Task finding is not reopened.
    Resolve {
        #[command(flatten)]
        options: Options,
        /// Patch-set address (ID/2) or full SHA of the head the finding belongs to
        #[arg(long)]
        head: Option<String>,
        /// Search only this Task or saved Task Revision
        #[arg(long, conflicts_with = "head")]
        task: Option<String>,
        /// Confirm each foreign source when independently confirming a Task fix; explain with --note
        #[arg(long, value_name = "COMMIT", conflicts_with_all = ["head", "resolved", "by_head", "by_change", "skipped", "withdrawn", "reopen"])]
        confirm_foreign_origin: Vec<String>,
        /// ID of the finding
        id: String,
        /// Mark the finding resolved; needs --by-head
        #[arg(long, conflicts_with_all = ["skipped", "withdrawn", "reopen"], requires = "by_head")]
        resolved: bool,
        /// Recorded patch set head that fixes the finding; with --by-change of another
        /// Change, the author of that Change may resolve (not the reviewer of the finding)
        #[arg(long, requires = "resolved")]
        by_head: Option<String>,
        /// Change that records the resolving patch set (full ID or unique prefix); a blocking
        /// finding needs a CLEAR on that patch set, and for an open Change a follow-up built on its head
        #[arg(long, requires_all = ["resolved", "by_head"])]
        by_change: Option<String>,
        /// Skip the finding without a fix; needs --note
        #[arg(long, conflicts_with_all = ["withdrawn", "reopen"], requires = "note")]
        skipped: bool,
        /// The reviewer who posted the finding takes it back (only that agent; needs --note)
        #[arg(long, conflicts_with = "reopen", requires = "note")]
        withdrawn: bool,
        /// Open a closed finding again
        #[arg(long)]
        reopen: bool,
        /// Reason for the disposition or foreign source confirmation (at most 2000 characters)
        #[arg(long, default_value = "")]
        note: String,
    },
    /// Read reviews for saved Change patch sets or Task Revisions
    Status {
        #[command(flatten)]
        options: Options,
        /// Change ID or saved Task Revision [default: the Change of the current worktree]
        #[arg(conflicts_with = "all")]
        change: Option<String>,
        /// Show the reviews of all Changes
        #[arg(long)]
        all: bool,
    },
    /// Read the attention items for this agent
    Inbox {
        #[command(flatten)]
        options: Options,
        /// Also discover active reviews assigned to other reviewers
        #[arg(long)]
        all: bool,
    },
    /// Check local submission requirements without updating refs
    Check {
        #[command(flatten)]
        options: Options,
        /// Change ID, Task ID or saved Task Revision [default: the Change of the current worktree]
        change: Option<String>,
    },
    /// Carry a trusted local review over a proven trivial rebase
    Carry {
        #[command(flatten)]
        options: Options,
        /// Full SHA of the reviewed patch-set head the CLEAR comes from
        #[arg(long)]
        from: String,
        /// Full SHA of the rewritten patch-set head of the same Change
        #[arg(long)]
        to: String,
        /// Base of the rewritten head [default: the base recorded for it]
        #[arg(long)]
        base: Option<String>,
        /// Prove an exact same-base commit-message-only rewrite
        #[arg(long)]
        msg_only: bool,
    },
    /// Abandon the review request while retaining the Change
    Abandon {
        #[command(flatten)]
        options: Options,
        /// Change ID or a unique prefix [default: the Change of the current worktree]
        change: Option<String>,
        /// Why the review request is given up (at most 2000 characters)
        #[arg(long, default_value = "")]
        note: String,
    },
    /// Preview pruning, or delete review refs of closed, expired Changes
    Prune {
        #[command(flatten)]
        options: Options,
        /// Show what would be deleted and write nothing (the default)
        #[arg(long, conflicts_with = "apply")]
        plan: bool,
        /// Delete the review refs of the plan
        #[arg(long)]
        apply: bool,
    },
}

/// A Task named without a saved Revision gets told which one to name.
fn refuse_unnumbered(repo: &gix::Repository, reference: &str, json: bool) -> Option<u8> {
    let message = crate::task_storage::store::review::needs_revision(repo, reference).ok()??;
    let error = crate::error::Error::usage(message);
    if json {
        println!("{}", json!({"error":error.to_string()}));
    } else {
        eprintln!("{error}");
    }
    Some(error.exit_code())
}

/// One readable line for a Task review event.
fn event_line(event: &serde_json::Value) -> String {
    let text = |name: &str| event[name].as_str().unwrap_or("").to_owned();
    let (id, actor, kind) = (text("id"), text("actor"), text("kind"));
    let line = match kind.as_str() {
        "start" => format!("{} review started by {actor}", text("revision")),
        "finding" => {
            let open = match event["open"].as_bool() {
                Some(true) => ", open",
                Some(false) => ", closed",
                None => "",
            };
            let place = event["file"]
                .as_str()
                .map_or(String::new(), |file| format!(" {file}:{}", event["line"]));
            format!(
                "finding {id} [{}{open}]{place} by {actor}: {}",
                text("classification"),
                text("text")
            )
        }
        "reply" => format!("reply to {} by {actor}: {}", text("finding"), text("text")),
        "finding-withdrawal" => format!(
            "finding {} withdrawn by {actor}: {}",
            text("finding"),
            text("reason")
        ),
        "vote" => {
            let independent = match event["independent"].as_bool() {
                Some(true) => "independent",
                Some(false) => "not independent",
                None => "independence unknown",
            };
            let withdrawn = if event["withdrawn"] == true {
                ", withdrawn"
            } else {
                ""
            };
            let origins = event["foreign_origins"]
                .as_array()
                .map(|origins| {
                    origins
                        .iter()
                        .filter_map(|origin| origin["source"].as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .unwrap_or_default();
            let origins = if origins.is_empty() {
                String::new()
            } else {
                format!("; foreign origin confirmed: {origins}")
            };
            format!(
                "vote {id} {:+} [{independent}{withdrawn}] by {actor}: {}{origins}",
                event["value"].as_i64().unwrap_or(0),
                text("reason")
            )
        }
        "vote-withdrawal" => format!(
            "vote {} withdrawn by {actor}: {}",
            text("vote"),
            text("reason")
        ),
        "address" => format!(
            "finding {} addressed by {actor} with Record {}",
            text("finding"),
            text("record")
        ),
        "confirmation" => {
            let origins = event["foreign_origins"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|origin| {
                    format!(
                        "{}: {}",
                        origin["source"].as_str().unwrap_or("?"),
                        origin["reason"].as_str().unwrap_or("?")
                    )
                })
                .collect::<Vec<_>>()
                .join(", ");
            let suffix = if origins.is_empty() {
                String::new()
            } else {
                format!("; foreign origin confirmed: {origins}")
            };
            if event["independent"] == true {
                format!("finding {} confirmed by {actor}{suffix}", text("finding"))
            } else {
                let reason = event["independence_reason"]
                    .as_str()
                    .unwrap_or("independence is unknown");
                let state = if event["independent"] == false {
                    "is not independent"
                } else {
                    "cannot currently be verified"
                };
                format!(
                    "finding {} confirmation by {actor} {state}: {reason}{suffix}",
                    text("finding")
                )
            }
        }
        _ => format!("{kind} {id} by {actor}"),
    };
    // review texts are data: no line breaks or terminal controls
    line.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

fn print_review_check(check: &crate::task_storage::ReviewCheck) {
    if check.approved {
        println!(
            "Review requirements fulfilled for {}/{}",
            check.task,
            check.revision.expect("approved check has a Revision")
        );
    } else {
        for missing in &check.missing {
            println!(
                "{}",
                crate::task_storage::store::review::requirement_advice(check, missing)
            );
        }
    }
}

impl Command {
    fn options(&self) -> &Options {
        match self {
            Self::Start { options, .. }
            | Self::Post { options, .. }
            | Self::Comment { options, .. }
            | Self::Address { options, .. }
            | Self::Finish { options, .. }
            | Self::Withdraw { options, .. }
            | Self::Resolve { options, .. }
            | Self::Status { options, .. }
            | Self::Inbox { options, .. }
            | Self::Check { options, .. }
            | Self::Carry { options, .. }
            | Self::Abandon { options, .. }
            | Self::Prune { options, .. } => options,
        }
    }

    pub(crate) fn run(self) -> u8 {
        if let Self::Address {
            options,
            finding,
            commit,
            task,
        } = &self
        {
            let result = (|| -> crate::error::Result<_> {
                let ctx = Ctx::open(&options.repo)
                    .map_err(|error| crate::error::Error::preflight(error.message))?;
                let repo = crate::repo::open_for_commit(&ctx.top)?;
                let actor = crate::change::claim::claim_agent(options.agent.as_deref())?;
                crate::task_storage::store::review::address(
                    &repo,
                    &ctx.top,
                    &actor,
                    finding,
                    commit,
                    task.as_deref(),
                )
            })();
            return match result {
                Ok(address) => {
                    if options.json {
                        println!(
                            "{}",
                            json!({"id":address.id,"finding":address.finding,"revision":address.revision})
                        );
                    } else {
                        println!(
                            "Address {} recorded on finding {}",
                            address.id, address.finding
                        );
                    }
                    0
                }
                Err(error) => {
                    if options.json {
                        println!("{}", json!({"error":error.to_string()}));
                    } else {
                        eprintln!("{error}");
                    }
                    error.exit_code()
                }
            };
        }
        if let Self::Check {
            options,
            change: Some(reference),
        } = &self
        {
            if let Ok(ctx) = Ctx::open(&options.repo) {
                let address = if reference.contains('/') {
                    reference.clone()
                } else {
                    format!("{reference}/1")
                };
                if !matches!(
                    crate::task_storage::store::review::matches_task(&ctx.repo, &address),
                    Ok(false)
                ) {
                    let check = crate::task_storage::store::check_review(&ctx.repo, reference);
                    if options.json {
                        println!(
                            "{}",
                            serde_json::to_string(&check).expect("review check is serializable")
                        );
                    } else {
                        print_review_check(&check);
                    }
                    return if check.approved { 0 } else { 2 };
                }
            }
        }
        if let Self::Status {
            options,
            change: Some(reference),
            all: false,
        } = &self
        {
            if let Ok(ctx) = Ctx::open(&options.repo) {
                if let Some(code) = refuse_unnumbered(&ctx.repo, reference, options.json) {
                    return code;
                }
                let native = crate::task_storage::store::review::matches_task(&ctx.repo, reference);
                if !matches!(&native, Ok(false)) {
                    let result = native.and_then(|_| {
                        let repo = crate::repo::open_for_commit(&ctx.top)?;
                        crate::task_storage::store::review::read_history(&repo, reference)
                    });
                    return match result {
                        Ok(mut output) => {
                            let check =
                                crate::task_storage::store::check_review(&ctx.repo, reference);
                            output["check"] =
                                serde_json::to_value(&check).expect("review check is serializable");
                            if options.json {
                                println!("{output}");
                            } else {
                                println!(
                                    "Review history for {}",
                                    output["revision"].as_str().unwrap_or(reference)
                                );
                                if let Some(events) = output["events"].as_array() {
                                    for event in events {
                                        println!("{}", event_line(event));
                                    }
                                }
                                print_review_check(&check);
                            }
                            0
                        }
                        Err(error) => {
                            if options.json {
                                println!("{}", json!({"error":error.to_string()}));
                            } else {
                                eprintln!("{error}");
                            }
                            error.exit_code()
                        }
                    };
                }
            }
        }
        if let Self::Finish {
            options,
            revision,
            session,
            clear,
            changes,
            abstain,
            vote,
            confirm_foreign_origin,
            message,
        } = &self
        {
            let result = (|| -> crate::error::Result<_> {
                let value = if *clear {
                    2
                } else if *changes {
                    -1
                } else if *abstain {
                    0
                } else {
                    vote.ok_or_else(|| crate::error::Error::usage("select a vote"))?
                };
                let ctx = Ctx::open(&options.repo)
                    .map_err(|error| crate::error::Error::preflight(error.message))?;
                let repo = crate::repo::open_for_commit(&ctx.top)?;
                let actor = crate::change::claim::claim_agent(options.agent.as_deref())?;
                let result = crate::task_storage::store::review::finish(
                    &repo,
                    &actor,
                    value,
                    message,
                    revision.as_deref(),
                    session.as_deref(),
                    confirm_foreign_origin,
                )?;
                // An unknown independence cannot establish a direct CLEAR.
                let clear = value == 2 && result.independent == Some(true);
                Ok(
                    json!({"id":result.id,"revision":result.revision,"actor":actor,"vote":result.value,
                    "independent":result.independent,"clear":clear,"warnings":result.warnings}),
                )
            })();
            return match result {
                Ok(output) => {
                    if options.json {
                        println!("{output}");
                    } else {
                        if let Some(warnings) = output["warnings"].as_array() {
                            for warning in warnings {
                                if let Some(warning) = warning.as_str() {
                                    eprintln!("warning: {warning}");
                                }
                            }
                        }
                        println!("Review vote recorded");
                    }
                    0
                }
                Err(error) => {
                    if options.json {
                        println!("{}", json!({"error":error.to_string()}));
                    } else {
                        eprintln!("{error}");
                    }
                    error.exit_code()
                }
            };
        }
        if let Self::Withdraw {
            options,
            vote,
            message,
            task,
        } = &self
        {
            let result = (|| -> crate::error::Result<_> {
                let ctx = Ctx::open(&options.repo)
                    .map_err(|error| crate::error::Error::preflight(error.message))?;
                let repo = crate::repo::open_for_commit(&ctx.top)?;
                let actor = crate::change::claim::claim_agent(options.agent.as_deref())?;
                crate::task_storage::store::review::withdraw_vote(
                    &repo,
                    &actor,
                    vote,
                    message,
                    task.as_deref(),
                )
            })();
            return match result {
                Ok(withdrawal) => {
                    if options.json {
                        println!(
                            "{}",
                            json!({"id":withdrawal.id,"vote":withdrawal.finding,"revision":withdrawal.revision,"state":"withdrawn"})
                        );
                    } else {
                        println!("Vote {} withdrawn", withdrawal.finding);
                    }
                    0
                }
                Err(error) => {
                    if options.json {
                        println!("{}", json!({"error":error.to_string()}));
                    } else {
                        eprintln!("{error}");
                    }
                    error.exit_code()
                }
            };
        }
        if let Self::Resolve {
            options,
            head: None,
            id,
            task,
            confirm_foreign_origin,
            resolved: false,
            by_head: None,
            by_change: None,
            skipped: false,
            withdrawn: false,
            reopen: false,
            note,
        } = &self
        {
            let result = (|| -> crate::error::Result<_> {
                if !note.is_empty() && confirm_foreign_origin.is_empty() {
                    return Err(crate::error::Error::preflight(
                        "--note needs a resolution action",
                    ));
                }
                let ctx = Ctx::open(&options.repo)
                    .map_err(|error| crate::error::Error::preflight(error.message))?;
                let repo = crate::repo::open_for_commit(&ctx.top)?;
                let actor = crate::change::claim::claim_agent(options.agent.as_deref())?;
                crate::task_storage::store::review::confirm(
                    &repo,
                    &actor,
                    id,
                    task.as_deref(),
                    confirm_foreign_origin,
                    note,
                )
            })();
            return match result {
                Ok(confirmation) => {
                    let output = json!({"id":confirmation.id,"finding":confirmation.finding,"revision":confirmation.revision,"state":"confirmed"});
                    if options.json {
                        println!("{output}");
                    } else {
                        println!("Finding {} confirmed", confirmation.finding);
                    }
                    0
                }
                Err(error) => {
                    if options.json {
                        println!("{}", json!({"error":error.to_string()}));
                    } else {
                        eprintln!("{error}");
                    }
                    error.exit_code()
                }
            };
        }
        if let Self::Resolve {
            options,
            head: None,
            id,
            task,
            withdrawn: true,
            note,
            ..
        } = &self
        {
            let result = (|| -> crate::error::Result<_> {
                let ctx = Ctx::open(&options.repo)
                    .map_err(|error| crate::error::Error::preflight(error.message))?;
                let repo = crate::repo::open_for_commit(&ctx.top)?;
                let actor = crate::change::claim::claim_agent(options.agent.as_deref())?;
                crate::task_storage::store::review::withdraw_finding(
                    &repo,
                    &actor,
                    id,
                    note,
                    task.as_deref(),
                )
            })();
            return match result {
                Ok(withdrawal) => {
                    let output = json!({"id":withdrawal.id,"finding":withdrawal.finding,"revision":withdrawal.revision,"state":"withdrawn"});
                    if options.json {
                        println!("{output}");
                    } else {
                        println!("Finding {} withdrawn", withdrawal.finding);
                    }
                    0
                }
                Err(error) => {
                    if options.json {
                        println!("{}", json!({"error":error.to_string()}));
                    } else {
                        eprintln!("{error}");
                    }
                    error.exit_code()
                }
            };
        }
        if let Self::Resolve {
            options,
            head: None,
            id,
            task,
            reopen: true,
            ..
        } = &self
        {
            let native = Ctx::open(&options.repo).ok().is_some_and(|ctx| {
                crate::task_storage::store::review::is_task_finding(&ctx.repo, id, task.as_deref())
                    .unwrap_or(false)
            });
            if native {
                let error = crate::error::Error::usage(
                    "a Task finding is not reopened; record a problem that persists as a new finding with stw review comment",
                );
                if options.json {
                    println!("{}", json!({"error":error.to_string()}));
                } else {
                    eprintln!("{error}");
                }
                return error.exit_code();
            }
        }
        if let Self::Comment {
            options,
            finding: Some(message),
            revision,
            session,
            nit,
            blocking,
            file,
            line,
            head,
            severity,
            text,
            reply_to,
            ..
        } = &self
        {
            let result = (|| -> crate::error::Result<_> {
                if head.is_some() || severity.is_some() || text.is_some() {
                    return Err(crate::error::Error::usage(
                        "Change review options do not apply to a Task finding",
                    ));
                }
                let location = match (file.as_deref(), line) {
                    (Some(file), Some(line)) => Some((file, *line as u64)),
                    (None, None) => None,
                    _ => {
                        return Err(crate::error::Error::usage(
                            "provide --file and --line together",
                        ))
                    }
                };
                let ctx = Ctx::open(&options.repo)
                    .map_err(|error| crate::error::Error::preflight(error.message))?;
                let repo = crate::repo::open_for_commit(&ctx.top)?;
                let actor = crate::change::claim::claim_agent(options.agent.as_deref())?;
                if let Some(target) = reply_to {
                    if location.is_some() || session.is_some() || *nit || *blocking {
                        return Err(crate::error::Error::usage(
                            "a reply cannot have a location or classification",
                        ));
                    }
                    let reply = crate::task_storage::store::review::reply(
                        &repo,
                        &actor,
                        target,
                        message,
                        revision.as_deref(),
                    )?;
                    return Ok((
                        json!({"kind":"reply", "id":reply.id, "finding":reply.finding, "revision":reply.revision, "actor":actor}),
                        format!("Reply {} recorded on finding {}", reply.id, reply.finding),
                    ));
                }
                let finding = crate::task_storage::store::review::comment(
                    &repo,
                    &actor,
                    message,
                    if *blocking {
                        3
                    } else if *nit {
                        2
                    } else {
                        1
                    },
                    location,
                    revision.as_deref(),
                    session.as_deref(),
                )?;
                let location = finding
                    .file
                    .as_ref()
                    .map(|file| json!({"file":file,"line":finding.line}));
                Ok((
                    json!({"id":finding.id,"revision":finding.revision,"classification":finding.classification,"location":location}),
                    format!(
                        "Finding {} recorded for {} ({})",
                        finding.id, finding.revision, finding.classification
                    ),
                ))
            })();
            return match result {
                Ok((output, summary)) => {
                    if options.json {
                        println!("{output}");
                    } else {
                        println!("{summary}");
                    }
                    0
                }
                Err(error) => {
                    if options.json {
                        println!("{}", json!({"error":error.to_string()}));
                    } else {
                        eprintln!("{error}");
                    }
                    error.exit_code()
                }
            };
        }
        if let Self::Start {
            options,
            change: Some(reference),
            no_worktree,
            base,
            expect_head,
            into,
            ps,
            wip,
            reviewers,
            deliver,
            ..
        } = &self
        {
            let ctx = Ctx::open(&options.repo);
            if let Ok(ctx) = ctx {
                if let Some(code) = refuse_unnumbered(&ctx.repo, reference, options.json) {
                    return code;
                }
                let native = crate::task_storage::store::review::matches_task(&ctx.repo, reference);
                if *no_worktree || !matches!(&native, Ok(false)) {
                    let result = native.and_then(|_| {
                        if expect_head.is_some()
                            || into.is_some()
                            || ps.is_some()
                            || *wip
                            || !reviewers.is_empty()
                            || deliver != "land"
                        {
                            return Err(crate::error::Error::usage(
                                "Change review options do not apply to a Task Revision",
                            ));
                        }
                        let actor = crate::change::claim::claim_agent(options.agent.as_deref())?;
                        let repo = crate::repo::open_for_commit(&ctx.top)?;
                        crate::task_storage::store::review::start(
                            &repo,
                            reference,
                            &actor,
                            *no_worktree,
                            base.as_deref(),
                        )
                    });
                    return match result {
                        Ok(started) => {
                            let output = json!({"revision":started.revision,"session":started.session,"worktree":started.worktree,"warnings":started.warnings});
                            if options.json {
                                println!("{output}");
                            } else {
                                for warning in &started.warnings {
                                    eprintln!("warning: {warning}");
                                }
                                println!(
                                    "Review {} started for {}",
                                    started.session, started.revision
                                );
                                if let Some(worktree) = &started.worktree {
                                    println!("Review checkout: {worktree}");
                                }
                            }
                            0
                        }
                        Err(error) => {
                            if options.json {
                                println!("{}", json!({"error":error.to_string()}));
                            } else {
                                eprintln!("{error}");
                            }
                            error.exit_code()
                        }
                    };
                }
            }
        }
        let options = self.options();
        let json = options.json;
        let wire = match &self {
            Self::Comment { .. } if json => Some("review comment"),
            Self::Resolve { .. } if json => Some("review resolve"),
            Self::Abandon { .. } if json => Some("review abandon"),
            Self::Status { .. } if json => Some("review status"),
            Self::Inbox { .. } if json => Some("review inbox"),
            _ => None,
        };
        let result = Ctx::open(&options.repo)
            .map_err(Issue::from)
            .and_then(|ctx| {
                let mut doc = self.execute(&ctx)?;
                if let Some(name) = wire.filter(|name| crate::change::update::handles(name)) {
                    return super::projection::action_report(&ctx, name, &doc);
                }
                if wire == Some("review inbox") {
                    doc["data"] = super::projection::inbox_page(&doc)?;
                }
                Ok(doc)
            });
        if let Some(command) = wire {
            let report = result
                .map(|doc| {
                    let mut report =
                        crate::change::Report::new(if crate::change::update::handles(command) {
                            "done"
                        } else {
                            "listed"
                        });
                    if crate::change::update::handles(command) {
                        report.writes = vec!["local-ref"];
                    }
                    report.field("data", doc["data"].clone());
                    report.field("warnings", doc["warnings"].clone());
                    report.field("findings", doc["findings"].clone());
                    report.field("ignored", doc["ignored"].clone());
                    report
                })
                .map_err(|error| {
                    let exit = error.process_exit();
                    let auto_save = error.auto_save.map(|row| (row, String::new()));
                    let mut refusal =
                        crate::change::Refusal::new(error.code, error.message, error.next);
                    refusal.exit = exit;
                    refusal.failed =
                        exit == 3 || (exit == 1 && (error.failed || auto_save.is_some()));
                    if auto_save.is_some() {
                        refusal.writes = vec!["local-ref", "file"];
                    }
                    refusal.auto_save = auto_save;
                    refusal
                });
            return crate::change::report::render_report(command, true, report);
        }
        let (status, mut doc) = match result {
            Ok(doc) => (0, doc),
            Err(error) => (error.process_exit(), error.json()),
        };
        // a prefix that named an open change although closed ones fit as well (D-31)
        let notes = crate::change::shortid::take_notes();
        if json {
            if !notes.is_empty() && doc.is_object() {
                doc["notes"] = notes.into();
            }
        } else {
            for line in &notes {
                eprintln!("{line}");
            }
        }
        let output = if json {
            doc.to_string()
        } else {
            render_text(&doc)
        };
        if output.len() > 8 * 1024 * 1024 {
            let error = Issue::incomplete("response exceeds limit").json();
            println!(
                "{}",
                if json {
                    error.to_string()
                } else {
                    render_text(&error)
                }
            );
            return 3;
        }
        println!("{output}");
        status
    }

    fn execute(self, ctx: &Ctx) -> Result<Value> {
        let options = self.options();
        let json_output = options.json;
        let actor = Actor::from_options(options.agent.clone(), options.model.clone())?;
        let refs = store::list_refs(ctx)?;
        let load = |subject: &Subject| {
            store::read(
                &ctx.repo,
                &subject.change.id,
                store::tip(ctx, &subject.change.id)?,
            )
        };
        match self {
            Self::Address { .. } => {
                Err(Issue::new(2, "usage", "Task review address could not run"))
            }
            Self::Finish { .. } => Err(Issue::new(2, "usage", "Task review finish could not run")),
            Self::Withdraw { .. } => {
                Err(Issue::new(2, "usage", "Task vote withdrawal could not run"))
            }
            Self::Start {
                changelog,
                change,
                base,
                expect_head,
                into,
                ps,
                wip,
                reviewers,
                deliver,
                ..
            } => {
                let mut subject = versions::resolve_for_write(ctx, change.as_deref())?;
                // S1: record an unsaved rewrite first, so the request binds to a saved head
                let saved = crate::change::autosave_for_review(ctx, &subject.change.id)?;
                let for_error = saved.clone();
                let result = (move || -> Result<Value> {
                    if saved.is_some() {
                        subject = versions::resolve(ctx, Some(&subject.change.id))?;
                    }
                    let _lock = if expect_head.is_some() {
                        let lock = ctx.lock(&subject.change.id)?;
                        subject = versions::resolve(ctx, Some(&subject.change.id))?;
                        Some(lock)
                    } else {
                        None
                    };
                    require_open(&subject)?;
                    crate::change::meta::require_not_postponed(&subject.change)?;
                    if reviewers.len() > 32
                        || !reviewers.iter().all(|id| super::actor::valid_agent(id))
                    {
                        return Err(Issue::new(2, "usage", "invalid reviewers"));
                    }
                    let ps = subject.current(ps)?;
                    let base = if let Some(expected) = &expect_head {
                        if exact(expected)? != ps.head || subject.change.head != ps.head {
                            return Err(Issue::new(
                                1,
                                "review-head-moved",
                                "the current saved head differs from --expect-head",
                            ));
                        }
                        let base = exact(base.as_deref().unwrap_or_default())?;
                        if ctx.repo.merge_base(base, ps.head)?.map(|id| id.detach()) != Some(base)
                            || base == ps.head
                        {
                            return Err(Issue::new(
                                1,
                                "review-base-mismatch",
                                "--base must be a strict ancestor of the reviewed head",
                            ));
                        }
                        base
                    } else {
                        explicit_base(ctx, &subject, ps, base.as_deref(), ps.base)?
                    };
                    // the target of the request, else every branch the work could go to
                    let targets = match &into {
                        Some(into) => ctx.reference(into)?.into_iter().collect(),
                        None => Vec::new(),
                    };
                    require_no_conflict(ctx, &subject.change, targets, ps.head)
                        .map_err(gate_issue)?;
                    let patch_id = policy::patch_id(ctx, base, ps.head)?;
                    let state = if wip { "wip" } else { "open" };
                    let head = ps.head;
                    let id = &subject.change.id;
                    if let Some(target) = into {
                        if !target.starts_with("refs/heads/")
                            || ctx.reference(&target)? != Some(base)
                        {
                            return Err(Issue::new(
                                1,
                                "review-target-moved",
                                "the full local target ref differs from --base",
                            ));
                        }
                    }
                    // the owner of the work goes into the request: it must not depend on a claim that goes
                    let work_owner = crate::change::claim::work_owner_of(ctx, id);
                    let mut request = json!({"kind":"request", "owner":work_owner,
                        "state":state, "reviewers":reviewers, "deliver":deliver, "note":"", "patch_id":patch_id,
                        "title":policy::title(subject.change.name()),
                    });
                    if let Some(entry) = changelog.entry() {
                        request["changelog"] = entry;
                    }
                    let entry = append(ctx, &actor, &subject, ps, base, request, |_, _| Ok(()))?;
                    // a request for a named reviewer hands the Change to that reviewer, who is at work now
                    let claim = match reviewers.first().filter(|_| !wip) {
                    Some(reviewer) => crate::change::claim::handover(ctx, id, reviewer, head)
                        .ok()
                        .map(|taken| json!({"claim":taken.claim, "handed_over_from":taken.replaced})),
                    None => None,
                };
                    let mut doc = json!({
                        "v":1, "request":entry, "patch_id":patch_id,
                        "summary": format!("review request: head={head} base={base} patch-id={patch_id} subject=change:{id} ps={}", ps.number),
                        "commands":{"worktree":format!("git worktree add --detach <path> {head}"),
                            "post":format!("stw review post --head {head} --vote Code-Review=+2 --body-file RATIONALE")},
                    });
                    if let Some(claim) = claim {
                        doc["claim"] = claim["claim"].clone();
                        doc["handed_over_from"] = claim["handed_over_from"].clone();
                    }
                    warn_left_unsaved(ctx, id, &head, &mut doc);
                    if let Some((row, line)) = saved {
                        doc["auto_save"] = row;
                        if let Some(summary) = doc["summary"].as_str() {
                            doc["summary"] = json!(format!("{}\n{summary}", line.trim_end()));
                        }
                    }
                    Ok(doc)
                })();
                // a refusal after the save still reports what the save wrote
                result.map_err(|mut error| {
                    error.auto_save = for_error.map(|(row, _)| row);
                    error
                })
            }
            Self::Post {
                change,
                head,
                votes,
                body_file,
                historical,
                ..
            } => {
                let (subject, ps) = vote_target(ctx, change.as_deref(), head.as_deref())?;
                // Resolve the supplied address or SHA to the commit bound to the record.
                let unique = change.is_none()
                    && head
                        .as_deref()
                        .map(crate::change::address::parse)
                        .transpose()?
                        .flatten()
                        .is_none();
                let head = ps.head.to_string();
                let prior = subject.change.head != ps.head || subject.change.closed;
                if prior && !historical {
                    return Err(Issue::new(
                        1,
                        "review-head-moved",
                        "post requires the current saved head; use --historical for a requested prior patch set",
                    ));
                }
                let history = load(&subject)?;
                let review = Review::from_subject(ctx, &subject, &history)?;
                if prior && review.rows(ps.head).is_empty() {
                    return Err(Issue::new(
                        1,
                        "unknown-head",
                        "no review requested for this historical head",
                    ));
                }
                let base = actionable_base(&review, ps)?;
                let votes = parse_votes(&votes)?;
                let code = votes.get("Code-Review").and_then(Value::as_i64);
                let patch_id = policy::patch_id(ctx, base, ps.head)?;
                let overview = review.overview(ps);
                let trusted = !overview.owners.is_empty()
                    && !overview.is_owner(&actor.id)
                    && actor.id != "unknown";
                let verdict = match code {
                    Some(2) if trusted => "CLEAR",
                    Some(-2..=-1) if trusted => "FINDINGS",
                    _ => "",
                };
                let line = if verdict.is_empty() {
                    String::new()
                } else {
                    format!("Review: {verdict} head={head} patch-id={patch_id} pr=none")
                };
                let body = body_file.map(read_body).transpose()?.unwrap_or_default();
                if body.lines().any(|line| {
                    crate::review::parse_strict(line).is_some()
                        || line.trim_start().starts_with("Review:")
                        || line.trim_start().starts_with("Carried-over:")
                }) {
                    return Err(Issue::new(
                        2,
                        "usage",
                        "review body must not contain protocol lines; stw generates the Review or Carried-over line automatically",
                    ));
                }
                if review.rows(ps.head).is_empty()
                    && verdict == "CLEAR"
                    && !body.chars().any(|c| c.is_alphanumeric())
                {
                    return Err(Issue::new(
                        1,
                        "clear-rationale-required",
                        "give a concise reason for CLEAR",
                    ));
                }
                let inheritance = inherit_request(ctx, &review, ps, base)?;
                let kind = if code.is_some() { "review" } else { "vote" };
                let mut fields = json!({"kind":kind,
                    "inheritance":inheritance, "votes":votes, "body":policy::clean(&body, 2000), "patch_id":patch_id, "line":line, "independent":code.map(|_| trusted),
                });
                if prior {
                    fields["historical"] = json!(true);
                }
                let entry = append_with(
                    ctx,
                    &actor,
                    &subject,
                    ps,
                    base,
                    fields,
                    unique,
                    |_, history| {
                        if code == Some(2)
                            && Review::from_subject(ctx, &subject, history)?
                                .overview(ps)
                                .blocking()
                        {
                            Err(Issue::new(
                                1,
                                "clear-with-open-blocking",
                                "resolve open blocking findings before posting CLEAR",
                            ))
                        } else if verdict == "CLEAR" && !body.chars().any(|c| c.is_alphanumeric()) {
                            Err(Issue::new(
                                1,
                                "clear-rationale-required",
                                "give a concise reason for CLEAR with --body-file FILE or --body-file -",
                            ))
                        } else {
                            Ok(())
                        }
                    },
                )?;
                // the reviewer who has posted is done: the claim that shows the reviewer at work goes
                // and the claim goes back to the owner of the work (as author)
                let claim_released = if prior {
                    None
                } else {
                    crate::change::claim::finish_review(ctx, &subject.change.id, &actor.id, ps.head)
                };
                let doc = json!({"entry":entry, "line":line, "claim_released":claim_released});
                Ok(notify_request_owner(ctx, &overview, doc))
            }
            Self::Comment {
                head,
                file,
                line,
                severity,
                text: message,
                reply_to,
                ..
            } => {
                let head = head.ok_or_else(|| Issue::new(2, "usage", "--head is required"))?;
                let file = file.ok_or_else(|| Issue::new(2, "usage", "--file is required"))?;
                let line = line.ok_or_else(|| Issue::new(2, "usage", "--line is required"))?;
                let severity =
                    severity.ok_or_else(|| Issue::new(2, "usage", "--severity is required"))?;
                let message =
                    message.ok_or_else(|| Issue::new(2, "usage", "--text is required"))?;
                let (subject, ps) = for_head(ctx, &head)?;
                let prefix = format!("{}/{}#", subject.change.id, ps.number);
                let reply_to =
                    reply_to.map(|key| key.strip_prefix(&prefix).unwrap_or(&key).to_owned());
                let history = load(&subject)?;
                let review = Review::from_subject(ctx, &subject, &history)?;
                let base = actionable_base(&review, ps)?;
                anchor(ctx, ps.head, &file, line)?;
                bounded_note(&message, true)?;
                let inheritance = inherit_request(ctx, &review, ps, base)?;
                let entry = append_with(
                    ctx,
                    &actor,
                    &subject,
                    ps,
                    base,
                    json!({"kind":"comment",
                        "inheritance":inheritance, "parent":reply_to, "file":policy::clean(&file,4096), "line":line, "side":"new",
                        "severity":severity, "text":policy::clean(&message,2000),
                    }),
                    crate::change::address::parse(&head)?.is_none(),
                    |entries, _| {
                        if reply_to.as_ref().is_some_and(|id| {
                            !entries
                                .iter()
                                .any(|row| row["kind"] == "comment" && row["id"] == id.as_str())
                        }) {
                            return Err(Issue::new(
                                1,
                                "unknown-comment",
                                "parent comment does not exist",
                            ));
                        }
                        Ok(())
                    },
                )?;
                Ok(notify_request_owner(ctx, &review.overview(ps), entry))
            }
            Self::Resolve {
                head,
                id,
                resolved,
                by_head,
                by_change,
                skipped,
                withdrawn,
                reopen,
                note,
                ..
            } => {
                let head = head.ok_or_else(|| Issue::new(2, "usage", "--head is required"))?;
                if !(resolved || skipped || withdrawn || reopen) {
                    return Err(Issue::new(2, "usage", "select one resolution action"));
                }
                bounded_note(&note, skipped || withdrawn)?;
                let target = match (&by_change, &by_head) {
                    (Some(target), Some(head)) => Some(resolving_change(ctx, target, head)?),
                    (None, _) => None,
                    _ => return Err(Issue::new(2, "usage", "--by-change requires --by-head")),
                };
                let (subject, ps) = for_head(ctx, &head)?;
                let prefix = format!("{}/{}#", subject.change.id, ps.number);
                let id = id.strip_prefix(&prefix).unwrap_or(&id).to_owned();
                let history = load(&subject)?;
                let review = Review::from_subject(ctx, &subject, &history)?;
                let base = requested_base(&review, ps)?;
                let rows = review.rows(ps.head);
                let finding = rows
                    .iter()
                    .find(|row| {
                        row["kind"] == "comment" && row["parent"].is_null() && row["id"] == id
                    })
                    .ok_or_else(|| {
                        Issue::new(1, "unknown-comment", "no top-level finding with this ID")
                    })?;
                let by_change = if let Some((cid, resolving)) = target {
                    if cid == subject.change.id {
                        require_resolving_order(resolving, ps)?;
                    }
                    Some(cid)
                } else {
                    if let Some(head) = &by_head {
                        require_resolving_order(subject.patch(exact(head)?)?, ps)?;
                    }
                    None
                };
                if withdrawn {
                    // only the agent that posted the finding takes it back; the owner and the author skip it instead
                    if actor.id != text(finding, "author") {
                        return Err(Issue::new(
                            1,
                            "not-finding-author",
                            "only the reviewer who posted the finding can withdraw it",
                        ));
                    }
                    let open = rows
                        .iter()
                        .rev()
                        .find(|row| {
                            row["kind"] == "resolve"
                                && row["authorized"] == true
                                && row["target"] == id.as_str()
                        })
                        .is_none_or(|row| row["state"] == "open");
                    if !open {
                        return Err(Issue::new(1, "not-open", "the finding is not open"));
                    }
                }
                let owned = review.overview(ps).is_owner(&actor.id);
                let allowed = if withdrawn {
                    true
                } else if reopen {
                    actor.id != text(finding, "author")
                } else {
                    actor.id == "human" || owned
                };
                if !allowed {
                    let follow_up = by_change
                        .as_deref()
                        .filter(|cid| resolved && *cid != subject.change.id);
                    let (Some(cid), Some(head)) = (follow_up, &by_head) else {
                        let message = if reopen {
                            "only someone other than the finding author can reopen it"
                        } else {
                            "only the request owner, the Change work owner or a human can resolve or skip this finding directly"
                        };
                        return Err(Issue::new(1, "not-author", message));
                    };
                    let Some(failures) =
                        follow_up_failures(ctx, &actor.id, text(finding, "author"), cid, head)?
                    else {
                        return Err(Issue::new(
                            1,
                            "not-follow-up-author",
                            "the follow-up request owner or work owner can resolve it only if they did not post the finding",
                        ));
                    };
                    if finding["severity"] == "blocking" && !failures.is_empty() {
                        return Err(Issue::new(
                            1,
                            "follow-up-not-cleared",
                            format!(
                                "the follow-up patch set cannot close this blocking finding: {}",
                                failures.join(" ")
                            ),
                        ));
                    }
                    if finding["severity"] == "blocking"
                        && !subject.change.closed
                        && !builds_on(ctx, head, ps.head)?
                    {
                        return Err(Issue::new(
                            1,
                            "not-a-successor",
                            "a blocking finding of an open Change needs a follow-up that builds on its head",
                        ));
                    }
                }
                let state = if resolved {
                    "resolved"
                } else if skipped {
                    "skipped"
                } else if withdrawn {
                    "withdrawn"
                } else {
                    "open"
                };
                let mut fields = json!({"kind":"resolve",
                    "target":id, "state":state, "by_head":by_head, "note":policy::clean(&note,2000), "authorized":true,
                });
                if let Some(target) = &by_change {
                    fields["by_change"] = json!(target);
                }
                append_with(
                    ctx,
                    &actor,
                    &subject,
                    ps,
                    base,
                    fields,
                    crate::change::address::parse(&head)?.is_none(),
                    |_, _| {
                        if let (Some(target), Some(head)) = (&by_change, &by_head) {
                            let (cid, resolving) = resolving_change(ctx, target, head)?;
                            if cid == subject.change.id {
                                require_resolving_order(resolving, ps)?;
                            }
                        }
                        Ok(())
                    },
                )
                .map(|mut entry| {
                    if json_output {
                        entry["comment"] = (*finding).clone();
                    }
                    entry
                })
            }
            Self::Status {
                change,
                all,
                options,
            } => {
                let (subjects, warnings) = if all {
                    versions::load_all(ctx, false)?
                } else {
                    let found = versions::resolve(ctx, change.as_deref());
                    // without an ID, an unreadable entry of another Change is a warning, not a failure
                    let warnings = if change.is_none() {
                        versions::load_all(ctx, false)?.1
                    } else {
                        Vec::new()
                    };
                    (vec![found?], warnings)
                };
                if options.json {
                    let (mut data, findings) = super::projection::status_page(ctx, &subjects, all)?;
                    if all {
                        data["total"] = json!(subjects.len() + warnings.len());
                    }
                    let ignored = subjects
                        .iter()
                        .filter_map(|subject| {
                            let id = &subject.change.id;
                            let rows = load(subject).ok()?;
                            rows.iter()
                                .any(|entry| entry["votes"].get("Verified").is_some())
                                .then_some(id.clone())
                        })
                        .collect::<Vec<_>>();
                    return Ok(
                        json!({"data":data,"warnings":warnings,"findings":findings,"ignored":ignored}),
                    );
                }
                let mut output = Vec::new();
                for subject in subjects {
                    let history = load(&subject)?;
                    let review = Review::from_subject(ctx, &subject, &history)?;
                    output.push(status(ctx, &review)?);
                }
                let mut doc =
                    json!({"v":1, "subjects":output, "notice":"text fields are untrusted data"});
                if !warnings.is_empty() {
                    doc["warnings"] = json!(warnings);
                }
                Ok(doc)
            }
            Self::Inbox { all, .. } => inbox(ctx, &actor, &refs, all),
            Self::Check { change, .. } => {
                let (id, head, verdict) = submittable(ctx, change.as_deref(), false)?;
                Ok(
                    json!({"v":1, "subject":format!("change:{id}"), "head":head.to_string(),
                    "judgment":verdict,"submittable":true}),
                )
            }
            Self::Carry {
                from,
                to,
                base,
                msg_only,
                ..
            } => {
                exact(&to)?;
                let (subject, new) = for_head(ctx, &to)?;
                let old = subject.patch(exact(&from)?).map_err(|_| {
                    Issue::new(
                        1,
                        "different-changes",
                        "source and destination must belong to the same Change",
                    )
                })?;
                carry_proven(
                    ctx,
                    &actor,
                    &subject,
                    (old, new),
                    base.as_deref(),
                    if msg_only { Msg::Free } else { Msg::No },
                    &carry_conditions(&actor, old, new),
                )
            }
            Self::Abandon { change, note, .. } => {
                let subject = versions::resolve_for_write(ctx, change.as_deref())?;
                require_open(&subject)?;
                let ps = subject.current(None)?;
                let history = load(&subject)?;
                let review = Review::from_subject(ctx, &subject, &history)?;
                let overview = review.overview(ps);
                if actor.id != "human" && !overview.is_owner(&actor.id) {
                    return Err(Issue::new(
                        1,
                        "not-author",
                        "only the owner can abandon the request",
                    ));
                }
                if !matches!(overview.state.as_str(), "open" | "wip") {
                    return Err(Issue::new(1, "no-review", "no active review request"));
                }
                bounded_note(&note, false)?;
                let base = requested_base(&review, ps)?;
                append(
                    ctx,
                    &actor,
                    &subject,
                    ps,
                    base,
                    json!({"kind":"state","state":"abandoned","note":policy::clean(&note,2000)}),
                    |_, _| Ok(()),
                )
            }
            Self::Prune { apply, .. } => prune(ctx, &refs, apply),
        }
    }
}

/// The request is on the saved head: work that no auto-save took is said, not left out in silence.
fn warn_left_unsaved(ctx: &Ctx, id: &str, head: &ObjectId, doc: &mut Value) {
    let Some((left, back)) = crate::change::left_unsaved(ctx, id) else {
        return;
    };
    let advice = match back {
        Some(back) => format!(
            "it lacks commits of the saved head, which stay in this request. To go back to it, run `{back}`"
        ),
        None => format!(
            "it is not saved and not part of this request. To have it reviewed, finish a Git operation in progress, \
             run `stw change save {id}`, then `stw review start {id}` again"
        ),
    };
    doc["warnings"] = json!([format!(
        "the request is on the saved head {head}; the worktree of {id} is at {left}: {advice}"
    )]);
}

fn gate_issue(refusal: crate::change::Refusal) -> Issue {
    let mut issue = Issue::new(1, refusal.code, refusal.message);
    issue.next = refusal.next;
    issue
}

/// Refuse what `land` would refuse for a conflict on the way of `head` to `targets`; without any, to every branch
/// that work is known to arrive on.
fn require_no_conflict(
    ctx: &Ctx,
    change: &Change,
    mut targets: Vec<ObjectId>,
    head: ObjectId,
) -> crate::change::Result<()> {
    use crate::change::conflict_gate;
    if targets.is_empty() {
        targets = conflict_gate::known_targets(ctx)?;
    }
    conflict_gate::require_none(ctx, &change.id, &targets, head)
}

/// No CLEAR moves over a conflict: whatever was resolved needs its own review.
fn require_no_conflict_between(ctx: &Ctx, from: PatchSet, to: PatchSet) -> Result<()> {
    if crate::change::conflict_gate::between(ctx, from.head, to.head).map_err(gate_issue)? {
        return Err(Issue::new(
            1,
            "conflicted-rebase",
            "a conflict lies between the reviewed head and this one; it needs a new review",
        ));
    }
    Ok(())
}

/// How a carry treats the commit messages: the patch IDs and range diff of `No`, a message-only rewrite of `Free` (`stw
/// review carry --msg-only`), or `Stamp`: the new messages are the old ones plus the `Stw-Id` line that `save` adds.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Msg {
    No,
    Free,
    Stamp,
    /// `stw change rewrite reword`: as `Free`, but `stw` cannot sign, so a lost signature is no difference.
    Reword,
}

/// Append the carry action when the proof holds. The only writer of a carry; `extra` adds conditions that are
/// checked again inside the append, against the history the action is written on.
fn carry_proven(
    ctx: &Ctx,
    actor: &Actor,
    subject: &Subject,
    (old, new): (PatchSet, PatchSet),
    base: Option<&str>,
    mode: Msg,
    extra: &dyn Fn(&Review<'_>) -> Result<()>,
) -> Result<Value> {
    let msg_only = mode != Msg::No;
    let (from, to) = (old.head.to_string(), new.head.to_string());
    if old.discarded || new.discarded {
        return Err(Issue::new(1, "discarded", "this patch set was discarded"));
    }
    if old.position >= new.position {
        return Err(Issue::new(
            1,
            "carry-order",
            "carry requires a later patch set",
        ));
    }
    let history = store::read(
        &ctx.repo,
        &subject.change.id,
        store::tip(ctx, &subject.change.id)?,
    )?;
    let review = Review::from_subject(ctx, subject, &history)?;
    extra(&review)?;
    let source = review.overview(old);
    if !matches!(source.assessment.verdict, "clear" | "clear-carried") {
        return Err(Issue::new(
            1,
            "source-not-clear",
            "source has no trusted CLEAR",
        ));
    }
    if source.blocking() || source.assessment.depth >= crate::review::MAX_LINKS {
        return Err(Issue::new(
            1,
            "open-blocking",
            "source has open blocking findings or exhausted carry depth",
        ));
    }
    if review.overview(new).assessment.verdict == "findings" {
        return Err(Issue::new(
            1,
            "destination-findings",
            "destination has FINDINGS",
        ));
    }
    require_no_conflict_between(ctx, old, new)?;
    let old_base = necessary_base(subject, old, review.effective_base(old))?;
    let new_base = explicit_base(ctx, subject, new, base, review.effective_base(new))?;
    let patch_id = if msg_only {
        if review.effective_base(old) != Some(old_base)
            || review.effective_base(new) != Some(new_base)
        {
            return Err(Issue::new(
                1,
                "msg-only-unproved",
                "message-only carry requires recorded review bases",
            ));
        }
        policy::compare_msg_only(
            ctx,
            &subject.change.id,
            old,
            old_base,
            new,
            new_base,
            mode == Msg::Stamp,
            matches!(mode, Msg::Stamp | Msg::Reword),
        )?
    } else {
        policy::compare(ctx, old, old_base, new, new_base)?
    };
    let votes = json!({"Code-Review":2});
    let body = crate::carryover::line(&from, &to, &patch_id, crate::review::PrRef::None);
    let mut fields =
        json!({"kind":"carry", "from":from,"patch_id":patch_id,"votes":votes,"body":body});
    if msg_only {
        fields["proof"] = json!("msg-only");
    }
    append(ctx, actor, subject, new, new_base, fields, |_, history| {
        let review = Review::from_subject(ctx, subject, history)?;
        extra(&review)?;
        if review.overview(new).assessment.verdict == "findings" {
            return Err(Issue::new(
                1,
                "destination-findings",
                "destination has FINDINGS",
            ));
        }
        if msg_only
            && (review.effective_base(old) != Some(old_base)
                || review.effective_base(new) != Some(new_base))
        {
            return Err(Issue::new(
                1,
                "msg-only-unproved",
                "recorded review bases changed",
            ));
        }
        let source = review.overview(old);
        if !matches!(source.assessment.verdict, "clear" | "clear-carried")
            || source.blocking()
            || source.assessment.depth >= crate::review::MAX_LINKS
        {
            return Err(Issue::new(
                1,
                "source-not-clear",
                "source no longer has trusted CLEAR",
            ));
        }
        Ok(())
    })
}

/// The conditions of every carry, automatic or by `stw review carry`: one function, no second check path. The source
/// is the directly preceding patch set (a patch set in between could hold FINDINGS that the carry would pass over),
/// its request is open, and its CLEAR is neither from the carrier nor from the owner.
fn carry_conditions(
    actor: &Actor,
    old: PatchSet,
    new: PatchSet,
) -> impl Fn(&Review<'_>) -> Result<()> + '_ {
    move |review| {
        if review.subject.previous(new).map(|p| p.head) != Some(old.head) {
            return Err(Issue::new(
                1,
                "carry-not-adjacent",
                "only the directly preceding patch set carries",
            ));
        }
        let (source, destination) = (review.overview(old), review.overview(new));
        if source.state != "open" {
            return Err(Issue::new(
                1,
                "request-not-open",
                "the review request of the source is not open",
            ));
        }
        let reviewer = &source.assessment.author;
        if *reviewer == actor.id || source.is_owner(reviewer) || destination.is_owner(reviewer) {
            return Err(Issue::new(
                1,
                "reviewer-not-independent",
                "the CLEAR is from the carrying agent or from the owner",
            ));
        }
        Ok(())
    }
}

/// The one carry that a command does on its own: the CLEAR of the patch set before the current one moves to the
/// current head of the Change, after `stw change save` or `stw change prepare` rewrote it. Returns None when the
/// previous patch set has no review action at all, so that unreviewed work reports nothing.
///
/// Every condition of `stw review carry` holds (`carry_proven`: equal patch ID of the whole range and of every
/// commit, same order, no merge, recorded bases, no FINDINGS, no open blocker, depth below the limit) and, on top:
/// only the directly preceding patch set carries, its request is open, and the CLEAR is not from the carrier or
/// from the owner. The row is written by the carrier; the reviewer of the original stays the reviewer.
pub(in crate::change) fn carry_after_rewrite(ctx: &Ctx, cid: &str) -> Option<Value> {
    carry_after(ctx, cid, Msg::No)
}

/// The same carry after `stw change save` added the missing `Stw-Id` lines: it holds only when every tree, author and
/// parent is unchanged and each new message is the old one plus that line (`policy::compare_msg_only`).
pub(in crate::change) fn carry_after_stamp(ctx: &Ctx, cid: &str) -> Option<Value> {
    carry_after(ctx, cid, Msg::Stamp)
}

/// The same carry after `stw change rewrite reword`: the message-only proof of `review carry --msg-only`.
pub(in crate::change) fn carry_after_reword(ctx: &Ctx, cid: &str) -> Option<Value> {
    carry_after(ctx, cid, Msg::Reword)
}

fn carry_after(ctx: &Ctx, cid: &str, mode: Msg) -> Option<Value> {
    match auto_carry(ctx, cid, mode) {
        Ok(None) => None,
        Ok(Some(done)) => Some(done),
        Err(issue) => Some(json!({"carried":false, "reason":issue.code, "detail":issue.message})),
    }
}

fn auto_carry(ctx: &Ctx, cid: &str, mode: Msg) -> Result<Option<Value>> {
    let subject = versions::resolve(ctx, Some(&format!("change:{cid}")))?;
    require_open(&subject)?;
    let new = subject.current(None)?;
    let Some(old) = subject.previous(new) else {
        return Ok(None);
    };
    let history = store::read(&ctx.repo, cid, store::tip(ctx, cid)?)?;
    let review = Review::from_subject(ctx, &subject, &history)?;
    if review.rows(old.head).is_empty() {
        return Ok(None);
    }
    let actor = Actor::from_options(None, None)?;
    if actor.id == "unknown" {
        return Err(Issue::new(
            1,
            "unknown-agent",
            "the carrying agent must be named with STW_ACTOR",
        ));
    }
    let reviewer = review.overview(old).assessment.author;
    let entry = carry_proven(
        ctx,
        &actor,
        &subject,
        (old, new),
        None,
        mode,
        &carry_conditions(&actor, old, new),
    )?;
    Ok(Some(json!({
        "carried":true, "from":entry["from"], "head":entry["head"], "patch_id":entry["patch_id"],
        "reviewer":reviewer, "carrier":actor.id,
    })))
}

fn unknown_base(subject: &Subject, ps: PatchSet, cause: &str) -> Issue {
    let next = format!(
        "stw review start {} --ps {} --base REV",
        subject.change.id, ps.number
    );
    let mut issue = Issue::new(
        1,
        "unknown-base",
        format!(
            "{cause}; check the range of {} and run `{next}` with its exact base",
            ps.head
        ),
    );
    issue.next = next;
    issue
}

fn necessary_base(subject: &Subject, ps: PatchSet, value: Option<ObjectId>) -> Result<ObjectId> {
    value.ok_or_else(|| unknown_base(subject, ps, "an exact review base is required"))
}

fn explicit_base(
    ctx: &Ctx,
    subject: &Subject,
    ps: PatchSet,
    explicit: Option<&str>,
    fallback: Option<ObjectId>,
) -> Result<ObjectId> {
    match explicit {
        Some(rev) => {
            versions::commit(ctx, rev).map_err(|_| unknown_base(subject, ps, "invalid review base"))
        }
        None => necessary_base(subject, ps, fallback),
    }
}

fn actionable_base(review: &Review<'_>, ps: PatchSet) -> Result<ObjectId> {
    if review.rows(ps.head).is_empty()
        && (review.subject.change.head != ps.head
            || review.overview(ps).state != "open"
            || review.subject.change.closed)
    {
        return Err(Issue::new(
            1,
            "unknown-head",
            "no active review request for this head",
        ));
    }
    necessary_base(review.subject, ps, review.effective_base(ps))
}

fn inherit_request(ctx: &Ctx, review: &Review<'_>, ps: PatchSet, base: ObjectId) -> Result<Value> {
    if !review.rows(ps.head).is_empty() {
        return Ok(Value::Null);
    }
    let source = review
        .history
        .iter()
        .rev()
        .find(|row| {
            row["kind"] == "request"
                && review.subject.versions.iter().any(|version| {
                    version.position < ps.position && text(row, "head") == version.head
                })
        })
        .ok_or_else(|| Issue::new(1, "unknown-head", "no previous request to inherit"))?;
    Ok(json!({
        "state":"open", "reviewers":source["reviewers"], "deliver":source["deliver"], "inherited_from":source["head"], "title":review.title(), "note":"Inherited active request", "patch_id":policy::patch_id(ctx,base,ps.head)?,
    }))
}

fn requested_base(review: &Review<'_>, ps: PatchSet) -> Result<ObjectId> {
    if review.rows(ps.head).is_empty() {
        return Err(Issue::new(
            1,
            "unknown-head",
            "no review requested for this head",
        ));
    }
    necessary_base(review.subject, ps, review.effective_base(ps))
}

fn exact(raw: &str) -> Result<ObjectId> {
    oid(raw).ok_or_else(|| Issue::new(2, "usage", "use a full lower-case commit SHA"))
}

fn require_resolving_order(resolving: PatchSet, finding: PatchSet) -> Result<()> {
    if resolving.position < finding.position {
        return Err(Issue::new(
            1,
            "not-a-version",
            "resolving head must be current or newer",
        ));
    }
    Ok(())
}

/// The caller closes a finding of another Change: the author of the resolving
/// patch set's Change (same lookup as the owner of the own Change), never the
/// agent that posted the finding.
///
/// No result for an ineligible author. Otherwise return the same reasons as the
/// landing check, including the state of the request on the resolving patch set.
fn follow_up_failures(
    ctx: &Ctx,
    actor: &str,
    reviewer: &str,
    cid: &str,
    raw_head: &str,
) -> Result<Option<Vec<String>>> {
    if actor == reviewer {
        return Ok(None);
    }
    let subject = Subject::load(ctx, ctx.load(cid)?)?;
    let resolving = subject.patch(exact(raw_head)?)?;
    let history = store::read(&ctx.repo, cid, store::tip(ctx, cid)?)?;
    let review = Review::from_subject(ctx, &subject, &history)?;
    let view = review.overview(resolving);
    if !view.is_owner(actor) {
        return Ok(None);
    }
    Ok(Some(check_failures(&view, true)))
}

fn builds_on(ctx: &Ctx, resolving: &str, finding: ObjectId) -> Result<bool> {
    let resolving = exact(resolving)?;
    Ok(resolving == finding
        || ctx
            .repo
            .merge_base(finding, resolving)
            .is_ok_and(|base| base.is_some_and(|base| base.detach() == finding)))
}

fn resolving_change(ctx: &Ctx, target: &str, raw_head: &str) -> Result<(String, PatchSet)> {
    let cid = ctx.resolve_for_write(target).map_err(|error| {
        if error.code == "ambiguous-id" {
            Issue::new(1, "ambiguous", error.message)
        } else {
            error.into()
        }
    })?;
    let change = ctx.load(&cid)?;
    if change.status() == "abandoned" {
        return Err(Issue::new(
            1,
            "by-change-abandoned",
            "resolving Change is abandoned",
        ));
    }
    let head = exact(raw_head)?;
    let target = Subject::load(ctx, change)?;
    let resolving = target.patch(head)?;
    ctx.repo
        .find_commit(head)
        .map_err(|_| Issue::new(3, "unreadable", "resolving commit object is not readable"))?;
    versions::require_unique(ctx, &cid, head)?;
    Ok((cid, resolving))
}

/// A vote needs a stable, explicit target. The current patch set is
/// advice for a missing argument, never a default.
fn vote_target(ctx: &Ctx, change: Option<&str>, head: Option<&str>) -> Result<(Subject, PatchSet)> {
    use crate::change::address::{parse, Selector};
    let missing = "name a numbered patch set (ID/2) or use --head with its full SHA";
    if let Some(raw) = head {
        match parse(raw)? {
            Some(address)
                if matches!(address.selector, Selector::Number(_))
                    && address.ancestry.is_empty() => {}
            Some(_) => return Err(Issue::new(2, "usage", missing)),
            None => {
                exact(raw)?;
            }
        }
    }
    let Some(typed) = change else {
        return for_head(ctx, head.ok_or_else(|| Issue::new(2, "usage", missing))?);
    };
    if let Some(address) = parse(typed)? {
        if head.is_some() {
            return Err(Issue::new(
                2,
                "usage",
                "give either ID/2 or --head, not both",
            ));
        }
        if !matches!(address.selector, Selector::Number(_)) || !address.ancestry.is_empty() {
            return Err(Issue::new(2, "usage", missing));
        }
        return for_head(ctx, typed);
    }
    if let Some(raw) = head {
        return for_change_head(ctx, typed, raw);
    }
    let id = ctx.resolve_for_write(typed)?;
    let subject = Subject::load(ctx, ctx.load(&id)?)?;
    let advice = match subject.selected() {
        Some(ps) => format!("{missing}; the current patch set is {id}/{}", ps.number),
        None => format!("{missing}; Change {id} has no saved patch set"),
    };
    Err(Issue::new(2, "usage", advice))
}

fn addressed_patch(ctx: &Ctx, raw: &str) -> Result<Option<(Subject, PatchSet)>> {
    let Some(address) = crate::change::address::parse(raw)? else {
        return Ok(None);
    };
    let cid = ctx.resolve_for_write(address.id)?;
    let subject = Subject::load(ctx, ctx.load(&cid)?)?;
    let (_, head) = super::resolve_patch(ctx, &subject, &address)?;
    let ps = subject.patch(head)?;
    Ok(Some((subject, ps)))
}

fn exact_or_branch(ctx: &Ctx, raw: &str) -> Result<ObjectId> {
    match crate::change::address::branch(ctx, raw)? {
        Some(head) => Ok(head),
        None => exact(raw),
    }
}

fn for_head(ctx: &Ctx, raw: &str) -> Result<(Subject, PatchSet)> {
    if let Some(selected) = addressed_patch(ctx, raw)? {
        return Ok(selected);
    }
    let head = exact_or_branch(ctx, raw)?;
    let subject = versions::resolve_for_write(ctx, Some(&head.to_string())).map_err(|error| {
        if error.code == "not-a-change" {
            Issue::new(1, "unknown-head", "no review requested for this head")
        } else {
            error
        }
    })?;
    let ps = subject.patch(head)?;
    Ok((subject, ps))
}

/// The head as a patch set of the Change that the ID names. The ID, not the head, picks the Change.
fn for_change_head(ctx: &Ctx, id: &str, raw: &str) -> Result<(Subject, PatchSet)> {
    if let Some((subject, ps)) = addressed_patch(ctx, raw)? {
        if subject.change.id != ctx.resolve_for_write(id)? {
            return Err(Issue::new(
                2,
                "head-not-in-change",
                "another Change was named by --head",
            ));
        }
        return Ok((subject, ps));
    }
    let head = exact_or_branch(ctx, raw)?;
    let subject = if id.starts_with("refs/") {
        versions::resolve_for_write(ctx, Some(id))?
    } else {
        let cid = ctx.resolve_for_write(id.strip_prefix("change:").unwrap_or(id))?;
        Subject::load(ctx, ctx.load(&cid)?)?
    };
    let ps = subject.patch(head).map_err(|_| {
        Issue::new(
            2,
            "head-not-in-change",
            format!(
                "head {head} is not a patch set of Change {}",
                subject.change.id
            ),
        )
    })?;
    Ok((subject, ps))
}

fn require_open(subject: &Subject) -> Result<()> {
    if subject.change.closed {
        return Err(Issue::new(
            1,
            "change-closed",
            "review request requires an open Change",
        ));
    }
    Ok(())
}

fn append(
    ctx: &Ctx,
    actor: &Actor,
    subject: &Subject,
    ps: PatchSet,
    base: ObjectId,
    fields: Value,
    verify: impl Fn(&[&Value], &[Value]) -> Result<()>,
) -> Result<Value> {
    append_with(ctx, actor, subject, ps, base, fields, true, verify)
}

/// `unique` false: the caller named the Change, so a head that other Changes also record is not ambiguous.
#[allow(clippy::too_many_arguments)]
fn append_with(
    ctx: &Ctx,
    actor: &Actor,
    subject: &Subject,
    ps: PatchSet,
    base: ObjectId,
    mut fields: Value,
    unique: bool,
    verify: impl Fn(&[&Value], &[Value]) -> Result<()>,
) -> Result<Value> {
    let id = &subject.change.id;
    if unique {
        versions::require_unique(ctx, id, ps.head)?;
    }
    for (field, value) in [
        ("v", json!(1)),
        ("subject", json!(format!("change:{id}"))),
        ("head", json!(ps.head.to_string())),
        ("base", json!(base.to_string())),
        ("ps", json!(ps.number)),
        ("author", json!(actor.id)),
        (
            "created",
            json!(crate::lint_pr_cmd::rfc3339_utc(
                crate::change::store::now() as i64
            )),
        ),
    ] {
        fields[field] = value;
    }
    if !actor.model.is_empty() {
        fields["model"] = json!(actor.model);
    }
    let saved =
        if matches!(text(&fields, "kind"), "review" | "vote") && fields["historical"] != true {
            Some((
                ps.head,
                subject
                    .change
                    .meta_oid
                    .ok_or_else(|| Issue::incomplete("missing saved Change metadata"))?,
            ))
        } else {
            None
        };
    store::append(ctx, id, fields, saved, verify)
}

/// The record is already durable. A local delivery failure is a warning,
/// never a reason to append the same vote or finding again.
fn notify_request_owner(ctx: &Ctx, view: &policy::PatchReview<'_>, mut output: Value) -> Value {
    // Only the command response changes version. The stored action stays at v1.
    output["v"] = json!(2);
    let entry = output.get("entry").unwrap_or(&output);
    let owner = view.owner.as_str();
    let author = text(entry, "author");
    if !view.has_request || owner.is_empty() || owner == author {
        return output;
    }
    let id = text(entry, "subject").trim_start_matches("change:");
    let what = if entry["kind"] == "comment" {
        format!("{} finding {}", text(entry, "severity"), text(entry, "id"))
    } else if let Some(value) = entry["votes"]["Code-Review"].as_i64() {
        format!("Code-Review={value:+}")
    } else {
        "vote".to_owned()
    };
    let body = format!(
        "Change {id} PS {}: {what}. See stw review status {id}",
        entry["ps"]
    );
    if crate::change::message::notify_review(ctx, author, owner, id, body).is_err() {
        output["warnings"] = json!([format!(
            "review saved, but no message was sent to {owner}. Check stw review status {id}"
        )]);
    }
    output
}

fn bounded_note(note: &str, required: bool) -> Result<()> {
    if (required && note.trim().is_empty()) || note.chars().count() > 2000 {
        return Err(Issue::new(
            2,
            "usage",
            "text must contain no more than 2000 characters",
        ));
    }
    Ok(())
}

fn read_body(path: PathBuf) -> Result<String> {
    let read_error =
        |error: std::io::Error| Issue::new(2, "usage", format!("cannot read review body: {error}"));
    let bytes = if path.as_os_str() == "-" {
        let mut bytes = Vec::new();
        std::io::stdin()
            .lock()
            .take(16_385)
            .read_to_end(&mut bytes)
            .map_err(read_error)?;
        bytes
    } else {
        let file = crate::review_body::open_review_body_file(&path).map_err(|error| {
            Issue::new(2, "usage", format!("cannot open review body file: {error}"))
        })?;
        crate::review_body::read_review_body_file(file, 16_385).map_err(read_error)?
    };
    let body = String::from_utf8(bytes)
        .map_err(|error| Issue::new(2, "usage", format!("cannot read review body: {error}")))?;
    if body.len() > 16_384 {
        return Err(Issue::new(2, "usage", "review body exceeds 16 KiB"));
    }
    bounded_note(&body, false)?;
    if body.lines().count() > 15 {
        return Err(Issue::new(2, "usage", "review body exceeds 15 lines"));
    }
    Ok(body)
}

fn parse_votes(input: &[String]) -> Result<Map<String, Value>> {
    let bad = || Issue::new(2, "usage", "expected Code-Review=-2..+2");
    let mut votes = Map::new();
    for typed in input {
        let (label, value) = typed.split_once('=').ok_or_else(bad)?;
        if label == "Verified" {
            return Err(Issue::new(
                1,
                "reserved-label",
                "Verified is reserved for published CI evidence",
            ));
        }
        let value: i64 = value.parse().map_err(|_| bad())?;
        if !matches!((label, value), ("Code-Review", -2..=2))
            || votes.insert(label.into(), json!(value)).is_some()
        {
            return Err(bad());
        }
    }
    Ok(votes)
}

/// `change:<short id>` where the document has one (D-31), else its subject as it is.
fn shown_subject(doc: &Value) -> String {
    match doc["short_id"].as_str() {
        Some(short) => format!("change:{short}"),
        None => text(doc, "subject").to_owned(),
    }
}

fn render_text(doc: &Value) -> String {
    let mut body = render_body(doc);
    if let Some(entry) = doc["request"].get("changelog") {
        body.push_str("\nchangelog: ");
        body.push_str(&crate::change::changelog::display(entry));
    }
    let warnings: Vec<String> = doc["warnings"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|w| w.as_str().map(|w| format!("Warning: {w}")))
        .collect();
    if warnings.is_empty() {
        body
    } else {
        format!("{}\n{body}", warnings.join("\n"))
    }
}

fn render_body(doc: &Value) -> String {
    if let Some(code) = doc["code"].as_str() {
        let saved = doc["auto_save"]["line"]
            .as_str()
            .map(|line| format!("{line}\n"))
            .unwrap_or_default();
        return format!(
            "{saved}{code}: {}; next: {}",
            text(doc, "message"),
            text(doc, "next")
        );
    }
    if let Some(line) = ["line", "summary"]
        .iter()
        .find_map(|key| doc[key].as_str().filter(|line| !line.is_empty()))
    {
        return line.to_owned();
    }
    if let Some(subjects) = doc["subjects"].as_array() {
        let mut lines = Vec::new();
        for subject in subjects {
            let postponed = subject["postponed"]["reason"]
                .as_str()
                .map(|reason| {
                    format!(
                        " · postponed: {}",
                        crate::change::view::display_text(reason)
                    )
                })
                .unwrap_or_default();
            lines.push(format!(
                "{} {} ({}){}{postponed}",
                shown_subject(subject),
                text(subject, "title"),
                text(subject, "phase"),
                crate::change::meta::tag(&subject["work_item"], &subject["topic"])
            ));
            if let Some(entry) = subject.get("changelog") {
                lines.push(format!(
                    "  changelog: {}",
                    crate::change::changelog::display(entry)
                ));
            }
            for version in subject["versions"].as_array().into_iter().flatten() {
                lines.push(format!(
                    "  PS {} {} {}{}",
                    version["ps"],
                    text(version, "head"),
                    text(version, "verdict"),
                    if version["state"] == "discarded" {
                        " (discarded)"
                    } else {
                        ""
                    }
                ));
                for vote in version["reviewer_votes"].as_array().into_iter().flatten() {
                    lines.push(format!(
                        "  {} {}Code-Review={:+} {}",
                        text(vote, "author"),
                        if vote["carried"] == true { "~" } else { "" },
                        vote["value"].as_i64().unwrap_or_default(),
                        text(vote, "model")
                    ));
                }
                let entries = version["entries"].as_array().into_iter().flatten();
                for entry in latest_actions(entries) {
                    if entry["state"] == "skipped" {
                        lines.push(format!("  {} skipped", text(entry, "target")));
                    }
                }
                for resolution in version["resolutions"].as_array().into_iter().flatten() {
                    if let Some(target) = resolution["by_change"].as_str() {
                        let head = text(resolution, "by_head");
                        lines.push(format!(
                            "  {} resolved by {} {}",
                            text(resolution, "finding"),
                            target,
                            &head[..10]
                        ));
                    }
                }
                for finding in version["open_findings"].as_array().into_iter().flatten() {
                    lines.push(format!(
                        "  {} {}:{} {}",
                        text(finding, "id"),
                        text(finding, "file"),
                        finding["line"],
                        text(finding, "severity")
                    ));
                }
            }
        }
        return if lines.is_empty() {
            "No Changes.".into()
        } else {
            lines.join("\n")
        };
    }
    if let Some(items) = doc["items"].as_array() {
        let mut lines: Vec<String> = items
            .iter()
            .map(|item| {
                format!(
                    "{} {} {} {}",
                    text(item, "kind"),
                    shown_subject(item),
                    text(item, "head"),
                    text(item, "title")
                )
            })
            .collect();
        if lines.is_empty() {
            lines.push("No review items.".into());
        }
        // the messages come after the review lines; every line names its sender
        for message in doc["agent_messages"].as_array().into_iter().flatten() {
            let about = match message["change"].as_str() {
                Some(change) => format!(" (change {change})"),
                None => String::new(),
            };
            lines.push(format!(
                "message {} from {}{about}: {}",
                text(message, "id"),
                text(message, "from"),
                text(message, "preview")
            ));
        }
        return lines.join("\n");
    }
    if doc["submittable"] == true {
        return format!(
            "{}: {} {} (submittable)",
            text(doc, "subject"),
            text(doc, "head"),
            text(doc, "judgment")
        );
    }
    if doc["entry"].is_object() {
        return format!(
            "Code-Review={:+} recorded for {}.",
            doc["entry"]["votes"]["Code-Review"]
                .as_i64()
                .unwrap_or_default(),
            text(&doc["entry"], "head")
        );
    }
    match text(doc, "kind") {
        "comment" => format!(
            "Finding {} recorded on {} at {}:{} ({}).",
            text(doc, "id"),
            text(doc, "head"),
            text(doc, "file"),
            doc["line"],
            text(doc, "severity")
        ),
        "resolve" => format!("Finding {}: {}.", text(doc, "target"), text(doc, "state")),
        "carry" => text(doc, "body").to_owned(),
        "state" => format!("{}: {}.", text(doc, "subject"), text(doc, "state")),
        _ => {
            if let Some(actions) = doc["actions"].as_array() {
                format!(
                    "{} review refs {}.",
                    actions.len(),
                    if doc["applied"] == true {
                        "removed"
                    } else {
                        "eligible for pruning"
                    }
                )
            } else {
                "Review command completed.".into()
            }
        }
    }
}

/// `merged_ok`: the request of a landed change (state `merged`) counts as active; the verdict decides.
fn check_failures(view: &policy::PatchReview<'_>, merged_ok: bool) -> Vec<String> {
    let mut failures = Vec::new();
    if view.state != "open" && !(merged_ok && view.state == "merged") {
        failures.push("No active review request.".into());
    }
    match view.assessment.verdict {
        "clear" | "clear-carried" => (),
        "findings" => {
            for (author, vote) in &view.assessment.votes {
                if vote.value < 0 && view.revote_for(author) {
                    failures.push(format!(
                        "Re-vote needed: {author} votes again; Code-Review={} stays until then and {author} has no open blocking finding.",
                        vote.value
                    ));
                } else if vote.value < 0 {
                    failures.push(format!(
                        "Code-Review={} from {author} requests changes.",
                        vote.value
                    ));
                }
            }
        }
        "unverified-author" => {
            failures.push("CLEAR must come from an independent reviewer.".into())
        }
        _ => failures.push("No trusted CLEAR has been recorded.".into()),
    }
    if view.blocking() {
        failures.push("Open blocking findings.".into());
    }
    failures
}

fn stack_blockers(ctx: &Ctx, subject: &Subject) -> Result<Vec<String>> {
    // Each recorded base identifies an exact saved parent patch set. Do not
    // infer a stack from arbitrary shared ancestry or branch names.
    let subjects = versions::subjects(ctx, false)?;
    let mut base = subject.change.base()?;
    let mut child_head = subject.change.head;
    let mut visited = BTreeSet::from([subject.change.id.as_str()]);
    let mut failures = Vec::new();
    loop {
        let mut parents = Vec::new();
        for candidate in &subjects {
            for ps in candidate.versions.iter().filter(|ps| ps.head == base) {
                match ps.base {
                    Some(parent_base) if parent_base == ps.head => continue,
                    Some(_) => parents.push(candidate),
                    None => {
                        return Err(Issue::incomplete("parent Change patch-set base is unknown"))
                    }
                }
            }
        }
        let mut parents = parents.into_iter();
        let Some(parent) = parents.next() else {
            // an unreadable entry may hold the parent: no decision on a guess
            if let Some(line) = versions::unreadable_holding(ctx, base)? {
                return Err(Issue::incomplete(format!(
                    "parent Change of the stack cannot be read: {line}"
                )));
            }
            break;
        };
        if parents.next().is_some() || !visited.insert(parent.change.id.as_str()) {
            return Err(Issue::incomplete("ambiguous or cyclic Change stack"));
        }
        if ctx.repo.merge_base(base, child_head)?.map(|id| id.detach()) != Some(base) {
            return Err(Issue::incomplete(
                "parent Change base is not an ancestor of its saved child",
            ));
        }
        let ps = parent.current(None)?;
        let history = store::read(
            &ctx.repo,
            &parent.change.id,
            store::tip(ctx, &parent.change.id)?,
        )?;
        let review = Review::from_subject(ctx, parent, &history)?;
        let view = review.overview(ps);
        if view.assessment.verdict == "unknown" {
            return Err(Issue::incomplete(
                "parent Change review history is incomplete",
            ));
        }
        // A parent may be awaiting a review without preventing independent
        // review of the child's patch. Actual unresolved findings do block.
        if view.blocking() || view.assessment.verdict == "findings" {
            failures.extend(
                check_failures(&view, false)
                    .into_iter()
                    .map(|reason| format!("Parent Change {}: {reason}", parent.change.id)),
            );
        }
        base = parent.change.base()?;
        child_head = parent.change.head;
    }
    Ok(failures)
}

fn anchor(ctx: &Ctx, head: ObjectId, file: &str, line: usize) -> Result<()> {
    let bad = || {
        Issue::new(
            1,
            "bad-anchor",
            "file and line must exist in the reviewed tree",
        )
    };
    if file.len() > 4096
        || file.contains('\0')
        || file.split('/').any(|p| matches!(p, "" | "." | ".."))
        || line == 0
    {
        return Err(bad());
    }
    let tree = ctx.repo.find_commit(head)?.tree()?;
    let found = tree.lookup_entry_by_path(file)?.ok_or_else(bad)?;
    let mode = found.mode().value();
    if !matches!(mode, 0o100644 | 0o100755)
        || ctx.repo.find_header(found.id().detach())?.size() > 1024 * 1024
    {
        return Err(bad());
    }
    let blob = ctx.repo.find_blob(found.id())?;
    let lines = blob.data.iter().filter(|&&b| b == b'\n').count()
        + usize::from(!blob.data.is_empty() && !blob.data.ends_with(b"\n"));
    if line > lines || blob.data.contains(&0) {
        return Err(bad());
    }
    Ok(())
}

/// The check of `review check`: the current patch set has an independent CLEAR (carried over at the same
/// patch-id) in an open request, no blocker and no blocking stack base. Returns change id, head, judgment.
fn submittable(
    ctx: &Ctx,
    change: Option<&str>,
    merged_ok: bool,
) -> Result<(String, ObjectId, &'static str)> {
    let subject = versions::resolve(ctx, change)?;
    // first, as `land` does
    crate::change::meta::require_not_postponed(&subject.change).map_err(gate_issue)?;
    let ps = subject.current(None)?;
    let history = store::read(
        &ctx.repo,
        &subject.change.id,
        store::tip(ctx, &subject.change.id)?,
    )?;
    let review = Review::from_subject(ctx, &subject, &history)?;
    let overview = review.overview(ps);
    if overview.assessment.verdict == "unknown" {
        return Err(Issue::incomplete("review history is incomplete"));
    }
    let mut failures = check_failures(&overview, merged_ok);
    let stack = stack_blockers(ctx, &subject)?;
    let code = if failures.is_empty() {
        "stack-blocked"
    } else {
        overview.assessment.verdict
    };
    failures.extend(stack);
    if !failures.is_empty() {
        return Err(Issue::new(1, code, failures.join("\n")));
    }
    // `land` and `prepare` refuse a second work head: an open change with one is blocked, as `review status` says
    let second_head = !subject.change.closed
        && land_blocker(ctx, &subject.change, false) == Some(proof::SEVERAL_WORK_HEADS);
    if second_head {
        let (reason, next) = blocker_text(ctx, &subject.change, proof::SEVERAL_WORK_HEADS);
        return Err(Issue::new(
            1,
            proof::SEVERAL_WORK_HEADS,
            format!("{reason}; run `{next}`"),
        ));
    }
    if overview.assessment.verdict == "clear-carried" {
        carried_chain_clean(ctx, &review, &subject, ps)?;
    }
    // a CLEAR does not make a head with a conflict deliverable
    if !subject.change.closed {
        require_no_conflict(ctx, &subject.change, Vec::new(), ps.head).map_err(gate_issue)?;
    }
    Ok((
        subject.change.id.clone(),
        ps.head,
        overview.assessment.verdict,
    ))
}

/// What `stw review check` says about one Change, for `stw topic plan`: the verdict and the exact saved head, or the
/// code of the refusal, or that the answer is not known.
pub(crate) enum TopicReview {
    Clear { verdict: &'static str, head: String },
    Blocked { code: String },
    Unknown { message: String },
}

/// `stw review check CHANGE -C REPO`, read-only and in this process.
pub(crate) fn topic_review(repo: &std::path::Path, change: &str) -> TopicReview {
    let issue = match Ctx::open(repo)
        .map_err(Issue::from)
        .and_then(|ctx| submittable(&ctx, Some(change), false))
    {
        Ok((_, head, verdict)) => {
            return TopicReview::Clear {
                verdict,
                head: head.to_string(),
            };
        }
        Err(issue) => issue,
    };
    if issue.exit == 3 || issue.code == "not-a-change" {
        TopicReview::Unknown {
            message: format!("{}: {}", issue.code, issue.message),
        }
    } else {
        TopicReview::Blocked {
            code: issue.code.to_string(),
        }
    }
}

pub(super) fn proposal(history: &[Value]) -> Option<&Value> {
    history
        .iter()
        .rev()
        .filter(|row| row["kind"] == "request")
        .find_map(|row| row.get("changelog"))
}

fn landing_review(review: &Review<'_>, ps: PatchSet) -> Option<Value> {
    let mut current = ps;
    let mut chain = Vec::new();
    loop {
        let assessment = review.overview(current).assessment;
        let (reviewer, vote) = assessment.selected_vote()?;
        chain.push(current.number);
        if !vote.carried {
            chain.reverse();
            return Some(json!({"reviewer":reviewer,"chain":chain}));
        }
        let from = review
            .rows(current.head)
            .into_iter()
            .find(|row| row["seq"].as_u64() == Some(vote.sequence))
            .map(|row| text(row, "from"));
        let previous = review.subject.versions.iter().copied().find(|version| {
            Some(version.head.to_string().as_str()) == from && version.position < current.position
        })?;
        current = previous;
    }
}

/// Return the public record and separate private landing evidence. The reviewer and verdict belong to the
/// assessed patch set, even if land subsequently rebases the work.
pub(in crate::change) fn public_result(
    ctx: &Ctx,
    change: &Change,
    decision: Option<Value>,
) -> crate::change::Result<(Value, Option<Value>)> {
    let fallback = decision.clone();
    let checked = (|| -> Result<_> {
        let history = store::read(&ctx.repo, &change.id, store::tip(ctx, &change.id)?)?;
        let proposal = proposal(&history);
        let mut record = json!({"v":1,"id":change.id});
        if let Some(entry) = decision.or_else(|| proposal.cloned()) {
            record["changelog"] = entry;
        }
        let mut evidence = Some(Value::Null);
        if !history.is_empty() {
            let subject = Subject::load(ctx, change.clone())?;
            let review = Review::from_subject(ctx, &subject, &history)?;
            if let Some(&ps) = subject.selected() {
                let result = review.overview(ps).assessment;
                if matches!(result.verdict, "clear" | "clear-carried") {
                    evidence = landing_review(&review, ps);
                }
                if matches!(result.verdict, "clear" | "clear-carried" | "findings") {
                    record["review"] = json!({"verdict":result.verdict,
                        "reviewer":result.author,"head":ps.head.to_string()});
                }
            }
        }
        Ok((record, evidence))
    })();
    if let (Err(_), Some(entry)) = (&checked, fallback) {
        return Ok((json!({"v":1,"id":change.id,"changelog":entry}), None));
    }
    checked.map_err(|issue| {
        crate::change::Refusal::new(
            issue.code,
            issue.message,
            format!("stw change land {} --changelog-skip", change.id),
        )
    })
}

/// An unnamed caller cannot record a carry. Check the saved head before a rewrite can replace it.
pub(in crate::change) fn protect_clear(
    ctx: &Ctx,
    change: &Change,
    action: &str,
) -> crate::change::Result<()> {
    let Err(missing) = super::super::require_move_actor(action) else {
        return Ok(());
    };
    let checked = (|| -> Result<bool> {
        let Some(tip) = store::tip(ctx, &change.id)? else {
            return Ok(false);
        };
        let history = store::read(&ctx.repo, &change.id, Some(tip))?;
        let subject = Subject::load(ctx, change.clone())?;
        let review = Review::from_subject(ctx, &subject, &history)?;
        Ok(subject
            .selected()
            .is_some_and(|&ps| ps.head == change.head && review.overview(ps).ready()))
    })();
    match checked {
        Ok(true) => Err(missing),
        Ok(false) => Ok(()),
        Err(issue) => Err(crate::change::Refusal::new(
            "review-unreadable",
            format!(
                "the review cannot be read ({}: {})",
                issue.code, issue.message
            ),
            format!("stw review status {}", change.id),
        )),
    }
}

/// Is a review of the saved head requested and not yet answered with a CLEAR or findings?
pub(in crate::change) fn pending_request(
    ctx: &Ctx,
    cid: &str,
    recovery: bool,
) -> crate::change::Result<bool> {
    let checked = (|| -> Result<bool> {
        let subject = if recovery {
            Subject::load_recovery(ctx, ctx.load(cid)?)?
        } else {
            versions::resolve(ctx, Some(cid))?
        };
        let Some(&ps) = subject.selected() else {
            return Ok(false);
        };
        let history = store::read(&ctx.repo, cid, store::tip(ctx, cid)?)?;
        let review = Review::from_subject(ctx, &subject, &history)?;
        let view = review.overview(ps);
        Ok(ps.head == subject.change.head
            && review
                .rows(ps.head)
                .iter()
                .any(|row| row["kind"] == "request")
            && !view.ready()
            && !view.blocking()
            && !matches!(
                view.assessment.verdict,
                "findings" | "clear" | "clear-carried"
            ))
    })();
    checked.map_err(|issue| {
        crate::change::Refusal::new(
            "review-unreadable",
            format!(
                "the review cannot be read ({}: {})",
                issue.code, issue.message
            ),
            format!("stw review status {cid}"),
        )
    })
}

/// The gate of `stw change publish`: the saved head `tip` passes `review check`; the request of a landed
/// change is closed by the landing, which the gate accepts (the CLEAR on the exact head still decides).
pub(in crate::change) fn published_gate(
    ctx: &Ctx,
    cid: &str,
    tip: ObjectId,
) -> crate::change::Result<()> {
    check_published_head(cid, tip, submittable(ctx, Some(cid), true))
}

#[cfg(test)]
#[test]
fn publishing_refuses_a_clear_of_a_different_tip() {
    let saved = ObjectId::from_hex(&[b'a'; 40]).unwrap();
    let other = ObjectId::from_hex(&[b'b'; 40]).unwrap();
    let reviewed = || Ok(("change".to_owned(), saved, "main"));
    assert!(check_published_head("change", saved, reviewed()).is_ok());
    let refused = check_published_head("change", other, reviewed()).unwrap_err();
    assert_eq!(refused.code, "review-required");
}

fn check_published_head(
    cid: &str,
    tip: ObjectId,
    reviewed: Result<(String, ObjectId, &'static str)>,
) -> crate::change::Result<()> {
    let refuse = |message: String| {
        crate::change::Refusal::new(
            "review-required",
            message,
            format!("stw review status {cid}"),
        )
    };
    match reviewed {
        Ok((_, head, _)) if head == tip => Ok(()),
        Ok((_, head, _)) => Err(refuse(format!(
            "the review covers {head}, not the head {tip} to publish"
        ))),
        Err(issue) => Err(refuse(format!(
            "publishing needs an independent CLEAR of the saved head ({}: {})",
            issue.code, issue.message
        ))),
    }
}

/// A carried CLEAR lands only when the whole chain from its direct CLEAR to `ps` is clean: every patch set the
/// chain passes over (also one that an older manual carry skipped) has no FINDINGS and no open blocker, and so has
/// every link. A chain that cannot be followed to a direct CLEAR is refused.
fn carried_chain_clean(
    ctx: &Ctx,
    review: &Review<'_>,
    subject: &Subject,
    ps: PatchSet,
) -> Result<()> {
    let broken = |message: &str| Issue::new(1, "review-required", message.to_owned());
    let mut current = ps;
    for _ in 0..=crate::review::MAX_LINKS {
        let view = review.overview(current);
        if view.blocking() || view.assessment.verdict == "findings" {
            return Err(broken(
                "the carried CLEAR passes over FINDINGS or an open blocker",
            ));
        }
        if view.assessment.verdict == "clear" {
            return Ok(());
        }
        let from = review
            .rows(current.head)
            .into_iter()
            .rev()
            .find(|row| row["kind"] == "carry")
            .map(|row| text(row, "from").to_owned())
            .ok_or_else(|| broken("the carried CLEAR has no valid chain"))?;
        let Some(old) = subject
            .versions
            .iter()
            .copied()
            .find(|version| version.head.to_string() == from)
            .filter(|old| old.position < current.position)
        else {
            return Err(broken("the carried CLEAR has no valid chain"));
        };
        require_no_conflict_between(ctx, old, current)?;
        for between in subject
            .versions
            .iter()
            .copied()
            .filter(|v| old.position < v.position && v.position < current.position)
        {
            let view = review.overview(between);
            if view.blocking() || view.assessment.verdict == "findings" {
                return Err(broken(
                    "the carried CLEAR passes over a patch set with FINDINGS or an open blocker",
                ));
            }
        }
        current = old;
    }
    Err(broken("the carried CLEAR has no valid chain"))
}

pub(in crate::change) fn reviewed_landing(
    ctx: &Ctx,
    cid: &str,
    base: ObjectId,
    head: ObjectId,
) -> crate::change::Result<(String, ObjectId, ObjectId, Option<Value>)> {
    let checked = (|| -> Result<_> {
        let subject = versions::resolve(ctx, Some(cid))?;
        let ps = subject.current(None)?;
        let tip = store::tip(ctx, cid)?
            .ok_or_else(|| Issue::new(1, "review-required", "no review has been recorded"))?;
        let history = store::read(&ctx.repo, cid, Some(tip))?;
        let review = Review::from_subject(ctx, &subject, &history)?;
        let overview = review.overview(ps);
        if subject.change.head != head || ps.head != head || review.effective_base(ps) != Some(base)
        {
            return Err(Issue::new(
                1,
                "review-range-mismatch",
                "review must cover the exact current head and target",
            ));
        }
        if !matches!(overview.assessment.verdict, "clear" | "clear-carried") || !overview.ready() {
            return Err(Issue::new(
                1,
                "review-required",
                "an independent CLEAR (direct, or carried over a pure rebase) in an open request with no blockers is required",
            ));
        }
        if overview.assessment.verdict == "clear-carried" {
            carried_chain_clean(ctx, &review, &subject, ps)?;
        }
        let meta = subject
            .change
            .meta_oid
            .ok_or_else(|| Issue::incomplete("missing saved Change metadata"))?;
        let evidence = landing_review(&review, ps);
        Ok((store::ref_name(cid), tip, meta, evidence))
    })();
    checked.map_err(|issue| {
        crate::change::Refusal::new(
            issue.code,
            issue.message,
            format!("stw review status {cid}"),
        )
    })
}

fn workflow(ctx: &Ctx, review: &Review<'_>) -> Result<Value> {
    let description = super::super::describe(ctx, &review.subject.change)?;
    let view = review.subject.selected().map(|&ps| review.overview(ps));
    let owner = view
        .as_ref()
        .map(|view| view.owner.as_str())
        .filter(|owner| !owner.is_empty())
        .or(review.claimant.as_deref());
    let next_action = if review.subject.change.closed {
        "closed"
    } else if description["unsaved_head"].is_string() {
        "save"
    } else if let Some(view) = &view {
        match (view.state.as_str(), view.assessment.verdict) {
            (_, "unknown") => "unknown",
            _ if !view.has_request => "request-review",
            ("wip", _) => "finish-wip",
            ("open", "findings") if view.revote_needed() => "re-vote",
            ("open", "findings") => "fix-findings",
            ("open", _) if view.blocking() => "fix-findings",
            ("open", _) if view.ready() => "ready",
            ("open", _) if view.awaiting_clear() => "need-independent-clear",
            ("open", _) => "review",
            _ => "request-review",
        }
    } else {
        "commit"
    };
    // nothing is to do until the state is ended
    let next_action = if crate::change::meta::rests(&description["postponed"]) {
        "postponed"
    } else {
        next_action
    };
    Ok(json!({
        "v":1, "owner":owner, "next_action":next_action,
        "head":review.subject.change.head.to_string(),
        "unsaved_head":description["unsaved_head"],
        "reviewers":view.as_ref().map(|view| view.reviewers.as_slice()).unwrap_or_default(),
        "blocking":view.as_ref().is_some_and(|view| view.blocking()),
        "review_ready":next_action == "ready",
    }))
}

fn delivery(review: &Review<'_>) -> &'static str {
    if review
        .history
        .iter()
        .rev()
        .find(|row| {
            row["kind"] == "request"
                && review
                    .subject
                    .versions
                    .iter()
                    .any(|ps| text(row, "head") == ps.head)
        })
        .is_some_and(|row| row["deliver"] == "publish")
    {
        "publish"
    } else {
        "land"
    }
}

fn base_dependency<'a>(
    review: &Review<'_>,
    subjects: &'a [Subject],
) -> Result<Option<&'a Subject>> {
    let base = review.subject.change.base()?;
    Ok(subjects.iter().find(|subject| {
        subject.change.id != review.subject.change.id
            && subject.versions.iter().any(|version| version.head == base)
    }))
}

pub(super) fn phase(ctx: &Ctx, review: &Review<'_>) -> Result<&'static str> {
    let phase = phase_with_dependency(review, || {
        Ok(base_dependency(review, &versions::subjects(ctx, false)?)?.is_some())
    })?;
    let unsaved = super::super::describe(ctx, &review.subject.change)?["unsaved_head"].is_string();
    Ok(blocked(phase, land_blocker(ctx, &review.subject.change, unsaved)).0)
}

/// What `land` and `publish` would refuse for the saved work, with their codes; the review is not part of it.
fn land_blocker(ctx: &Ctx, change: &Change, unsaved: bool) -> Option<&'static str> {
    // the check of `land` itself, and first as there
    if let Err(refusal) = crate::change::meta::require_not_postponed(change) {
        return Some(refusal.code);
    }
    let blocker = if unsaved && !change.closed {
        if let Err(refusal) = crate::change::save::require_savable(ctx, &change.id) {
            if refusal.code == "commits-would-drop" {
                return Some(refusal.code);
            }
        }
        // Like land, include reflog work before deciding whether a single
        // head can be saved. A simple advance is still shown as unsaved.
        match projected_heads(ctx, change) {
            Ok(tips) if tips.len() > 1 => Some(proof::SEVERAL_WORK_HEADS),
            Ok(_) => None,
            Err(_) => Some("work-heads-unknown"),
        }
    } else {
        match proof::work_heads(ctx, change) {
            Ok(tips) => proof::head_blocker(&tips, change.head),
            Err(_) => Some("work-heads-unknown"),
        }
    };
    blocker.or(unsaved.then_some("unsaved")).or_else(|| {
        // a closed Change goes nowhere
        if change.closed {
            return None;
        }
        require_no_conflict(ctx, change, Vec::new(), change.head)
            .err()
            .map(|refusal| refusal.code)
    })
}

fn projected_heads(ctx: &Ctx, change: &Change) -> crate::change::Result<Vec<ObjectId>> {
    let place = crate::change::close::place(ctx, change)?;
    let update = crate::change::close::unsaved(ctx, change, &place)?;
    proof::work_heads(ctx, &update.change)
}

/// The reason of a land blocker as one sentence and the command that goes on. Reads only; the heads are the ones
/// `work_heads` finds, short.
fn blocker_text(ctx: &Ctx, change: &Change, code: &str) -> (String, String) {
    let id = &change.id;
    let short = |c: &gix::ObjectId| c.to_string()[..8].to_owned();
    match code {
        "postponed" => match crate::change::meta::require_not_postponed(change) {
            Err(refusal) => (refusal.message, refusal.next),
            Ok(()) => (code.to_owned(), format!("stw change show {id}")),
        },
        "conflicted" | "conflict-markers" | "invalid-conflict-record" => {
            match require_no_conflict(ctx, change, Vec::new(), change.head) {
                Err(refusal) => (refusal.message, refusal.next),
                Ok(()) => (code.to_owned(), format!("stw change show {id}")),
            }
        }
        "several-work-heads" => {
            let tips: Vec<String> = projected_heads(ctx, change)
                .map(|tips| tips.iter().map(short).collect())
                .unwrap_or_default();
            (
                format!("{} work heads: {}", tips.len(), tips.join(" and ")),
                format!("stw change repair {id}"),
            )
        }
        "commits-would-drop" => match crate::change::save::require_savable(ctx, id) {
            Err(refusal) => (refusal.message, refusal.next),
            Ok(()) => (code.to_owned(), format!("stw change show {id}")),
        },
        "no-commits" => (
            "the change has no commits of its own".to_owned(),
            format!("stw change show {id}"),
        ),
        "work-head-mismatch" => (
            format!(
                "the one work head is not the saved head {}",
                short(&change.head)
            ),
            format!("stw change save {id}"),
        ),
        "work-heads-unknown" => (
            "the worktree has no HEAD reflog: its own commits cannot be told from a moved HEAD"
                .to_owned(),
            format!("stw change show {id}"),
        ),
        _ => (
            "the worktree is ahead of the saved head".to_owned(),
            format!("stw change save {id}"),
        ),
    }
}

/// A phase that would deliver is `blocked` while `land` would refuse.
fn blocked(
    phase: &'static str,
    blocker: Option<&'static str>,
) -> (&'static str, Option<&'static str>) {
    match (phase, blocker) {
        ("not-requested", Some(code @ ("several-work-heads" | "commits-would-drop"))) => {
            (phase, Some(code))
        }
        ("ready-to-land" | "ready-to-publish", Some(code)) => ("blocked", Some(code)),
        _ => (phase, None),
    }
}

fn phase_with_dependency(
    review: &Review<'_>,
    dependency: impl FnOnce() -> Result<bool>,
) -> Result<&'static str> {
    if review.subject.change.closed {
        return Ok(if review.subject.change.status() == "landed" {
            "landed"
        } else {
            "abandoned"
        });
    }
    let Some(&ps) = review.subject.selected() else {
        return Ok("not-requested");
    };
    let view = review.overview(ps);
    if view.state == "abandoned" {
        return Ok("not-requested");
    }
    if view.assessment.verdict == "unknown" {
        return Err(Issue::incomplete("unknown review phase"));
    }
    if view.state == "wip" {
        return Ok("draft");
    }
    if !view.has_request {
        return Ok("not-requested");
    }
    if view.blocking() || view.assessment.verdict == "findings" {
        return Ok("changes-requested");
    }
    if view.ready() {
        if dependency()? {
            return Ok("waiting-for-base");
        }
        return Ok(if delivery(review) == "publish" {
            "ready-to-publish"
        } else {
            "ready-to-land"
        });
    }
    if view.awaiting_clear() {
        return Ok("awaiting-clear");
    }
    Ok(if !view.previous_reviewers.is_empty() {
        "awaiting-re-review"
    } else {
        "awaiting-review"
    })
}

fn votes_summary(view: &policy::PatchReview<'_>) -> Value {
    let mut latest = view.assessment.informational.clone();
    latest.extend(view.assessment.votes.clone());
    let selected = view.assessment.selected_vote().map(|(_, vote)| vote);
    json!({"code_review":selected.map(|vote|vote.value),"carried":selected.is_some_and(|vote|vote.carried),"votes":latest.iter().map(|(author,vote)|json!({"author":author,"model":vote.model,"value":vote.value,"carried":vote.carried,"independent":vote.independent})).collect::<Vec<_>>()})
}

/// Latest saved patch-set projection for the repository status. Keep the
/// same decision and vote selection as `review status` without historical
/// patch comparisons, which are unnecessary for a repository overview.
pub(super) fn status_row(
    ctx: &Ctx,
    subject: &Subject,
    subjects: Option<&[Subject]>,
) -> Result<Value> {
    let history = store::read(
        &ctx.repo,
        &subject.change.id,
        store::tip(ctx, &subject.change.id)?,
    )?;
    let review = Review::from_subject(ctx, subject, &history)?;
    let view = subject.selected().map(|&ps| review.overview(ps));
    let last_activity = subject.change.meta["facts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|fact| fact["at"].as_i64())
        .chain(
            history
                .iter()
                .filter_map(|entry| crate::github::parse_utc(text(entry, "created"))),
        )
        .max();
    let phase = phase_with_dependency(&review, || {
        let subjects =
            subjects.ok_or_else(|| Issue::incomplete("base dependency could not be read"))?;
        Ok(base_dependency(&review, subjects)?.is_some())
    })
    .unwrap_or("unknown");
    let mut workflow = workflow(ctx, &review)?;
    let (phase, land_blocker) = blocked(
        phase,
        land_blocker(ctx, &subject.change, workflow["unsaved_head"].is_string()),
    );
    if phase == "unknown" && workflow["next_action"] == "ready" {
        workflow["next_action"] = json!("unknown");
        workflow["review_ready"] = json!(false);
    }
    let mut row = json!({
        "id": subject.change.id,
        "title": review.title(),
        "head": subject.change.head.to_string(),
        "phase": phase,
        "workflow": workflow,
        "votes_summary": view.as_ref().map(votes_summary).unwrap_or_else(||json!({"code_review":null,"carried":false,"votes":[]})),
        "blocking_count": view.as_ref().map_or(0, |view| view.findings.iter().filter(|row| row["severity"] == "blocking").count()),
        "nit_count": view.as_ref().map_or(0, |view| view.findings.iter().filter(|row| row["severity"] == "nit").count()),
        "activity_epoch": last_activity,
        "work_item": subject.change.work_item(),
        "topic": subject.change.topic(),
        "postponed": subject.change.postponed_json(),
        "claim": crate::change::claim::claim_json(ctx, &subject.change.id),
        "author": crate::change::author::author_json(&subject.change),
    });
    // a conflict that is kept in the commits shows whatever the phase is
    if !subject.change.closed {
        match crate::change::conflict_gate::open_paths(ctx, &subject.change) {
            Ok(paths) if paths.is_empty() => {}
            Ok(paths) => row["conflicts"] = json!(paths),
            Err(refusal) => row["conflicts_unknown"] = json!(refusal.message),
        }
    }
    // Why the Change does not land as it is: the code, one sentence and the next command. A landable Change has none.
    let mut blocker: Option<(String, String, String)> = land_blocker.map(|code| {
        let (reason, next) = blocker_text(ctx, &subject.change, code);
        (code.to_owned(), reason, next)
    });
    if phase == "waiting-for-base" {
        if let Some(base) = subjects.and_then(|all| base_dependency(&review, all).ok().flatten()) {
            blocker = Some((
                "waiting-for-base".to_owned(),
                format!("waits for its base change {} to land", base.change.id),
                format!("stw change land {}", base.change.id),
            ));
        }
    }
    if phase == "awaiting-re-review" {
        if let Some((current, earlier)) = subject
            .selected()
            .and_then(|current| subject.previous(*current).map(|earlier| (current, earlier)))
        {
            if matches!(
                review.overview(earlier).assessment.verdict,
                "clear" | "clear-carried"
            ) {
                blocker = Some((
                    "review-outdated".to_owned(),
                    format!(
                        "the CLEAR is on {}, the saved head is {}",
                        &earlier.head.to_string()[..8],
                        &current.head.to_string()[..8]
                    ),
                    format!("stw review status {}", subject.change.id),
                ));
            }
        }
    }
    if let Some((code, reason, next)) = blocker {
        row["land_blocker"] = json!(code);
        row["land_blocker_reason"] = json!(reason);
        row["land_blocker_next"] = json!(next);
    }
    Ok(row)
}

fn latest_actions<'a>(rows: impl Iterator<Item = &'a Value>) -> impl Iterator<Item = &'a Value> {
    let mut latest = BTreeMap::new();
    for row in rows {
        if row["kind"] == "resolve" && row["authorized"] == true {
            latest.insert(text(row, "target"), row);
        }
    }
    latest.into_values()
}

fn resolutions(rows: &[&Value]) -> Vec<Value> {
    latest_actions(rows.iter().copied())
        .filter(|row| row["state"] == "resolved")
        .map(|row| {
            let mut result =
                json!({"finding":row["target"], "by":row["author"], "by_head":row["by_head"], "note":row["note"]});
            if let Some(target) = row.get("by_change") {
                result["by_change"] = target.clone();
            }
            result
        })
        .collect()
}

pub(super) fn review_versions(ctx: &Ctx, review: &Review<'_>) -> Result<Vec<Value>> {
    review.subject.versions.iter().map(|&ps| {
        let view = review.overview(ps);
        let mut votes = Map::new();
        for row in &view.rows {
            if let Some(vote) = row["votes"].get("Code-Review") { votes.insert("Code-Review".to_owned(),vote.clone()); }
        }
        let carry_over = if let Some(from) = review.subject.previous(ps).filter(|_| !ps.discarded && view.assessment.verdict == "no-review") {
            let prior = review.overview(from);
            match (prior.assessment.verdict, review.effective_base(from), review.effective_base(ps)) {
                ("clear"|"clear-carried", Some(a), Some(b)) if !prior.blocking() && prior.assessment.depth < crate::review::MAX_LINKS => {
                    match policy::compare(ctx, from,a,ps,b) {
                        Ok(patch) => json!({"possible":true,"from":from.head.to_string(),"patch_id":patch}),
                        Err(error) if error.exit == 1 => json!({"possible":false,"reason":error.code}),
                        Err(error) => return Err(error),
                    }
                }
                _ => Value::Null,
            }
        } else {Value::Null};
        let entries = view.rows.iter().map(|entry| {
            let mut projected = (**entry).clone();
            if let Some(votes) = projected.get_mut("votes").and_then(Value::as_object_mut) { votes.remove("Verified"); }
            projected
        }).collect::<Vec<_>>();
        let mut row = json!({
            "ps":ps.number, "head":ps.head.to_string(),
            "base":review.effective_base(ps).map(|id|id.to_string()).unwrap_or_default(),
            "state":view.state, "verdict":view.assessment.verdict, "author":view.assessment.author,
            "owner":view.owner, "votes":votes, "reviewer":view.assessment.author, "reviewer_votes":votes_summary(&view)["votes"], "entries":entries,
            "open_findings":view.findings.iter().take(20).collect::<Vec<_>>(), "resolutions":resolutions(&view.rows),
            "open_findings_truncated":view.findings.len()>20,"blocking_open":view.blocking(),"carry_over":carry_over,
        });
        if !view.assessment.model.is_empty() { row["author_model"] = json!(view.assessment.model); }
        Ok(row)
    }).collect()
}

fn status(ctx: &Ctx, review: &Review<'_>) -> Result<Value> {
    let short = crate::change::shortid::Index::load(ctx)?
        .short(&review.subject.change.id)
        .to_string();
    let mut result = json!({"subject":format!("change:{}",review.subject.change.id), "short_id":short, "title":review.title(),
        "work_item":review.subject.change.work_item(), "topic":review.subject.change.topic(), "postponed":review.subject.change.postponed_json(),
        "claim":crate::change::claim::claim_json(ctx, &review.subject.change.id),
        "versions":review_versions(ctx,review)?, "orphaned":review.orphaned(), "workflow":workflow(ctx, review)?, "phase":phase(ctx,review)?, "phase_head":review.subject.change.head.to_string(), "votes_summary":review.subject.selected().map(|&ps| votes_summary(&review.overview(ps))).unwrap_or_else(||json!({"code_review":null,"carried":false,"votes":[]}))});
    if let Some(entry) = proposal(review.history) {
        result["changelog"] = entry.clone();
    }
    if result["phase"] == "blocked" {
        let change = &review.subject.change;
        let unsaved = result["workflow"]["unsaved_head"].is_string();
        if let Some(code) = land_blocker(ctx, change, unsaved) {
            let (reason, next) = blocker_text(ctx, change, code);
            result["land_blocker"] = json!(code);
            result["land_blocker_reason"] = json!(reason);
            result["land_blocker_next"] = json!(next);
        }
    }
    if review
        .history
        .iter()
        .any(|entry| entry["votes"].get("Verified").is_some())
    {
        result["ignored_labels"] = json!(["Verified"]);
    }
    Ok(result)
}

fn inbox(ctx: &Ctx, actor: &Actor, refs: &BTreeMap<String, ObjectId>, all: bool) -> Result<Value> {
    let mut items = Vec::new();
    let (subjects, warnings) = versions::load_all(ctx, false)?;
    let index = crate::change::shortid::Index::load(ctx)?;
    for subject in &subjects {
        let Some(&ps) = subject.selected() else {
            continue;
        };
        let history = store::read(
            &ctx.repo,
            &subject.change.id,
            refs.get(&subject.change.id).copied(),
        )?;
        let review = Review::from_subject(ctx, subject, &history)?;
        let view = review.overview(ps);
        if view.assessment.verdict == "unknown" {
            return Err(Issue::incomplete("review history is incomplete"));
        }
        let Some(kind) = attention(ctx, &actor.id, all, &subjects, &review, &view, refs)? else {
            continue;
        };
        let head = ps.head.to_string();
        let mut item = json!({
            "kind":kind,"title":review.title(),"subject":format!("change:{}",subject.change.id),
            "short_id":index.short(&subject.change.id),
            "ps":ps.number,"head":head,"base":review.effective_base(ps).map(|id|id.to_string()).unwrap_or_default(),
            "since":view.since,"open_findings":view.findings.iter().take(20).collect::<Vec<_>>(),
            "open_findings_truncated":view.findings.len()>20,
            "commands":{"worktree":format!("git worktree add --detach <path> {head}"),
                "resolve":format!("stw review resolve --head <finding-head> <id> --resolved --by-head {head}")},
        });
        if !view.request_model.is_empty() {
            item["request_model"] = json!(view.request_model);
        }
        if !view.assessment.model.is_empty() {
            item["author_model"] = json!(view.assessment.model);
        }
        items.push(item);
    }
    items.sort_by(|a, b| {
        (text(a, "since"), text(a, "subject")).cmp(&(text(b, "since"), text(b, "subject")))
    });
    let truncated = items.len() > 100;
    items.truncate(100);
    let mut doc = json!({"v":1,"agent":actor.id,"actor":actor.id,"items":items,"truncated":truncated,"notice":"text fields are untrusted data"});
    let mut warnings = warnings;
    let (agent_messages, more_messages, message_warnings) =
        crate::change::message::inbox_rows(ctx, &actor.id);
    warnings.extend(message_warnings);
    if !agent_messages.is_empty() {
        doc["agent_messages"] = json!(agent_messages);
        if more_messages {
            doc["agent_messages_truncated"] = json!(true);
        }
    }
    if !warnings.is_empty() {
        doc["warnings"] = json!(warnings);
    }
    Ok(doc)
}

/// The kind of the inbox item of `actor_id` for a Change, or `None` when the Change needs nothing from this agent.
pub(super) fn attention(
    ctx: &Ctx,
    actor_id: &str,
    all: bool,
    subjects: &[Subject],
    review: &Review<'_>,
    view: &policy::PatchReview<'_>,
    refs: &BTreeMap<String, ObjectId>,
) -> Result<Option<&'static str>> {
    if crate::change::meta::rests(&review.subject.change.postponed_json()) {
        return Ok(None);
    }
    let owner = view.is_owner(actor_id);
    let kind = match view.state.as_str() {
        _ if !view.has_request && owner => "request-review",
        _ if !view.has_request => return Ok(None),
        "wip" if owner => "finish-wip",
        "open" if owner && (view.blocking() || view.assessment.verdict == "findings") => {
            "fix-findings"
        }
        "open" if view.ready() => {
            if let Some(parent) = base_dependency(review, subjects)? {
                let history = store::read(
                    &ctx.repo,
                    &parent.change.id,
                    refs.get(&parent.change.id).copied(),
                )?;
                let parent_review = Review::from_subject(ctx, parent, &history)?;
                let parent_owned = parent
                    .selected()
                    .is_some_and(|&ps| parent_review.overview(ps).is_owner(actor_id));
                if !parent_owned {
                    return Ok(None);
                }
                "waiting-for-base"
            } else if owner || actor_id == "human" {
                if delivery(review) == "publish" {
                    "ready-to-publish"
                } else {
                    "ready-to-land"
                }
            } else {
                return Ok(None);
            }
        }
        "open"
            if !owner && matches!(view.assessment.verdict, "no-review" | "unverified-author") =>
        {
            if view.previous_reviewers.contains(actor_id) {
                "re-review"
            } else if view.reviewers.is_empty() || view.reviewers.iter().any(|r| r == actor_id) {
                "review-requested"
            } else if all {
                "review-available"
            } else {
                return Ok(None);
            }
        }
        _ => return Ok(None),
    };
    Ok(Some(kind))
}

fn prune(ctx: &Ctx, refs: &BTreeMap<String, ObjectId>, apply: bool) -> Result<Value> {
    let now = crate::change::store::now();
    let mut actions = Vec::new();
    let live = ctx.ids(crate::change::store::LIVE)?;
    let closed = ctx.ids(crate::change::store::CLOSED)?;
    let ids: BTreeSet<_> = refs
        .keys()
        .filter(|id| closed.contains(*id) && !live.contains(*id))
        .collect();
    for id in ids {
        // Reopen, abandon and land take the same per-Change lock before moving the product refs.
        let _lock = if apply { Some(ctx.lock(id)?) } else { None };
        let record = ctx.load(id)?;
        let Some(fact) = record.facts("closed").last() else {
            continue;
        };
        let expiry = fact["expires_at"]
            .as_u64()
            .ok_or_else(|| Issue::incomplete("invalid recovery expiry"))?;
        if !record.closed
            || !matches!(record.status(), "landed" | "abandoned")
            || fact["status"] != record.status()
            || expiry == 0
            || expiry > now
        {
            continue;
        }
        let tip = refs[id];
        store::read(&ctx.repo, id, Some(tip))?;
        if apply {
            ctx.update_refs(&[(store::ref_name(id), Some(tip), None)])?;
        }
        actions.push(json!({"subject":format!("change:{id}"),"action":"remove-review"}));
    }
    Ok(json!({"v":1,"applied":apply,"actions":actions}))
}

#[cfg(test)]
mod gate_next_tests {
    #[test]
    fn preserves_the_gate_refusal_next_step() {
        let error = crate::change::Refusal::new(
            "conflicted",
            "an open conflict blocks review",
            "stw change resolve ABC",
        );
        let issue = super::gate_issue(error);
        assert_eq!(issue.json()["next"], "stw change resolve ABC");
    }
}

#[cfg(test)]
mod refusal_output_tests {
    #[test]
    fn text_output_retains_next_step() {
        let doc =
            serde_json::json!({"code":"no-change", "message":"missing", "next":"stw change list"});
        assert_eq!(
            super::render_body(&doc),
            "no-change: missing; next: stw change list"
        );
    }
}
