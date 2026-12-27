//! What `stw watch --changes` reads: the saved Changes, their review chains, their claims and their phase, one read-only
//! pass per cycle. The watcher (`crate::watch::changes`) compares the result with its cursors and makes the events; this
//! file only reads. It writes nothing: no ref, no review, no claim.
//!
//! A Change is read in full (review chain, phase, attention) only when its fingerprint, made of the saved head, the record,
//! the review tip and the claim, differs from the one the watcher keeps. A Change that did not move costs its refs only.
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use gix::ObjectId;
use serde_json::Value;

use super::{
    commands::{attention, phase},
    policy::Review,
    store::{self, text},
    versions::{self, Subject},
    Issue,
};
use crate::change::store::Ctx;

/// Starts the last part of a fingerprint: the labels, comma separated. A state written before labels were watched has a
/// fingerprint without it, and an older stw only compares the whole text.
pub(crate) const LABELS_MARK: &str = "|labels:";

/// Before the labels part of a fingerprint: since when the Change is postponed, empty while it is not.
pub(crate) const POSTPONED_MARK: &str = "|postponed:";

/// At most this many Changes are observed per cycle; more are reported, never dropped silently.
pub(crate) const MAX_CHANGES: usize = 500;

/// One review action that is new since the cursor: the commit of the chain and its decoded record.
pub(crate) struct Entry {
    pub commit: String,
    pub value: Value,
}

/// The parts of a Change that need the review chain.
pub(crate) struct Heavy {
    /// The actions since the known tip, oldest first; the reason when they cannot be told.
    pub entries: Result<Vec<Entry>, String>,
    /// The phase of `stw review status`, `unknown` when the history cannot be read.
    pub phase: String,
    /// The verdict of the newest patch set, empty without a review.
    pub verdict: String,
    /// The kind of the inbox item of the watched agent for this Change.
    pub attention: Option<String>,
    pub patch_sets: usize,
}

pub(crate) struct Claim {
    pub agent: String,
    pub epoch: i64,
    pub stale: bool,
}

pub(crate) struct Observed {
    pub id: String,
    pub name: String,
    /// `open`, or the status of a closed Change (`landed`, `abandoned`).
    pub status: String,
    pub head: String,
    pub topic: String,
    pub work_item: String,
    /// The labels of an open Change, sorted.
    pub labels: Vec<String>,
    /// The reason and the start of the postponed state.
    pub postponed: Option<(String, u64)>,
    /// Who added or removed a label, where the facts name it.
    pub label_authors: BTreeMap<String, String>,
    pub review_tip: String,
    pub fingerprint: String,
    pub claim: Option<Claim>,
    /// `None` when the fingerprint is the known one (nothing to read) or the Change is closed.
    pub heavy: Option<Heavy>,
}

pub(crate) struct Observation {
    pub changes: Vec<Observed>,
    /// More than `MAX_CHANGES` Changes exist; the first ones are observed.
    pub overflow: bool,
}

/// What the watcher already knows of a Change.
pub(crate) struct Known {
    pub review_tip: String,
    pub fingerprint: String,
}

pub(crate) struct Request<'a> {
    pub dir: &'a Path,
    /// The agent whose attention is asked for (`--for`).
    pub agent: Option<&'a str>,
    /// Changes by id or id prefix (`--change`); empty means all.
    pub only: &'a [String],
    pub topic: Option<&'a str>,
    pub work_item: Option<&'a str>,
    /// The Changes the watcher knows as open; those that left the live namespace are read as closed.
    pub known_open: &'a BTreeSet<String>,
    pub known: &'a dyn Fn(&str) -> Option<Known>,
    /// The topic and the work item the watcher last saw: a Change that left the filter is still reported once.
    pub previous: &'a dyn Fn(&str) -> Option<(String, String)>,
    pub now: i64,
}

fn text_of(issue: Issue) -> String {
    issue.message
}

/// One read-only pass.
pub(crate) fn observe(request: &Request<'_>) -> Result<Observation, String> {
    let ctx = Ctx::open(request.dir).map_err(|refusal| text_of(refusal.into()))?;
    observe_with_refs(request, &ctx, |ctx| store::list_refs(ctx).map_err(text_of))
}

fn observe_with_refs(
    request: &Request<'_>,
    ctx: &Ctx,
    list_refs: impl FnOnce(&Ctx) -> Result<BTreeMap<String, ObjectId>, String>,
) -> Result<Observation, String> {
    let mut only = BTreeSet::new();
    for typed in request.only {
        only.insert(
            ctx.resolve(typed)
                .map_err(|refusal| text_of(refusal.into()))?,
        );
    }
    let subjects = versions::subjects(ctx, false).map_err(text_of)?;
    let refs = list_refs(ctx)?;
    let mut live = BTreeSet::new();
    let mut changes = Vec::new();
    let mut overflow = false;
    for subject in &subjects {
        let change = &subject.change;
        live.insert(change.id.clone());
        let topic = change.topic().unwrap_or("").to_owned();
        let work_item = change.work_item().unwrap_or_default();
        if !selected(request, &only, &change.id, &topic, &work_item) {
            continue;
        }
        if changes.len() >= MAX_CHANGES {
            overflow = true;
            continue;
        }
        // read by name: a listing can miss a ref while it is replaced, and every action would be new again
        let tip = store::tip(ctx, &change.id).map_err(text_of)?;
        let claim = claim_of(ctx, &change.id, request.now);
        let label_state = change.labels();
        let labels = label_state.labels();
        let postponed = change
            .postponed()
            .map(|state| (state.reason.to_owned(), state.since));
        let fingerprint = format!(
            "{}|{}|{}|{}{POSTPONED_MARK}{}{LABELS_MARK}{}",
            change.head,
            change.meta_oid.map(|id| id.to_string()).unwrap_or_default(),
            tip.map(|id| id.to_string()).unwrap_or_default(),
            claim
                .as_ref()
                .map(|claim| format!("{}@{}", claim.agent, claim.epoch))
                .unwrap_or_default(),
            postponed
                .as_ref()
                .map(|(_, since)| since.to_string())
                .unwrap_or_default(),
            labels.join(","),
        );
        let known = (request.known)(&change.id);
        let heavy = match &known {
            Some(known) if known.fingerprint == fingerprint => None,
            _ => Some(heavy(
                ctx,
                request,
                &subjects,
                subject,
                &refs,
                tip,
                known.as_ref().map_or("", |known| known.review_tip.as_str()),
            )),
        };
        changes.push(Observed {
            id: change.id.clone(),
            name: change.name().to_owned(),
            status: "open".to_owned(),
            head: change.head.to_string(),
            topic,
            work_item,
            postponed,
            label_authors: known
                .as_ref()
                .and_then(|known| known.fingerprint.split_once(LABELS_MARK))
                .map(|(_, before)| before.split(',').filter(|label| !label.is_empty()))
                .into_iter()
                .flatten()
                .chain(labels.iter().map(String::as_str))
                .filter_map(|label| Some((label.to_owned(), label_state.author(label)?.to_owned())))
                .collect(),
            labels,
            review_tip: tip.map(|id| id.to_string()).unwrap_or_default(),
            fingerprint,
            claim,
            heavy,
        });
    }
    for id in request.known_open.iter().filter(|id| !live.contains(*id)) {
        if !only.is_empty() && !only.contains(id) {
            continue;
        }
        let Ok(change) = ctx.load(id) else { continue };
        if !change.closed {
            continue;
        }
        changes.push(Observed {
            id: id.clone(),
            name: change.name().to_owned(),
            status: change.status().to_owned(),
            head: change.head.to_string(),
            topic: change.topic().unwrap_or("").to_owned(),
            work_item: change.work_item().unwrap_or_default(),
            postponed: None,
            labels: Vec::new(),
            label_authors: BTreeMap::new(),
            review_tip: String::new(),
            fingerprint: String::new(),
            claim: None,
            heavy: None,
        });
    }
    changes.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(Observation { changes, overflow })
}

fn selected(
    request: &Request<'_>,
    only: &BTreeSet<String>,
    id: &str,
    topic: &str,
    work_item: &str,
) -> bool {
    if !only.is_empty() && !only.contains(id) {
        return false;
    }
    let matches = |topic: &str, work_item: &str| {
        request.topic.is_none_or(|wanted| wanted == topic)
            && request.work_item.is_none_or(|wanted| wanted == work_item)
    };
    matches(topic, work_item)
        || (request.previous)(id).is_some_and(|(topic, work_item)| matches(&topic, &work_item))
}

fn claim_of(ctx: &Ctx, id: &str, now: i64) -> Option<Claim> {
    let key = crate::change::claim::claim_change_ref(id).ok()?;
    let (_, claim) = crate::change::claim::read_claim(&ctx.repo, &key).ok()??;
    Some(Claim {
        agent: claim.agent().to_owned(),
        epoch: claim.epoch(),
        stale: claim.stale_at(now),
    })
}

fn heavy(
    ctx: &Ctx,
    request: &Request<'_>,
    subjects: &[Subject],
    subject: &Subject,
    refs: &BTreeMap<String, ObjectId>,
    tip: Option<ObjectId>,
    known_tip: &str,
) -> Heavy {
    let history = store::read(&ctx.repo, &subject.change.id, tip);
    let entries = match (&history, tip) {
        (_, None) => Ok(Vec::new()),
        (Err(issue), _) => Err(issue.message.clone()),
        (Ok(history), Some(tip)) => new_entries(ctx, tip, history, known_tip),
    };
    let patch_sets = subject.versions.last().map_or(0, |version| version.number);
    let Ok(history) = history else {
        return Heavy {
            entries,
            phase: "unknown".into(),
            verdict: String::new(),
            attention: None,
            patch_sets,
        };
    };
    let Ok(review) = Review::from_subject(ctx, subject, &history) else {
        return Heavy {
            entries,
            phase: "unknown".into(),
            verdict: String::new(),
            attention: None,
            patch_sets,
        };
    };
    let view = subject.versions.last().map(|&ps| review.overview(ps));
    let phase = phase(ctx, &review)
        .map_or("unknown", |phase| phase)
        .to_owned();
    let attention = request.agent.and_then(|agent| {
        let view = view.as_ref()?;
        attention(ctx, agent, false, subjects, &review, view, refs)
            .ok()
            .flatten()
            .map(str::to_owned)
    });
    Heavy {
        entries,
        phase,
        verdict: view
            .as_ref()
            .map(|view| view.assessment.verdict.to_owned())
            .unwrap_or_default(),
        attention,
        patch_sets,
    }
}

/// The actions after `known_tip`. An empty `known_tip` is a Change the watcher has not seen: every action is new. A tip
/// that is no longer on the chain (a prune, a repair) cannot be continued from.
fn new_entries(
    ctx: &Ctx,
    tip: ObjectId,
    history: &[Value],
    known_tip: &str,
) -> Result<Vec<Entry>, String> {
    if ObjectId::from_hex(known_tip.as_bytes()).ok() == Some(tip) {
        return Ok(Vec::new());
    }
    let mut commits = store::chain(&ctx.repo, tip).map_err(text_of)?;
    commits.pop(); // the root commit holds no action
    commits.reverse();
    if commits.len() != history.len() {
        return Err("the review chain and its records differ".into());
    }
    let skip = if known_tip.is_empty() {
        0
    } else {
        commits
            .iter()
            .position(|commit| ObjectId::from_hex(known_tip.as_bytes()).ok() == Some(*commit))
            .map(|at| at + 1)
            .ok_or_else(|| "cursor-not-in-chain".to_owned())?
    };
    Ok(commits
        .iter()
        .zip(history)
        .skip(skip)
        .map(|(commit, value)| Entry {
            commit: commit.to_string(),
            value: value.clone(),
        })
        .collect())
}

/// A record field as text (for the watcher, which does not know the private store helpers).
pub(crate) fn field<'a>(entry: &'a Value, key: &str) -> &'a str {
    text(entry, key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::change::store::LIVE;
    use serde_json::json;

    #[test]
    fn a_review_tip_omitted_from_the_listing_keeps_the_watch_cursor() {
        let temp = tempfile::tempdir().unwrap();
        let repo = gix::init(temp.path()).unwrap();
        let ctx = Ctx::open(temp.path()).ok().unwrap();
        let id = "W7RX2G077QV40";
        let signer = gix::actor::Signature {
            name: "Fixture".into(),
            email: "fixture@example.test".into(),
            time: gix::date::Time::new(1, 0),
        };
        let tip = repo
            .write_object(&gix::objs::Commit {
                tree: repo.empty_tree().id,
                parents: Default::default(),
                author: signer.clone(),
                committer: signer,
                encoding: None,
                message: "review tip fixture".into(),
                extra_headers: Vec::new(),
            })
            .unwrap()
            .detach();
        let meta = ctx
            .write_record(&json!({"schema": 1, "id": id, "facts": []}))
            .ok()
            .unwrap();
        ctx.update_refs(&[
            (format!("{LIVE}{id}/head"), None, Some(tip)),
            (format!("{LIVE}{id}/meta"), None, Some(meta)),
            (store::ref_name(id), None, Some(tip)),
        ])
        .ok()
        .unwrap();

        let request = Request {
            dir: temp.path(),
            agent: None,
            only: &[],
            topic: None,
            work_item: None,
            known_open: &BTreeSet::new(),
            known: &|_| None,
            previous: &|_| None,
            now: 1,
        };
        let listed = store::list_refs(&ctx).ok().unwrap();
        let first = observe_with_refs(&request, &ctx, |_| Ok(listed)).unwrap();
        assert_eq!(first.changes.len(), 1);
        let cursor = &first.changes[0];
        let known = |_: &str| {
            Some(Known {
                review_tip: cursor.review_tip.clone(),
                fingerprint: cursor.fingerprint.clone(),
            })
        };
        let missing = observe_with_refs(
            &Request {
                known: &known,
                ..request
            },
            &ctx,
            |_| Ok(BTreeMap::new()),
        )
        .unwrap();
        assert_eq!(missing.changes.len(), 1);
        assert_eq!(missing.changes[0].review_tip, tip.to_string());
        assert_eq!(missing.changes[0].fingerprint, cursor.fingerprint);
        assert!(missing.changes[0].heavy.is_none());
    }
}
