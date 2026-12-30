//! Shared read model. Keep the Git reads here so the model needs no repository.
use super::commands::{proposal, review_versions, status_row};
use super::policy::Review;
use super::store::{self, text};
use super::versions::{self, Subject};
use super::{Issue, Result};
use crate::change::{shortid, store::Ctx, view};
use serde_json::Value;
use stw_model::{change as wire, *};

fn known<T>(value: Option<T>) -> Known<T> {
    match value {
        Some(value) => Known::Ok { value },
        None => Known::Unknown {
            reason: Reason::NotRecorded,
        },
    }
}

fn string(row: &Value, key: &str) -> String {
    text(row, key).to_owned()
}

fn seconds(value: &Value) -> Option<i64> {
    value
        .as_i64()
        .or_else(|| crate::github::parse_utc(value.as_str()?))
}

fn at(value: &Value) -> Result<Time> {
    Ok(Time::from_seconds(seconds(value).ok_or_else(|| {
        Issue::incomplete("missing record time")
    })?)?)
}

fn stored_time(value: &Value) -> Result<Known<Time>> {
    Ok(known(seconds(value).map(Time::from_seconds).transpose()?))
}

fn patch_id(id: &str, n: usize) -> PatchSetId {
    PatchSetId(format!("{id}/{n}"))
}

fn votes(review: &Review<'_>, ps: versions::PatchSet) -> Result<Vec<wire::Vote>> {
    let source = |head: &str| {
        review
            .subject
            .versions
            .iter()
            .find(|p| p.head == head)
            .map(|p| patch_id(&review.subject.change.id, p.number))
    };
    let view = review.overview(ps);
    view.rows
        .iter()
        .filter_map(|row| {
            // The author of the carry records the transfer. The vote itself belongs
            // to the selected reviewer on the source patch set, even across a chain.
            let (by, model, independent, value) = if row["kind"] == "carry" {
                let prior = review
                    .subject
                    .versions
                    .iter()
                    .find(|earlier| earlier.head == text(row, "from"))?;
                let prior_view = review.overview(*prior);
                let (author, vote) = prior_view.assessment.selected_vote()?;
                (
                    author.clone(),
                    vote.model.clone(),
                    vote.independent,
                    vote.value,
                )
            } else {
                let value = row["votes"]["Code-Review"].as_i64()?;
                let author = string(row, "author");
                let independent = row["independent"]
                    .as_bool()
                    .unwrap_or(!view.owners.contains(&author) && author != "unknown");
                (author, string(row, "model"), independent, value)
            };
            Some(at(&row["created"]).map(|at| wire::Vote {
                independent,
                by,
                model,
                label: "Code-Review".to_owned(),
                value: value as i8,
                at,
                carried_from: source(text(row, "from")),
                text: string(row, "body"),
            }))
        })
        .collect()
}

fn findings(review: &Review<'_>, ps: versions::PatchSet) -> Result<Vec<wire::Finding>> {
    let rows = review.rows(ps.head);
    project_findings(&review.subject.change.id, ps.number, &rows)
}

fn project_findings(change: &str, number: usize, rows: &[&Value]) -> Result<Vec<wire::Finding>> {
    let id = |local: &str| FindingId(format!("{}/{}#{local}", change, number));
    rows.iter()
        .filter(|row| row["kind"] == "comment")
        .map(|row| {
            let latest = rows.iter().rev().find(|action| {
                action["kind"] == "resolve"
                    && action["target"] == row["id"]
                    && action["authorized"] == true
            });
            let state = latest.map_or("open", |entry| text(entry, "state"));
            let resolution = latest
                .filter(|_| state != "open")
                .map(|entry| -> Result<_> {
                    Ok(wire::Resolution {
                        by: string(entry, "author"),
                        at: at(&entry["created"])?,
                        note: string(entry, "note"),
                        commit: entry["by_head"].as_str().map(|s| CommitId(s.into())),
                        change: entry["by_change"].as_str().map(|s| ChangeId(s.into())),
                    })
                })
                .transpose()?;
            Ok(wire::Finding {
                id: id(text(row, "id")),
                severity: serde_json::from_value(row["severity"].clone())?,
                text: string(row, "text"),
                file: row["file"].as_str().map(String::from),
                line: row["line"].as_u64(),
                by: string(row, "author"),
                model: row["model"]
                    .as_str()
                    .filter(|label| !label.is_empty())
                    .map(String::from),
                at: at(&row["created"])?,
                reply_to: row["parent"].as_str().map(id),
                state: serde_json::from_value(Value::from(state))?,
                resolution,
            })
        })
        .collect()
}

/// Use the row returned by the append. A later resolution may already have
/// reopened this finding by the time the caller prints its own result.
pub(super) fn action_report(ctx: &Ctx, command: &str, entry: &Value) -> Result<Value> {
    use stw_model::update as write;
    let id = text(entry, "subject")
        .strip_prefix("change:")
        .ok_or_else(|| Issue::incomplete("missing review subject"))?;
    let ps = entry["ps"]
        .as_u64()
        .ok_or_else(|| Issue::incomplete("missing patch set"))? as usize;
    let head = CommitId(string(entry, "head"));
    let common = stw_model::WrittenChange {
        change: ChangeId(id.into()),
        before: Some(head.clone()),
        after: Some(head),
        base: Some(CommitId(string(entry, "base"))),
        patch_set: Some(patch_id(id, ps)),
    };
    let repo =
        crate::output::model_repo(&ctx.repo).map_err(|why| Issue::incomplete(why.to_string()))?;
    let mut row = serde_json::to_value(common)?;
    if command == "review abandon" {
        row["state"] = entry["state"].clone();
        row["by"] = entry["author"].clone();
        row["at"] = serde_json::to_value(at(&entry["created"])?)?;
        row["note"] = entry["note"].clone();
        row["model"] = entry["model"].clone();
    } else {
        let comment = entry.get("comment").unwrap_or(entry);
        let finding = project_findings(
            id,
            ps,
            &[comment, entry]
                .into_iter()
                .take(if command == "review comment" { 1 } else { 2 })
                .collect::<Vec<_>>(),
        )?
        .pop()
        .ok_or_else(|| Issue::incomplete("missing finding"))?;
        row["finding"] = serde_json::to_value(finding)?;
    }
    let raw = serde_json::json!({"items":[{"repo":repo,"dry_run":false,"changes":[row]}]});
    let data = if command == "review abandon" {
        serde_json::to_value(serde_json::from_value::<
            write::Updates<write::ReviewAbandon>,
        >(raw)?)?
    } else {
        serde_json::to_value(serde_json::from_value::<write::Updates<write::Comment>>(
            raw,
        )?)?
    };
    Ok(serde_json::json!({"data":data,"warnings":entry["warnings"]}))
}

fn commits(ctx: &Ctx, ps: versions::PatchSet) -> Result<Vec<wire::Commit>> {
    let Some(base) = ps.base else {
        return Ok(Vec::new());
    };
    let ids = if ps.head == base {
        Vec::new()
    } else if ctx
        .repo
        .find_commit(ps.head)?
        .parent_ids()
        .map(|oid| oid.detach())
        .eq([base])
    {
        vec![ps.head]
    } else {
        crate::repo::range_commits(&ctx.repo, ps.head, base)
            .map_err(|why| Issue::incomplete(why.to_string()))?
    };
    ids.into_iter()
        .rev()
        .map(|oid| {
            let commit = ctx.repo.find_commit(oid)?;
            let author = commit.author()?;
            Ok(wire::Commit {
                hash: CommitId(oid.to_string()),
                title: commit
                    .message_raw()?
                    .to_string()
                    .lines()
                    .next()
                    .unwrap_or_default()
                    .into(),
                author: author.name.to_string(),
                at: Time::from_seconds(author.time()?.seconds)?,
            })
        })
        .collect()
}

fn patch_sets(ctx: &Ctx, review: &Review<'_>) -> Result<Vec<wire::PatchSet>> {
    let change = &review.subject.change;
    let facts = change.meta["facts"]
        .as_array()
        .ok_or_else(|| Issue::incomplete("missing Change facts"))?;
    let number = |head: &str| {
        review
            .subject
            .versions
            .iter()
            .find(|ps| ps.head == head)
            .map(|ps| patch_id(&change.id, ps.number))
    };
    let mut result = Vec::new();
    for (&ps, row) in review
        .subject
        .versions
        .iter()
        .zip(review_versions(ctx, review)?.iter())
    {
        let head = ps.head.to_string();
        let position = facts
            .iter()
            .position(|f| f["k"] == "edge" && f["new"] == head);
        let edge = position.map_or(&Value::Null, |i| &facts[i]);
        let boundary = facts
            .iter()
            .skip(position.map_or(0, |i| i + 1))
            .position(|f| f["k"] == "edge")
            .map_or(facts.len(), |i| i + position.map_or(0, |j| j + 1));
        let target = facts[..boundary]
            .iter()
            .rev()
            .find(|f| f["k"] == "target")
            .and_then(|f| f["v"].as_str())
            .map(|r| RefName(r.into()));
        let rows = review.rows(ps.head);
        let request = rows
            .iter()
            .rev()
            .find(|row| row["kind"] == "request")
            .map(|r| -> Result<_> {
                Ok(wire::Request {
                    state: serde_json::from_value(
                        rows.iter()
                            .rev()
                            .find(|action| matches!(text(action, "kind"), "request" | "state"))
                            .map_or(&r["state"], |action| &action["state"])
                            .clone(),
                    )?,
                    by: string(r, "author"),
                    model: string(r, "model"),
                    at: at(&r["created"])?,
                    title: string(r, "title"),
                    deliver: if r["deliver"] == "publish" {
                        wire::Deliver::Publish
                    } else {
                        wire::Deliver::Land
                    },
                    reviewers: review.overview(ps).reviewers,
                    note: r["note"].as_str().map(String::from),
                    inherited_from: number(text(r, "inherited_from")),
                })
            })
            .transpose()?;
        let carry = &row["carry_over"];
        let operation = if edge.get("command").is_some() {
            known(Some(
                edge["operation"].as_str().map(|s| OperationId(s.into())),
            ))
        } else {
            known(None)
        };
        let timestamp = seconds(&edge["at"])
            .or_else(|| change.facts("base").next().and_then(|f| seconds(&f["at"])))
            .or_else(|| facts.iter().find_map(|f| seconds(&f["at"])))
            .or_else(|| {
                ctx.repo
                    .find_commit(ps.head)
                    .ok()?
                    .time()
                    .ok()
                    .map(|at| at.seconds)
            })
            .ok_or_else(|| Issue::incomplete("patch set has no timestamp"))?;
        result.push(wire::PatchSet {
            id: patch_id(&change.id, ps.number),
            number: ps.number,
            target: known(target),
            head: CommitId(head),
            base: known(ps.base.map(|oid| CommitId(oid.to_string()))),
            predecessor: known(
                edge.get("predecessor")
                    .map(|v| v.as_str().map(|s| PatchSetId(s.into()))),
            ),
            command: known(edge["command"].as_str().map(String::from)),
            operation,
            discarded: ps.discarded,
            at: Time::from_seconds(timestamp)?,
            by: known(edge["by"].as_str().map(String::from)),
            commits: commits(ctx, ps)?,
            patch_id: rows
                .iter()
                .rev()
                .find_map(|r| r["patch_id"].as_str().map(String::from)),
            request,
            verdict: serde_json::from_value(row["verdict"].clone())?,
            carry: carry.is_object().then(|| wire::Carry {
                possible: carry["possible"] == true,
                from: number(text(carry, "from")),
                patch_id: carry["patch_id"].as_str().map(String::from),
                reason: carry["reason"].as_str().map(String::from),
            }),
            place: if change.status() == "landed" {
                wire::Place::Target
            } else if change.published().unwrap_or_default()["sha"] == ps.head.to_string() {
                wire::Place::Branch
            } else {
                wire::Place::Unlanded
            },
            votes: votes(review, ps)?,
            findings: findings(review, ps)?,
        });
    }
    result.sort_by_key(|ps| ps.number);
    Ok(result)
}

fn open_findings(review: &Review<'_>) -> Result<wire::Open> {
    let mut counts = wire::Open {
        blocking: 0,
        nit: 0,
        info: 0,
    };
    for &ps in &review.subject.versions {
        for finding in findings(review, ps)? {
            if finding.state != wire::FindingState::Open {
                continue;
            }
            match finding.severity {
                wire::Severity::Blocking => counts.blocking += 1,
                wire::Severity::Nit => counts.nit += 1,
                wire::Severity::Info => counts.info += 1,
            }
        }
    }
    Ok(counts)
}

fn landing(change: &crate::change::store::Change) -> Result<Option<wire::Landing>> {
    let Some(closed) = change
        .facts("closed")
        .last()
        .filter(|_| change.status() == "landed")
    else {
        return Ok(None);
    };
    let proof = &closed["proof"];
    let recorded = |key: &str| closed[key].as_str().map(|s| CommitId(s.into()));
    let checks = closed["checks"].as_array().map(|items| {
        items
            .iter()
            .map(|c| wire::Check {
                command: string(c, "command"),
                commit: CommitId(string(c, "commit")),
                ok: c["ok"] == true,
            })
            .collect()
    });
    Ok(Some(wire::Landing {
        target: known(
            proof["target_ref"]
                .as_str()
                .map(|name| RefName(name.into())),
        ),
        commit: CommitId(change.head.to_string()),
        before: known(recorded("before")),
        after: known(recorded("after")),
        at: stored_time(&closed["at"])?,
        by: known(closed["by"].as_str().map(String::from)),
        pushed: known(closed["pushed"].as_bool()),
        no_review: known(
            closed
                .get("no_review")
                .map(|r| r.as_str().map(|why| wire::NoReview { reason: why.into() })),
        ),
        checks: known(checks),
        review: known(
            closed
                .get("review_evidence")
                .and_then(|v| serde_json::from_value(v.clone()).ok()),
        ),
    }))
}

fn tree(
    ctx: &Ctx,
    change: &crate::change::store::Change,
    row: &Value,
    observed: Option<&Value>,
) -> Result<Option<wire::Worktree>> {
    let Some(path) = ctx
        .worktree_of(change)
        .filter(|_| row["worktree_state"] != "no-worktree")
    else {
        return Ok(None);
    };

    let state: wire::WorktreeState = serde_json::from_value(row["worktree_state"].clone())?;
    let files = if state == wire::WorktreeState::Ok {
        let current;
        let data = if let Some(tree) = observed {
            &tree["dirty_files"]
        } else {
            current = super::worktrees::dirty_files(
                &path,
                std::time::Instant::now() + std::time::Duration::from_secs(3),
            );
            &current
        };
        if data["state"] == "ok" {
            Known::Ok {
                value: wire::Files {
                    count: data["count"].as_u64().unwrap_or_default() as usize,
                    items: data["items"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|entry| wire::FileStatus {
                            path: string(entry, "path"),
                            path_bytes: entry["path_bytes"].as_str().map(String::from),
                            status: string(entry, "status"),
                        })
                        .collect(),
                    truncated: data["truncated"] == true,
                },
            }
        } else {
            Known::Unknown {
                reason: if data["state"] == "partial" {
                    Reason::TimeBudget
                } else {
                    Reason::GitFailed
                },
            }
        }
    } else {
        Known::Unknown {
            reason: Reason::NotRead,
        }
    };
    let relative = FilePath::new(&ctx.main, &path);
    Ok(Some(wire::Worktree {
        path: relative.path,
        path_bytes: relative.path_bytes,
        state,
        slot: row["slot"].as_str().map(String::from),
        files,
    }))
}

/// Repository identity and abbreviation rules belong to the snapshot, not each row.
struct Snapshot {
    index: shortid::Index,
    repo: Repo,
}

impl Snapshot {
    fn new(ctx: &Ctx) -> Result<Self> {
        Ok(Self {
            index: shortid::Index::load(ctx)?,
            repo: crate::output::model_repo(&ctx.repo)
                .map_err(|why| Issue::incomplete(why.to_string()))?,
        })
    }
}

type Finish<T> = fn(&Ctx, &Review<'_>, wire::ChangeItem) -> Result<T>;

fn batch<T: Send>(
    ctx: &Ctx,
    subjects: &[&Subject],
    peers: &[Subject],
    finish: Finish<T>,
) -> Result<Vec<Result<T>>> {
    let snapshot = Snapshot::new(ctx)?;
    let incomplete = peers.iter().any(|peer| peer.change.moved_outside())
        || peers.iter().filter(|peer| !peer.change.closed).count()
            < ctx.ids(crate::change::store::LIVE)?.len();
    if subjects.len() <= 1 {
        return Ok(subjects
            .iter()
            .map(|s| project(ctx, s, peers, incomplete, &snapshot, None, finish))
            .collect());
    }
    // A worker keeps its Git cache for its slice, including the objects
    // reachable from the default branch. Each slice preserves list order.
    let top = &ctx.top;
    let slices = subjects
        .chunks(subjects.len().div_ceil(4))
        .collect::<Vec<_>>();
    let pages = crate::repo::par_map(&slices, 4, |slice| -> Result<_> {
        let worker = Ctx::open(top)?;
        Ok(slice
            .iter()
            .map(|s| project(&worker, s, peers, incomplete, &snapshot, None, finish))
            .collect::<Vec<_>>())
    });
    Ok(pages
        .into_iter()
        .collect::<Result<Vec<_>>>()?
        .into_iter()
        .flatten()
        .collect())
}

fn project<T>(
    ctx: &Ctx,
    subject: &Subject,
    peers: &[Subject],
    incomplete: bool,
    snapshot: &Snapshot,
    observed: Option<&Value>,
    finish: Finish<T>,
) -> Result<T> {
    let change = &subject.change;
    let history = store::read(&ctx.repo, &change.id, store::tip(ctx, &change.id)?)?;
    let review = Review::from_subject(ctx, subject, &history)?;
    let row = match observed {
        Some(read) => read.clone(),
        None => {
            let mut row = status_row(ctx, subject, Some(peers))?;
            if incomplete
                && matches!(
                    row["phase"].as_str(),
                    Some("ready-to-land" | "ready-to-publish")
                )
                && super::versions::unreadable_holding(ctx, subject.change.base()?)?.is_some()
            {
                row = status_row(ctx, subject, None)?;
            }
            row
        }
    };
    let mut info = view::describe(ctx, change)?;
    if let Some(entry) = change.facts("closed").last().filter(|_| change.closed) {
        info["reason"] = entry["reason"].clone();
    }

    info["behind"] = crate::change::follows::behind(ctx, change, &info["follows"]);
    let facts = change.meta["facts"]
        .as_array()
        .ok_or_else(|| Issue::incomplete("missing facts"))?;
    let current = subject.selected();
    let assessment = current
        .map(|ps| review.overview(*ps).assessment)
        .unwrap_or_default();
    let verdict = if current.is_none() {
        wire::Verdict::NoReview
    } else {
        serde_json::from_value(Value::from(assessment.verdict))?
    };
    let selected = assessment.selected_vote().map(|(_, vote)| vote);
    let claim = &info["claim"];
    let workflow = &row["workflow"];
    let target = string(&info, "target");
    let base = change.base()?;
    let commits = |head| -> Result<usize> {
        let names = crate::change::defaults::default_names(ctx)?;
        let mut tips = crate::change::defaults::default_tips(ctx, &names)?;
        tips.extend(crate::change::defaults::remote_default_tips(ctx, &names)?);
        tips.push(change.head);
        crate::repo::range_commits_excluding(&ctx.repo, head, &tips)
            .map(|ids| ids.len())
            .map_err(|why| Issue::incomplete(why.to_string()))
    };
    let unsaved = store::oid(text(&info, "unsaved_head"))
        .map(|head| -> Result<_> {
            Ok(wire::Unsaved {
                head: CommitId(head.to_string()),
                commits: commits(head)?,
            })
        })
        .transpose()?;
    let conflicts = if change.closed {
        Known::Unknown {
            reason: Reason::NotRead,
        }
    } else if row["conflicts_unknown"].is_string() {
        Known::Unknown {
            reason: Reason::Unreadable,
        }
    } else {
        Known::Ok {
            value: row["conflicts"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(|p| FilePath::new(&ctx.main, &ctx.main.join(p)))
                .collect(),
        }
    };
    let blocker = row["land_blocker"]
        .as_str()
        .map(|code| -> Result<_> {
            Ok(wire::Blocker {
                code: serde_json::from_value(Value::from(code))?,
                message: string(&row, "land_blocker_reason"),
                next: string(&row, "land_blocker_next"),
            })
        })
        .transpose()?;
    let workflow = workflow.clone();
    let follows = info["follows"].clone();
    let labels = serde_json::from_value(info["labels"].clone())?;
    let published = change
        .published()
        .map(|p| -> Result<_> {
            Ok(wire::Published {
                remote: string(&p, "remote"),
                branch: string(&p, "branch"),
                commit: CommitId(string(&p, "sha")),
                at: at(&p["at"])?,
            })
        })
        .transpose()?;
    let postponed = info["postponed"]
        .as_object()
        .map(|_| -> Result<_> {
            let p = &info["postponed"];
            Ok(wire::Postponed {
                reason: string(p, "reason"),
                since: at(&p["since"])?,
                by: p["by"].as_str().map(String::from),
            })
        })
        .transpose()?;
    let mut times = facts.iter().filter_map(|f| seconds(&f["at"]));
    let created = times
        .next()
        .or_else(|| {
            ctx.repo
                .find_commit(change.head)
                .ok()?
                .time()
                .ok()
                .map(|at| at.seconds)
        })
        .ok_or_else(|| Issue::incomplete("missing creation time"))?;
    let updated = times
        .chain(history.iter().filter_map(|r| seconds(&r["created"])))
        .max()
        .unwrap_or(created)
        .max(created);
    let item = wire::ChangeItem {
        id: ChangeId(change.id.clone()),
        short_id: snapshot.index.short(&change.id).to_owned(),
        repo: snapshot.repo.clone(),
        repo_bytes: None,
        title: change.name().into(),
        status: if !change.closed {
            wire::Status::Open
        } else {
            serde_json::from_value(Value::from(change.status()))?
        },
        head: CommitId(change.head.to_string()),
        phase: serde_json::from_value(row["phase"].clone())?,
        blocker,
        workflow: serde_json::from_value(workflow)?,
        review: wire::Review {
            verdict,
            code_review: selected.map(|vote| vote.value as i8),
            carried: selected.is_some_and(|vote| vote.carried),
            open: open_findings(&review)?,
        },
        author: known(info["author"].as_object().map(|_| {
            Actor {
                actor: string(&info["author"], "actor"),
                model: info["author"]["model"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(String::from),
            }
        })),
        claim: claim
            .as_object()
            .map(|_| -> Result<_> {
                Ok(wire::Claim {
                    actor: string(claim, "actor"),
                    model: claim["model"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .map(String::from),
                    role: string(claim, "role"),
                    since: at(&claim["since"])?,
                })
            })
            .transpose()?,
        work_item: info["work_item"].as_str().map(|id| WorkItemId(id.into())),
        topic: info["topic"].as_str().map(String::from),
        changelog: proposal(review.history)
            .cloned()
            .map(serde_json::from_value)
            .transpose()?,
        labels,
        postponed,
        follows: serde_json::from_value(follows)?,
        target: wire::Target {
            state: if target.starts_with("refs/") && ctx.reference(&target)?.is_some() {
                wire::TargetState::Ok
            } else {
                wire::TargetState::Missing
            },
            r#ref: RefName(target),
            assumed: info["target_assumed"] == true,
        },
        current: current.map(|ps| patch_id(&change.id, ps.number)),
        base: CommitId(base.to_string()),
        behind: serde_json::from_value(info["behind"].clone())?,
        worktree: tree(ctx, change, &info, observed)?,
        unsaved,
        conflicts,
        size: observed.map_or_else(
            || super::repository_status::size(ctx, change),
            projected_size,
        ),
        published,
        closed_reason: info["reason"].as_str().map(String::from),
        landing: landing(change)?,
        created: Time::from_seconds(created)?,
        updated: Time::from_seconds(updated)?,
    };
    finish(ctx, &review, item)
}

/// Lists consume the summary directly. Reading discarded commit ranges,
/// carry proofs and history only makes sense for the detailed commands.
fn details(ctx: &Ctx, review: &Review<'_>, item: wire::ChangeItem) -> Result<wire::Change> {
    let change = &review.subject.change;
    let facts = change.meta["facts"]
        .as_array()
        .ok_or_else(|| Issue::incomplete("missing Change facts"))?;
    let versions = patch_sets(ctx, review)?;
    let accepted = change.labels().accepted;
    let history = facts
        .iter()
        .enumerate()
        .filter(|(index, fact)| {
            matches!(
                text(fact, "k"),
                "name"
                    | "wi"
                    | "topic"
                    | "label"
                    | "status"
                    | "target"
                    | "postponed"
                    | "changelog"
                    | "link"
                    | "follows"
            ) && (fact["k"] != "label" || accepted.contains(index))
        })
        .map(|(_, fact)| -> Result<_> {
            Ok(wire::History {
                kind: match text(fact, "k") {
                    "wi" => "work_item",
                    "label" => "labels",
                    other => other,
                }
                .into(),
                value: match text(fact, "k") {
                    "label" => serde_json::json!({"action":fact["op"],"label":fact["v"]}),
                    _ => fact["v"].clone(),
                },
                at: stored_time(&fact["at"])?,
                by: known(fact["by"].as_str().map(String::from)),
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let orphaned = review
        .orphaned()
        .iter()
        .map(|row| CommitId(string(row, "head")))
        .collect();
    Ok(item.with_details(versions, history, orphaned))
}

fn read_change(ctx: &Ctx, id: &str, address: Option<&Value>) -> Result<wire::Change> {
    let change = ctx.load(id)?;
    // A historical lookup can match a partial edge that records only its
    // old commit, or an externally moved ref. Neither establishes a review sequence.
    let mut subject =
        if change.moved_outside() || change.facts("edge").any(|edge| edge["new"].is_null()) {
            Subject {
                change,
                versions: Vec::new(),
            }
        } else {
            Subject::load(ctx, change)?
        };
    let actual = address.map(|_| subject.change.clone());
    if let Some(view) = address {
        // Load the saved sequence first: an ancestor need not have been
        // saved as a patch set. All projected fields use the same head.
        subject.change.head = store::oid(text(view, "head"))
            .ok_or_else(|| Issue::incomplete("invalid addressed head"))?;
        subject.change.meta["current"] = serde_json::json!(subject.selected().map(|ps| ps.number));
        if subject.selected().is_none() {
            subject.change.add_fact(
                "base",
                serde_json::json!({"v":view["base"], "why":"address"}),
            );
        }
    }
    let (peers, warnings) = versions::load_all(ctx, false)?;
    let snapshot = Snapshot::new(ctx)?;
    let mut result = project(
        ctx,
        &subject,
        &peers,
        !warnings.is_empty(),
        &snapshot,
        None,
        details,
    )?;
    if let Some(actual) = actual {
        subject.change = actual;
        result.unsaved = project(
            ctx,
            &subject,
            &peers,
            !warnings.is_empty(),
            &snapshot,
            None,
            details,
        )?
        .unsaved;
    }
    Ok(result)
}

/// Keep the same phase, patch set and review calculation as Change list.
/// A damaged record counts in the total but cannot stand in for an item.
pub(crate) fn status_items(path: &std::path::Path, rows: &[Value]) -> Vec<wire::ChangeItem> {
    if rows.is_empty() {
        return Vec::new();
    }
    let Ok(ctx) = Ctx::open_for_status(path) else {
        return Vec::new();
    };
    let Ok(snapshot) = Snapshot::new(&ctx) else {
        return Vec::new();
    };
    rows.iter()
        .filter_map(|row| {
            let id = row["id"].as_str()?;
            let subject = Subject::load(&ctx, ctx.load_for_status(id).ok()?).ok()?;
            project(
                &ctx,
                &subject,
                &[],
                false,
                &snapshot,
                Some(row),
                |_, _, item| Ok(item),
            )
            .ok()
        })
        .collect()
}

fn projected_size(row: &Value) -> Known<wire::Size> {
    let stats = &row["net_diff"];
    if let (Some(commits), Some(files), Some(added), Some(removed)) = (
        row["commit_count"].as_u64(),
        stats["files"].as_u64(),
        stats["additions"].as_u64(),
        stats["deletions"].as_u64(),
    ) {
        Known::Ok {
            value: wire::Size {
                commits: commits as usize,
                files: files as usize,
                added: added as usize,
                removed: removed as usize,
            },
        }
    } else {
        Known::Unknown {
            reason: match row["stats_reason"].as_str() {
                Some("time-budget") => Reason::TimeBudget,
                Some("limit") => Reason::Limit,
                Some("no-commits") => Reason::NoCommits,
                Some("work-head-mismatch") => Reason::WorkHeadMismatch,
                Some("foreign-commit") => Reason::ForeignCommit,
                Some("merge-commit") => Reason::MergeCommit,
                Some("work-heads-unknown" | "several-work-heads") => Reason::WorkHeadsUnknown,
                Some("records-incomplete") => Reason::RecordsIncomplete,
                Some("diff-unavailable") => Reason::GitFailed,
                _ => Reason::Unreadable,
            },
        }
    }
}

pub(in crate::change) fn inspect(
    ctx: &Ctx,
    command: &str,
    fields: &mut serde_json::Map<String, Value>,
) -> crate::error::Result<Value> {
    let model_error = |e: serde_json::Error| crate::error::Error::repository(e.to_string());
    match command {
        "change show" => {
            let doc = &fields["change"];
            let change = read_change(ctx, text(doc, "id"), doc.get("address").map(|_| doc))
                .map_err(|why| crate::error::Error::repository(why.message))?;
            let lookup = fields.get("lookup").map(|entry| wire::Lookup {
                query: string(entry, "query"),
                commit: CommitId(string(entry, "commit")),
                title: string(entry, "subject"),
                via: entry["via"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(String::from)
                    .collect(),
                trailer_changes: entry["trailer_ids"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(|id| ChangeId(id.to_owned()))
                    .collect(),
                is_head: entry["is_head"] == true,
            });
            serde_json::to_value(wire::ShowChange { change, lookup }).map_err(model_error)
        }
        "change path" => {
            let change = read_change(ctx, fields["id"].as_str().unwrap_or_default(), None)
                .map_err(|why| crate::error::Error::repository(why.message))?;
            serde_json::to_value(wire::ChangePath { change }).map_err(model_error)
        }
        "change list" => {
            let (mut subjects, broken) = versions::scan(ctx, true)
                .map_err(|why| crate::error::Error::repository(why.message))?;
            let ordered = fields["changes"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|entry| text(entry, "id"))
                .filter(|id| !id.is_empty())
                .collect::<Vec<_>>();
            // A moved ref stays visible, but has no selected review patch set until saved.
            let known: std::collections::BTreeSet<_> = subjects
                .iter()
                .map(|subject| subject.change.id.clone())
                .collect();
            for id in &ordered {
                if !known.contains(*id) {
                    if let Ok(change) = ctx.load(id) {
                        if change.moved_outside() {
                            subjects.push(Subject {
                                change,
                                versions: Vec::new(),
                            });
                        }
                    }
                }
            }
            let by_id = subjects
                .iter()
                .map(|s| (s.change.id.as_str(), s))
                .collect::<std::collections::BTreeMap<_, _>>();
            let mut findings = Vec::new();
            let selected = ordered
                .iter()
                .filter_map(|&id| {
                    if let Some(subject) = by_id.get(id) {
                        return Some(*subject);
                    }
                    let message = broken
                        .iter()
                        .find(|(cid, _)| cid == id)
                        .map_or("missing change", |(_, message)| message.as_str());
                    findings.push(
                        serde_json::json!({"code":"unreadable-record","id":id,"message":message}),
                    );
                    None
                })
                .collect::<Vec<_>>();
            let results = batch(ctx, &selected, &subjects, |_, _, item| Ok(item))
                .map_err(|why| crate::error::Error::repository(why.message))?;
            let mut items = Vec::new();
            for (subject, result) in selected.into_iter().zip(results) {
                match result {
                    Ok(item) => items.push(item),
                    Err(error) => findings.push(serde_json::json!({"code":"unreadable-record","id":subject.change.id,"message":error.message})),
                }
            }
            let recorded = fields
                .entry("findings")
                .or_insert_with(|| Value::Array(Vec::new()))
                .as_array_mut()
                .expect("list findings");
            recorded.extend(findings);
            let broken = recorded
                .iter()
                .filter(|n| n["code"] == "unreadable-record")
                .filter_map(|n| n["id"].as_str())
                .collect::<std::collections::BTreeSet<_>>();
            let total = items.len() + broken.len();
            serde_json::to_value(Page {
                total: Some(total as u64),
                items,
                next_cursor: None,
            })
            .map_err(model_error)
        }
        _ => unreachable!("only inspection commands project a Change"),
    }
}

fn inbox(doc: &Value) -> Result<wire::Inbox> {
    let items = doc["items"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|row| -> Result<_> {
            let id = text(row, "subject").trim_start_matches("change:");
            let ps = patch_id(id, row["ps"].as_u64().unwrap_or_default() as usize);
            let findings = row["open_findings"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|entry| {
                    FindingId(format!(
                        "{}/{}#{}",
                        id,
                        entry["ps"].as_u64().unwrap_or_default(),
                        text(entry, "id")
                    ))
                })
                .collect();
            let next = row["commands"]
                .as_object()
                .into_iter()
                .flatten()
                .filter_map(|(key, value)| {
                    Some(Next {
                        command: value.as_str()?.into(),
                        why: key.clone(),
                    })
                })
                .collect();
            Ok(wire::InboxEntry {
                kind: serde_json::from_value(row["kind"].clone())?,
                id: ChangeId(id.into()),
                short_id: string(row, "short_id"),
                title: string(row, "title"),
                patch_set: ps,
                head: CommitId(string(row, "head")),
                base: row["base"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(|s| CommitId(s.into())),
                since: seconds(&row["since"]).map(Time::from_seconds).transpose()?,
                findings,
                model: row["request_model"]
                    .as_str()
                    .or(row["author_model"].as_str())
                    .map(String::from),
                next,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let messages = doc["agent_messages"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|msg| -> Result<_> {
            Ok(wire::Message {
                id: MessageId(string(msg, "id")),
                from: string(msg, "from"),
                to: string(msg, "to"),
                at: at(&msg["at"])?,
                preview: string(msg, "preview"),
            })
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(wire::Inbox {
        actor: string(doc, "actor"),
        items,
        messages,
    })
}

pub(super) fn inbox_page(doc: &Value) -> Result<Value> {
    Ok(serde_json::to_value(inbox(doc)?)?)
}

/// Keep the subject order chosen by the resolver. Every worker reads its own
/// repository handle and shares the same immutable snapshot of the stack.
pub(super) fn status_page(
    ctx: &Ctx,
    subjects: &[Subject],
    all: bool,
) -> Result<(Value, Vec<Value>)> {
    let others;
    let peers = if all {
        subjects
    } else {
        others = versions::load_all(ctx, false)?.0;
        &others
    };
    let mut items = Vec::new();
    let selected = subjects.iter().collect::<Vec<_>>();
    let mut warnings = Vec::new();
    for (subject, result) in subjects.iter().zip(batch(ctx, &selected, peers, details)?) {
        match result {
            Ok(change) => items.push(change),
            Err(error) if all => {
                let id = &subject.change.id;
                warnings.push(serde_json::json!({"code":"unreadable-record","id":id,"message":format!("Change {id}: {}",error.message)}));
            }
            Err(error) => return Err(error),
        }
    }
    let data = serde_json::to_value(Page {
        total: Some(subjects.len() as u64),
        items,
        next_cursor: None,
    })?;
    Ok((data, warnings))
}

#[cfg(test)]
mod size_reason_tests {
    use super::*;

    #[test]
    fn preserves_bounded_walk_reasons() {
        for reason in ["limit", "no-commits", "work-head-mismatch"] {
            let row = serde_json::json!({"stats_reason": reason});
            assert_eq!(
                serde_json::to_value(projected_size(&row)).unwrap(),
                serde_json::json!({"state":"unknown", "reason":reason}),
                "{reason}"
            );
        }
    }
}
