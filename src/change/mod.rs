//! `stw change`: a change instead of a branch as the unit of work (D-20261213-01). Stage 1 of the port of
//! `spikes/stw/change`: `start`, `save`, the overview, `list` and `show`; stage 2: `land`, `publish`,
//! `abandon` and `reopen`. Names and output follow the accepted command line design (D-20261214-09).
mod absorb;
mod address;
mod args;
pub(crate) mod author;
pub(crate) mod autostash;
mod backfill;
mod changelog;
pub(crate) mod claim;
mod clone_cmd;
mod close;
mod conflict_gate;
mod conflict_records;
mod data;
mod push;
pub(crate) use push::{run as run_push, PushArgs};
mod data_cmd;
mod defaults;
mod doctor;
mod edges;
pub(crate) mod edits;
mod ends;
mod follows;
mod head_stand;
mod help;
mod hook;
mod id;
pub(crate) mod inspect;
mod label;
mod land;
mod lifecycle;
pub(crate) mod local_review;
mod lookup;
pub(crate) mod membership;
mod message;
pub(crate) mod meta;
mod proof;
mod publish;
mod rebase;
mod reconcile;
pub(crate) mod record_store;
pub(crate) use crate::record::refusals::quoted;
mod recover;
mod repair;
mod report;
mod resolve;
mod restack;
mod retarget;
mod rewrite;
mod run;
mod save;
mod shared;
mod shortid;
mod stamp;
mod stand;
mod store;
mod trailer;
mod trash;
pub(crate) use trash::{landed_folders, move_landed, LandedFolder};
mod update;
mod view;
pub(crate) use view::display_text;

pub(crate) use ends::ending_at;

use std::fs;
use std::path::PathBuf;

use clap::{Args, Subcommand};
use gix::ObjectId;
use serde_json::{json, Map, Value};

use crate::error::exit;
use crate::git_runner::{self, Hex40, Op, WorktreeOp};
use crate::output::{p2s, print_json, short};
use store::{Change, Ctx, Worktree, CLOSED, LIVE};

pub(crate) use help::HELP;

/// The Change of the worktree `top` when a `change rebase` was stopped there after the worktree moved.
pub(crate) fn unfinished_rebase(top: &std::path::Path) -> Option<String> {
    let ctx = Ctx::open(top).ok()?;
    let cid = current_id(&ctx).ok()?;
    let change = ctx.load(&cid).ok()?;
    let store::Worktree::Ok { admin, .. } = ctx.worktree_state(&change) else {
        return None;
    };
    let head = ctx.head_of(&admin).ok()?.0?;
    let note = change.local.get(edges::REBASE_NOTE)?;
    (head != change.head && note["head"] == head.to_string()).then_some(cid)
}

pub(crate) use args::ChangeArgs;
use args::{ChangeCommand, Place};

pub(crate) use claim::{run as run_claim, ClaimArgs};
pub(crate) use clone_cmd::{run as run_clone, CloneArgs};
pub(crate) use data::{fetch_note as fetch_data_note, is_public_ref, PUBLIC as PUBLIC_CATEGORIES};
pub(crate) use data_cmd::{run as run_data, DataArgs};
pub(crate) use doctor::{run as run_doctor, DoctorCommand};
pub(crate) use message::{run as run_message, watch_messages, MessageArgs};
pub(crate) use reconcile::sync_run as reconcile_open;

pub(crate) use edges::{REDO_MESSAGE, UNDO_MESSAGE};
pub(crate) use head_stand::{head_stand, HeadStand};
use lifecycle::*;
use report::*;
pub(crate) use run::{apply_refs, lock_change, meta_change, ChangeLock};
use save::*;
pub(crate) use save::{autosave, autosave_for_review, left_unsaved, require_savable};
use shared::*;
pub(crate) use stand::{stack_returns, stand_change, stand_owner, stand_return, StandReturn};
use view::*;

const NAME_LIMIT: usize = 120;
const REASON_LIMIT: usize = 240;

pub(crate) fn actor_conflict(command: &str, json: bool) -> u8 {
    render_report(
        command,
        json,
        Err(Refusal::usage(
            "actor-conflict",
            "STW_ACTOR and STW_AGENT disagree",
            "unset STW_AGENT",
        )),
    )
}

pub(crate) fn run(
    args: ChangeArgs,
    repository: impl FnOnce(Option<&std::path::Path>, &str) -> crate::error::Result<PathBuf>,
) -> u8 {
    let command = match &args.command {
        None => "change list",
        Some(ChangeCommand::Start { .. }) => "change start",
        Some(ChangeCommand::Save { .. }) => "change save",
        Some(ChangeCommand::Absorb { .. }) => "change absorb",
        Some(ChangeCommand::Repair { .. }) => "change repair",
        Some(ChangeCommand::Rewrite { .. }) => "change rewrite reword",
        Some(ChangeCommand::Hook { action }) => match action {
            args::HookCommand::Status => "change hook status",
            args::HookCommand::Install { .. } => "change hook install",
            args::HookCommand::Remove => "change hook remove",
        },
        Some(ChangeCommand::Check { .. }) => "change check",
        Some(ChangeCommand::List { .. }) => "change list",
        Some(ChangeCommand::Label { .. }) => "change label",
        Some(ChangeCommand::Set { .. }) => "change set",
        Some(ChangeCommand::Diff { .. }) => "change diff",
        Some(ChangeCommand::Log { .. }) => "change log",
        Some(ChangeCommand::Path { .. }) => "change path",
        Some(ChangeCommand::Show { .. }) => "change show",
        Some(ChangeCommand::Abandon { .. }) => "change abandon",
        Some(ChangeCommand::Prepare { .. }) => "change prepare",
        Some(ChangeCommand::Restack { .. }) => "change restack",
        Some(ChangeCommand::Rebase { .. }) => "change rebase",
        Some(ChangeCommand::Recover { .. }) => "change recover",
        Some(ChangeCommand::Resolve { .. }) => "change resolve",
        Some(ChangeCommand::Land { .. }) => "change land",
        Some(ChangeCommand::Reconcile { .. }) => "change reconcile",
        Some(ChangeCommand::BackfillRecords { .. }) => "change backfill-records",
        Some(ChangeCommand::Publish { .. }) => "change publish",
        Some(ChangeCommand::Reopen { .. }) => "change reopen",
        Some(ChangeCommand::Purge { .. }) => "change purge",
    };
    let json = args.place.json;
    render_report(command, json, execute(args, repository, command))
}

/// Refuse a command that would read or build on a ref that exists and cannot be read; `refs` are the refs it needs
/// besides the branch of HEAD.
fn require_readable_refs(ctx: &Ctx, refs: &[&str]) -> Result<()> {
    let found = crate::ref_health::inspect(&ctx.repo, refs).broken;
    if found.is_empty() {
        return Ok(());
    }
    Err(Refusal::new(
        "ref-unreadable",
        crate::ref_health::text(&found),
        "stw status",
    ))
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

fn require_move_actor(action: &str) -> Result<()> {
    claim::Who::caller(claim::Role::Author)
        .map(|_| ())
        .ok_or_else(|| {
            Refusal::usage(
                "actor-required",
                format!("set STW_ACTOR before {action} so a review can be carried to the new head"),
                format!("STW_ACTOR=script stw change {action} --help"),
            )
        })
}

fn execute(
    args: ChangeArgs,
    repository: impl FnOnce(Option<&std::path::Path>, &str) -> crate::error::Result<PathBuf>,
    command: &str,
) -> Result<Report> {
    // A rebase can auto-save or stash before the replay. Check the preview and the write alike.
    match &args.command {
        Some(ChangeCommand::Rebase { .. }) => require_move_actor("rebase")?,
        Some(ChangeCommand::Restack { .. }) => require_move_actor("restack")?,
        _ => {}
    }
    let json = args.place.json;
    let preview = matches!(
        &args.command,
        Some(
            ChangeCommand::Set { dry_run: true, .. }
                | ChangeCommand::Save { dry_run: true, .. }
                | ChangeCommand::Label { dry_run: true, .. }
                | ChangeCommand::Repair { dry_run: true, .. }
                | ChangeCommand::Abandon { dry_run: true, .. }
                | ChangeCommand::Reopen { dry_run: true, .. }
        )
    );
    let ctx = open_place(args.place, "stw change", repository)?;
    if matches!(&args.command, Some(ChangeCommand::Start { .. }))
        && ctx
            .repo
            .try_find_reference(crate::task_storage::store::STATE)
            .map_err(|e| Refusal::failed(e.to_string()))?
            .is_some()
    {
        return Err(Refusal::usage(
            "task-required",
            "use stw task create TITLE --start in a V2 repository",
            "stw task create --help",
        ));
    }
    let mut report = (|| match args.command {
        None => overview(&ctx, args.all, &[], None, None),
        Some(ChangeCommand::List {
            all,
            labels,
            wi,
            topic,
        }) => overview(
            &ctx,
            all || args.all,
            &labels,
            wi.as_deref(),
            topic.as_deref(),
        ),
        Some(_) if args.all => Err(Refusal::usage(
            "usage",
            "--all belongs to the list of changes",
            "stw change --all",
        )),
        Some(ChangeCommand::Hook { action }) => hook::run(&ctx, action),
        Some(ChangeCommand::Label {
            id,
            action,
            agent,
            dry_run,
        }) => label::run(&ctx, &id, action, agent.as_deref(), dry_run),
        Some(ChangeCommand::Set {
            id,
            name,
            wi,
            topic,
            follows,
            postponed,
            no_postponed,
            dry_run,
        }) => meta::run(
            &ctx,
            &id,
            name.as_deref(),
            wi.as_deref(),
            topic.as_deref(),
            follows.as_deref(),
            // an empty value ends the state, as for a work item
            postponed.map(Some).or_else(|| no_postponed.then_some(None)),
            dry_run,
        ),
        Some(ChangeCommand::Start {
            name,
            base,
            wi,
            topic,
            dry_run,
        }) => start(
            &ctx,
            name.as_deref(),
            base.as_deref(),
            wi.as_deref(),
            topic.as_deref(),
            dry_run,
        ),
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
        Some(ChangeCommand::Repair {
            id,
            discard_head,
            dry_run,
        }) => match discard_head {
            Some(head) => repair::discard(&ctx, id.as_deref(), &head, dry_run),
            None => repair::run(&ctx, id.as_deref(), dry_run),
        },
        Some(ChangeCommand::Absorb {
            apply,
            plan_sum,
            ambiguous_newest,
            base,
            max_stack,
            ..
        }) => {
            let request = absorb::Request {
                apply,
                plan_sum,
                ambiguous_newest,
                base,
                max_stack,
            };
            absorb::run(&ctx, request)
        }
        Some(ChangeCommand::Rewrite { .. })
            if ctx
                .repo
                .try_find_reference(crate::task_storage::store::STATE)?
                .is_some() =>
        {
            Err(Refusal::new(
                "task-reword",
                "for the current Task tip use git commit --amend",
                "git commit --amend",
            ))
        }
        Some(ChangeCommand::Rewrite {
            op:
                args::RewriteCommand::Reword {
                    commit,
                    message,
                    apply,
                    plan_sum,
                    ..
                },
        }) => rewrite::run(
            &ctx,
            rewrite::Request {
                commit,
                message,
                apply,
                plan_sum,
            },
        ),
        Some(ChangeCommand::Check { id, base }) => trailer::check(&ctx, id.as_deref(), &base),
        Some(ChangeCommand::Diff {
            id,
            since_review,
            raw,
            paths,
        }) => inspect::diff(&ctx, id.as_deref(), since_review, raw, paths),
        Some(ChangeCommand::Log { id }) => inspect::log(&ctx, id.as_deref()),
        Some(ChangeCommand::Path { id }) => inspect::path(&ctx, &id),
        Some(ChangeCommand::Show { id }) => show(&ctx, &id, json),
        Some(ChangeCommand::Abandon {
            id,
            expires_days,
            reason,
            discard,
            dry_run,
        }) => abandon(&ctx, &id, expires_days, reason.as_deref(), discard, dry_run),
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
            let saved = if options.dry_run {
                require_savable(&ctx, &id)?;
                None
            } else {
                publish::check_destination_before_save(&ctx, &id, &options)?;
                autosave(&ctx, &id)?
            };
            // every step after the auto-save goes through `with_autosave`: a refusal reports the save
            let result = (|| {
                let cid = ctx.resolve_for_write(&id)?;
                publish::preflight(&ctx, &cid, &options)?;
                let (cid, _lock) = open_change(&ctx, &id)?;
                publish::publish(&ctx, &cid, options)
            })();
            with_autosave(result, saved)
        }
        Some(ChangeCommand::Prepare {
            id,
            into,
            expect_head,
            expect_target,
        }) => {
            let saved = autosave(&ctx, &id)?;
            let result = (|| {
                let (cid, _lock) = open_change(&ctx, &id)?;
                let report = land::prepare(&ctx, &cid, &into, &expect_head, &expect_target)?;
                if let Some(commits) = report.fields.get("commits").and_then(Value::as_array) {
                    for row in commits {
                        if let Some(sha) = row["sha"].as_str() {
                            if let Ok(oid) = ObjectId::from_hex(sha.as_bytes()) {
                                trailer::advise(&ctx, oid, trailer::AdviceAt::Prepare);
                            }
                        }
                    }
                }
                Ok(report)
            })();
            with_autosave(result, saved)
        }
        Some(ChangeCommand::Restack {
            id,
            onto,
            dry_run,
            local,
        }) => restack::run(&ctx, &id, onto.as_deref(), dry_run, local.enabled(&ctx)),
        Some(ChangeCommand::Rebase {
            id,
            onto,
            dry_run,
            local,
        }) => {
            let saved = if dry_run {
                require_savable(&ctx, &id)?;
                None
            } else {
                if local.enabled(&ctx) {
                    autostash::save_for_move(&ctx, &id, true)?
                } else {
                    autosave(&ctx, &id)?
                }
            };
            let result = (|| {
                let (cid, _lock) = open_change(&ctx, &id)?;
                rebase::run(&ctx, &cid, onto.as_deref(), dry_run, local.enabled(&ctx))
            })();
            with_autosave(result, saved)
        }
        Some(ChangeCommand::Recover {
            id,
            pin,
            list,
            drop,
        }) => recover::run(&ctx, &id, pin.as_deref(), list, drop.as_deref()),
        Some(ChangeCommand::Resolve { id, done, abort }) => {
            restack::resolve(&ctx, &id, done, abort)
        }
        Some(ChangeCommand::Reconcile { ids, into, dry_run }) => {
            reconcile::run(&ctx, &ids, reconcile::Options { into, dry_run })
        }
        Some(ChangeCommand::BackfillRecords {
            into,
            apply,
            plan_sum,
        }) => backfill::run(&ctx, into.as_deref(), apply, plan_sum.as_deref()),
        Some(ChangeCommand::Land {
            stack,
            changelog,
            id,
            into,
            check,
            expect_head,
            expect_target,
            reviewed,
            expires_days,
            dry_run,
        }) => {
            let options = land::Options {
                changelog,
                into,
                checks: check,
                expect_head,
                expect_target,
                reviewed: reviewed || stack,
                stack,
                expires_days,
                dry_run,
            };
            if stack {
                let ctx = Ctx::open(&ctx.main)?;
                return land::stack(&ctx, &id, options);
            }
            let saved = if dry_run {
                require_savable(&ctx, &id)?;
                None
            } else {
                autosave(&ctx, &id)?
            };
            // closing may remove the worktree this was started in: work from the main work tree
            let result = (|| {
                let ctx = Ctx::open(&ctx.main)?;
                let (cid, _lock) = open_change(&ctx, &id)?;
                land::land(&ctx, &cid, options)
            })();
            with_autosave(result, saved).map_err(|mut refusal| {
                // Refusing a landing cannot roll back the completed save. Report
                // only that write, with no fabricated landing step.
                if json {
                    if let Some((entry, _)) = &refusal.auto_save {
                        if let Ok(data) = land::saved_before_refusal(&ctx, &id, entry) {
                            refusal.partial = Some(Box::new(data));
                        }
                    }
                }
                refusal
            })
        }
    })()?;
    if json && update::handles(command) {
        project_update(&ctx, command, preview, &mut report)?;
    }
    if json && command == "change land" {
        let data = land::write_result(&ctx, &report)?;
        report.fields.clear();
        report.field("data", data);
    }
    if json && matches!(command, "change show" | "change list" | "change path") {
        let data = local_review::inspect(&ctx, command, &mut report.fields)?;
        report
            .fields
            .retain(|key, _| matches!(key.as_str(), "findings" | "warnings" | "lookup"));
        report.field("data", data);
    }
    Ok(report)
}

pub(crate) fn open_change_ids(path: &std::path::Path) -> crate::error::Result<Vec<String>> {
    let ctx = Ctx::open(path).map_err(|e| crate::error::Error::preflight(e.message))?;
    let ids = ctx
        .ids(LIVE)
        .map_err(|e| crate::error::Error::preflight(e.message))?;
    Ok(ids.into_iter().collect())
}

/// The change that the records name for each commit, for `stw topic`; `None`: the `Stw-Id` line decides.
pub(crate) fn recorded_changes(
    dir: &std::path::Path,
    commits: &[gix::ObjectId],
) -> Vec<Option<String>> {
    membership::decided(dir, commits).unwrap_or_else(|refusal| {
        eprintln!(
            "note: the records cannot be read ({}); the Stw-Id lines decide",
            refusal.message
        );
        vec![None; commits.len()]
    })
}

/// Why `tip` may not go to a branch at `target` for a conflict, for `stw topic`; an unreadable record also blocks.
pub(crate) fn conflict_blocker(
    dir: &std::path::Path,
    target: gix::ObjectId,
    tip: gix::ObjectId,
) -> Option<String> {
    store::Ctx::open(dir)
        .and_then(|ctx| conflict_gate::require_none(&ctx, "the topic", &[target], tip))
        .err()
        .map(|refusal| format!("{}: {}", refusal.code, refusal.message))
}

/// Records a conflict of a Change with the product's writer. For tests of what a conflict blocks: no command makes one
/// yet.
#[doc(hidden)]
pub fn record_conflict(
    dir: &std::path::Path,
    record: &crate::conflicts::record::Record,
) -> std::result::Result<(), String> {
    let why = |refusal: Refusal| format!("{}: {}", refusal.code, refusal.message);
    let ctx = store::Ctx::open(dir).map_err(why)?;
    let updates = conflict_records::stage(&ctx, std::slice::from_ref(record)).map_err(why)?;
    ctx.update_refs(&updates).map_err(why)
}

fn project_update(ctx: &Ctx, command: &str, preview: bool, report: &mut Report) -> Result<()> {
    update::project(ctx, command, preview, report).map_err(|mut error| {
        error.failed = true;
        error.writes.clone_from(&report.writes);
        error
    })
}

#[test]
fn projection_failure_preserves_completed_writes() {
    let dir = tempfile::tempdir().unwrap();
    gix::init(dir.path()).unwrap();
    let ctx = Ctx::open(dir.path()).unwrap_or_else(|e| panic!("{}", e.message));
    let mut report = Report::new("done");
    report.writes.push("refs");
    report.field("id", json!("K7M39QW2X4TB"));
    let error = project_update(&ctx, "change save", false, &mut report).unwrap_err();
    assert!(error.failed);
    assert_eq!(error.writes, ["refs"]);
}
