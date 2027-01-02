//! Project clone-local evidence. Never persist a step: a later read must
//! observe log expiry, journal retention and missing objects.
use super::{parse, timeline, Ctx};
use crate::error::Result;
use crate::journal::{self, Record};
use std::collections::{HashMap, HashSet};
use stw_model::history::*;
use stw_model::{ChangeId, CommitId, OperationId, RefName, Repo, StepId, Time};

fn oid(id: &str) -> Option<CommitId> {
    (!parse::is_zero(id)
        && matches!(id.len(), 40 | 64)
        && id.bytes().all(|b| b.is_ascii_hexdigit()))
    .then(|| CommitId(id.into()))
}

/// Hash the original source fields, before output escaping or correlation.
/// In particular no array index, group number or graph-derived count enters it.
fn key(source: &str, fields: impl serde::Serialize) -> Result<StepId> {
    let bytes = serde_json::to_vec(&(source, fields))?;
    Ok(StepId(format!("s-{}", &crate::sha256::hex(&bytes)[..12])))
}

fn step(repo: &str, id: StepId, at: Option<Time>, kind: &str, text: &str, source: Source) -> Step {
    Step {
        id,
        repo: Repo(repo.into()),
        scope: Scope::Clone,
        at,
        kind: kind.into(),
        text: text.into(),
        sources: vec![source],
        worktree: None,
        change: None,
        operation: None,
        head: Head {
            old: None,
            new: None,
        },
        moves: Vec::new(),
        left_behind: LeftBehind {
            count: None,
            kind: "unknown".into(),
        },
        gap: None,
    }
}

fn span(old: &str, new: &str) -> Head {
    Head {
        old: oid(old),
        new: oid(new),
    }
}

fn moved(step: &mut Step, name: &str, head: Head) {
    if name == "HEAD" || name.starts_with("HEAD@") {
        step.head = head;
        if name == "HEAD" && step.worktree.is_none() && step.operation.is_none() {
            step.worktree = Some(".".into());
        }
    } else {
        step.moves.push(Move {
            r#ref: RefName(name.into()),
            old: head.old,
            new: head.new,
        });
    }
}

fn from_record(
    repo: &str,
    rec: &Record,
    at: Option<Time>,
    common: &std::path::Path,
) -> Result<Step> {
    let mut row = step(
        repo,
        key("journal", &rec.id)?,
        at,
        &rec.command,
        &rec.command,
        Source::Stw,
    );
    row.worktree = super::worktree_key(common, &rec.worktree);
    row.operation = Some(OperationId(rec.id.clone()));
    row.change = (!rec.change.is_empty()).then(|| ChangeId(rec.change.clone()));
    let mut ids = HashSet::new();
    for r in rec.completed() {
        if let Some(id) = crate::change::stand_change(&r.name) {
            ids.insert(id.to_string());
        }
        moved(
            &mut row,
            &r.name,
            Head {
                old: r.before.clone().map(CommitId),
                new: r.after.clone().map(CommitId),
            },
        );
    }
    if row.change.is_none() && ids.len() == 1 {
        row.change = ids.into_iter().next().map(ChangeId);
    }
    if rec.state != journal::STATE_COMPLETED {
        row.gap = Some(rec.state.clone());
    }
    Ok(row)
}

fn merge_key(
    name: &str,
    old: &Option<CommitId>,
    new: &Option<CommitId>,
) -> (String, Option<String>, Option<String>) {
    (
        name.to_owned(),
        old.as_ref().map(|v| v.0.clone()),
        new.as_ref().map(|v| v.0.clone()),
    )
}

pub fn timeline_steps(
    ctx: &Ctx,
    timeline: &timeline::Timeline,
    options: &timeline::Options,
    repo: &str,
) -> Result<(Vec<Step>, Vec<String>)> {
    let mut damaged = vec![];
    let mut rows = Vec::new();
    let mut journal_keys = HashMap::new();
    if let Some(git) = ctx.repo.as_ref() {
        let (records, skipped) =
            journal::list_checked(git).map_err(crate::error::Error::repository)?;
        damaged = skipped;
        for rec in records {
            let (when, epoch) = operation_clock(&rec.started, rec.started_us)
                .map_or((None, 0), |(time, epoch)| (Some(time), epoch));
            let mut item = from_record(repo, &rec, when, &ctx.common)?;
            if item.at.is_none() {
                item.gap = Some("missing-time".into());
            }
            if let Some(filter) = &options.pattern {
                item.moves
                    .retain(|m| super::store::glob(filter, &m.r#ref.0));
                if !super::store::glob(filter, "HEAD") {
                    item.head = Head {
                        old: None,
                        new: None,
                    };
                }
                if item.moves.is_empty() && item.head.new.is_none() && item.head.old.is_none() {
                    continue;
                }
            }
            for m in &item.moves {
                journal_keys
                    .entry(merge_key(&m.r#ref.0, &m.old, &m.new))
                    .or_insert_with(Vec::new)
                    .push((epoch, rows.len()));
            }
            if item.head.new.is_some() || item.head.old.is_some() {
                journal_keys
                    .entry(merge_key("HEAD", &item.head.old, &item.head.new))
                    .or_insert_with(Vec::new)
                    .push((epoch, rows.len()));
            }
            rows.push((epoch, item));
        }
    }

    // Two resets to the same commit in one second may have the same
    // message. Correlate only unique events in both directions.
    let mut instances = HashMap::new();
    let mut matches = HashMap::new();
    for e in &timeline.entries {
        let span = span(&e.old, &e.new);
        let k = merge_key(&e.full_ref, &span.old, &span.new);
        for (epoch, index) in journal_keys.get(&k).into_iter().flatten() {
            if e.epoch.abs_diff(*epoch) <= 1 {
                *matches.entry((*index, k.clone())).or_insert(0usize) += 1;
            }
        }
    }
    let mut seen = HashSet::new();
    for entry in &timeline.entries {
        let name = entry.full_ref.as_str();
        let data = span(&entry.old, &entry.new);
        let reflog = entry.origin == "reflog";
        let sources = match (reflog, entry.origin, entry.flag) {
            (true, _, "covered") => vec![Source::Reflog, Source::Hook],
            (true, _, _) => vec![Source::Reflog],
            (_, "stw", _) => vec![Source::Stw],
            _ => vec![Source::Hook],
        };
        let narrow = merge_key(name, &data.old, &data.new);
        let mut matched = journal_keys
            .get(&narrow)
            .into_iter()
            .flatten()
            .filter(|(at, _)| entry.epoch.abs_diff(*at) <= 1);
        if let Some((_, index)) = matched.next() {
            if matched.next().is_none() && matches.get(&(*index, narrow.clone())) == Some(&1) {
                for source in sources {
                    if !rows[*index].1.sources.contains(&source) {
                        rows[*index].1.sources.push(source);
                    }
                }
                continue;
            }
        }
        // What is printed; the ID stays that of the stored text.
        let shown = crate::git_runner::redact(&entry.raw_message, &[]);
        let kind = shown.split([':', '(']).next().unwrap_or("").trim();
        let content = (
            name,
            &entry.old,
            &entry.new,
            entry.epoch,
            &entry.raw_message,
        );
        let ordinal = instances.entry((entry.origin, content)).or_insert(0usize);
        let id = key(entry.origin, (content, *ordinal))?;
        *ordinal += 1;
        let mut s = step(
            repo,
            id,
            parse::epoch_of(&entry.time)
                .map(Time::from_seconds)
                .transpose()?,
            kind,
            &shown,
            Source::Reflog,
        );
        s.sources = sources;
        if seen.insert(name) && reflog && !parse::is_zero(&entry.old) {
            s.gap = Some("truncated".into());
        } else if matches!(entry.flag, "old-unknown" | "uncovered") {
            s.gap = Some(entry.flag.into());
        }
        moved(&mut s, name, data);
        if let Some(key) = name.strip_prefix("HEAD@").filter(|key| {
            !key.is_empty() && *key != "." && *key != ".." && !key.contains(['/', '\\'])
        }) {
            let admin = ctx.common.join("worktrees").join(key).join("gitdir");
            s.worktree = std::fs::read_to_string(admin).ok().and_then(|line| {
                let path = std::path::Path::new(line.trim_end_matches(['\r', '\n'])).parent()?;
                super::worktree_key(&ctx.common, path.to_str()?)
            });
        }
        rows.push((entry.epoch, s));
    }
    rows.sort_by_key(|(at, _)| *at);
    let mut items: Vec<_> = rows.into_iter().map(|(_, item)| item).collect();
    // A ref filter omits other moves needed to reconstruct earlier branch tips.
    if options.pattern.is_none() {
        count_lost(ctx, &mut items);
    }
    items.reverse();
    Ok((items, damaged))
}

/// Original hook edges, not the incidental position of a node in a DFS.
/// A split or a merge can revisit a predecessor, also when a limit is hit.
pub fn evolution_steps(log: &super::evolog::Evolog, repo: &str) -> Result<Vec<Step>> {
    let mut stack: Vec<&str> = Vec::new();
    let mut items = Vec::new();
    for node in &log.nodes {
        stack.truncate(node.depth);
        if let Some(parent) = stack.last() {
            let id = key("rewrite", (&node.commit, parent, &node.kind, &node.time))?;
            let stamp = parse::epoch_of(&node.time);
            let at = stamp.map(Time::from_seconds).transpose()?;
            let mut item = step(
                repo,
                id,
                at,
                &node.kind,
                if node.subject_gap.is_some() {
                    ""
                } else {
                    &node.subject
                },
                Source::Hook,
            );
            item.head = span(&node.commit, parent);
            item.gap = node
                .subject_gap
                .map(str::to_owned)
                .or_else(|| (!node.flags.is_empty()).then(|| node.flags.clone()));
            items.push((stamp, item));
        }
        stack.push(&node.commit);
    }
    items.sort_by_key(|(stamp, _)| std::cmp::Reverse(*stamp));
    let items = items.into_iter().map(|(_, item)| item).collect();
    Ok(items)
}

fn list<T>(command: &str, data: T) -> stw_model::Envelope<T> {
    stw_model::Envelope {
        schema_version: 5,
        command: command.into(),
        outcome: stw_model::Outcome::Listed,
        data: Some(data),
        writes: vec![],
        operation: None,
        next: vec![],
        notices: vec![],
        error: None,
    }
}

pub fn timeline(
    ctx: &Ctx,
    t: &timeline::Timeline,
    options: &timeline::Options,
) -> Result<stw_model::Envelope<Timeline>> {
    let repo = super::repo_key(&ctx.common);
    let (items, damaged) = timeline_steps(ctx, t, options, &repo)?;
    let total = Some((items.len() + damaged.len()) as u64);
    let entries = t
        .entries
        .iter()
        .map(|e| Entry {
            time: e.time.clone(),
            r#ref: e.full_ref.clone(),
            old: e.old.clone(),
            new: e.new.clone(),
            origin: e.origin.into(),
            message: crate::git_runner::redact(&e.raw_message, &[]),
            flag: e.flag.into(),
            group: e.group.map(|n| format!("g{n}")),
        })
        .collect();
    let other_lines = t
        .other_lines
        .iter()
        .map(|l| Other {
            time: l.time.clone(),
            r#ref: timeline::display_name(&l.refname),
            old: l.old.clone(),
            new: l.new.clone(),
            context: l.context.clone(),
            worktree: l.worktree.clone(),
        })
        .collect();
    let mut gaps: Vec<Gap> = t
        .gaps
        .iter()
        .map(|g| Gap {
            kind: g.kind.into(),
            r#ref: g.refname.clone(),
            text: g.text.clone(),
        })
        .collect();
    let notices = damaged
        .iter()
        .map(|message| stw_model::Notice {
            code: "journal-record-damaged".into(),
            message: message.clone(),
            source: "journal".into(),
            repos: vec![Repo(repo.clone())],
            changes: vec![],
            count: Some(1),
        })
        .collect();
    gaps.extend(damaged.into_iter().map(|message| Gap {
        kind: "damaged-journal".into(),
        r#ref: "-".into(),
        text: message,
    }));
    let mut report = list(
        "oplog timeline",
        Timeline {
            repo: Repo(repo),
            items,
            total,
            next_cursor: None,
            entries,
            other_lines,
            gaps,
        },
    );
    report.notices = notices;
    Ok(report)
}

pub fn evolog(ctx: &Ctx, log: &super::evolog::Evolog) -> Result<stw_model::Envelope<Evolog>> {
    let repo = super::repo_key(&ctx.common);
    let items = evolution_steps(log, &repo)?;
    let count = |state: &str| {
        log.uncovered
            .iter()
            .filter(|row| row.state == state)
            .count()
    };
    let nodes = log
        .nodes
        .iter()
        .map(|n| Node {
            depth: n.depth,
            commit: CommitId(n.commit.clone()),
            subject: n.subject.clone(),
            rewritten_by: n.kind.clone(),
            time: n.time.clone(),
            flags: n.flags.clone(),
        })
        .collect();
    let gaps = Coverage {
        capture_errors_log: log.capture_errors_log,
        capture_gaps_file: log.capture_gaps_file,
        uncovered_rewrites: count("uncovered"),
        hook_absent: count("hook-absent"),
        unknown_window: count("unknown-window"),
        pre_install: log.pre_install,
        compared_with_reflog: log.label.clone().map(RefName),
        bad_lines: log.bad,
        log_exists: log.log_exists,
        unreadable: log
            .unreadable
            .iter()
            .map(|(file, why)| Unreadable {
                file: file.clone(),
                text: format!("not read: {why}"),
            })
            .collect(),
    };
    Ok(list(
        "oplog evolog",
        Evolog {
            repo: Repo(repo),
            total: if log.nodes.iter().any(|n| n.flags.contains("limit")) {
                None
            } else {
                Some(items.len() as u64)
            },
            items,
            next_cursor: None,
            source: "hook".into(),
            tip: CommitId(log.tip.clone()),
            r#ref: log.label.clone().map(RefName),
            pairs: log.pairs,
            nodes,
            gaps,
        },
    ))
}

/// Reverse the recorded branch moves once, starting with the present
/// branch tips. Detached heads and private undo holds are not branches.
/// Never treat an expired object or a shallow boundary as a zero count.
fn count_lost(ctx: &Ctx, rows: &mut [Step]) {
    let Some(repo) = ctx.repo.as_ref() else {
        return;
    };
    let Ok(branches) = crate::repo::local_branches(repo) else {
        return;
    };
    let mut tips = branches
        .into_iter()
        .map(|(name, id)| (format!("refs/heads/{name}"), id))
        .collect::<HashMap<_, _>>();
    let mut history_ok = matches!(repo.shallow_commits(), Ok(None));
    let mut cache = HashMap::new();
    for row in rows.iter_mut().rev() {
        let mut previous = Vec::new();
        let mut held = tips.values().copied().collect::<Vec<_>>();
        let mut state_ok = history_ok;
        let mut collect = |old: &Option<CommitId>, new: &Option<CommitId>| {
            if let Some(old) = old {
                if let Ok(oid) = journal::parse_oid(&old.0) {
                    previous.push(oid);
                } else {
                    state_ok = false;
                }
            }
            if let Some(new) = new {
                if let Ok(oid) = journal::parse_oid(&new.0) {
                    held.push(oid);
                } else {
                    state_ok = false;
                }
            }
        };
        collect(&row.head.old, &row.head.new);
        for m in &row.moves {
            if m.r#ref.0.starts_with("refs/heads/") {
                collect(&m.old, &m.new);
            }
        }
        if state_ok && row.gap.as_deref() != Some("old-unknown") {
            held.sort_unstable();
            held.dedup();
            let mut lost = HashSet::new();
            for oid in previous {
                if held.contains(&oid) {
                    continue;
                }
                let range = cache
                    .entry((oid, held.clone()))
                    .or_insert_with(|| crate::repo::range_commits_excluding(repo, oid, &held).ok());
                if let Some(v) = range {
                    lost.extend(v.iter().copied());
                } else {
                    state_ok = false;
                    break;
                }
            }
            if state_ok {
                let kind = if lost.is_empty() {
                    "none"
                } else if row.moves.iter().any(|m| m.new.is_none()) {
                    "deleted"
                } else {
                    "replaced"
                };
                row.left_behind = LeftBehind {
                    count: Some(lost.len()),
                    kind: kind.into(),
                };
            }
        }
        for m in &row.moves {
            if m.r#ref.0.starts_with("refs/heads/") {
                if let Some(id) = m.old.as_ref().and_then(|id| journal::parse_oid(&id.0).ok()) {
                    tips.insert(m.r#ref.0.clone(), id);
                } else {
                    tips.remove(&m.r#ref.0);
                }
            }
        }
        if row.gap.as_deref() == Some("truncated") {
            history_ok = false;
        }
    }
}
