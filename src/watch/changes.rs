//! `stw watch --changes`: the events of the local Changes (spec 9c). The Changes, their review chains and their claims are
//! read by `change::local_review::watch` (read-only); this file keeps one cursor per Change in the watch state, turns what
//! is new since the cursor into events and runs the cycle. The events use the one event layer of `stw watch`: the journal,
//! `state.json`, the lock, the heartbeat, the strict JSON line and `--human`. Nothing is written but that state directory.
//!
//! The cursor of a Change is advanced by `State::apply` from the event itself (`apply_change`), so the replay after a
//! crash reaches the same cursor as the live cycle. What is no event (the fingerprint, the attention) is written directly.
use super::stop::Stop;
use std::collections::BTreeSet;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use super::command::{Pace, EXIT_TIMEOUT};
use super::event::{event_id, format_utc, ChangeEvent, Details, Event, Kind};
use super::state::State;
use super::{Core, Output, WatchError};
use crate::change::local_review::watch::{
    self as source, Entry, Observed, Request, LABELS_MARK, POSTPONED_MARK,
};

/// `--interval` of `--changes` when the flag is omitted, and its lower bound.
pub const DEFAULT_INTERVAL_SECS: u64 = 2;
pub const MIN_INTERVAL_SECS: u64 = 1;
/// Longest text of a field taken from the data, in characters.
const MAX_TEXT: usize = 200;

/// What the watcher accepted of one Change.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ChangeCursor {
    /// The last review action reported (a commit of `refs/stw/review/<id>/meta`); empty before the first one.
    pub review_tip: String,
    /// Saved head, record, review tip and claim of the last full read; what did not move is not read again.
    pub fingerprint: String,
    pub head: String,
    pub phase: String,
    pub verdict: String,
    pub topic: String,
    pub work_item: String,
    /// `open`, `landed` or `abandoned`.
    pub status: String,
    /// `AGENT@EPOCH` of the claim, empty without one.
    pub claim: String,
    pub claim_stale: bool,
    /// The inbox kind of the `--for` agent, empty without one.
    pub attention: String,
    pub patch_sets: u64,
}

/// What the local Change or Task poll is asked to watch.
#[derive(Clone)]
pub struct Config {
    /// A directory of the repository (the Changes are read there).
    pub repo: PathBuf,
    pub tasks: bool,
    pub workspace: bool,
    pub agent: Option<String>,
    pub only: Vec<String>,
    pub topic: Option<String>,
    pub work_item: Option<String>,
}

/// One `--until-event` entry of `--changes`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Until {
    /// An event kind, optionally of one Change (id or prefix); `landed:ID` and `abandoned:ID` also match the state.
    Kind(Kind, Option<String>),
    /// `clear:ID`: the newest patch set has a CLEAR (the state counts, not only an event).
    Clear(String),
    /// `findings:ID`: the newest patch set has findings.
    Findings(String),
    /// `phase:ID=PHASE`.
    Phase(String, String),
}

fn change_id(text: &str, entry: &str) -> Result<String, String> {
    crate::change::meta::normalize_id(text)
        .ok_or_else(|| format!("--until-event {entry:?}: {text:?} is no Change id or prefix"))
}

/// Reads one `--until-event` entry of `--changes`: `KIND`, `KIND:ID`, `clear:ID`, `findings:ID` or `phase:ID=PHASE`.
pub fn parse_until(entry: &str) -> Result<Until, String> {
    let (head, rest) = match entry.split_once(':') {
        Some((head, rest)) => (head, Some(rest)),
        None => (entry, None),
    };
    match (head, rest) {
        ("clear", Some(id)) => Ok(Until::Clear(change_id(id, entry)?)),
        ("findings", Some(id)) => Ok(Until::Findings(change_id(id, entry)?)),
        ("phase", Some(rest)) => {
            let (id, phase) = rest
                .split_once('=')
                .filter(|(_, p)| !p.is_empty())
                .ok_or_else(|| format!("--until-event {entry:?}: use phase:ID=PHASE"))?;
            Ok(Until::Phase(change_id(id, entry)?, phase.to_owned()))
        }
        (name, id) => {
            let kind = Kind::parse(name)
                .filter(|kind| kind.is_change())
                .ok_or_else(|| {
                    format!("--until-event {entry:?}: not an event kind of --changes, nor clear:ID, findings:ID or phase:ID=PHASE")
                })?;
            let id = id.map(|id| change_id(id, entry)).transpose()?;
            Ok(Until::Kind(kind, id))
        }
    }
}

/// Whether `change` is the Change that the typed `id` names: a typed id that is the id of a Change in the state
/// names that Change alone (D-30), anything else is a prefix.
fn names(state: &State, change: &str, id: &str) -> bool {
    if state.changes.contains_key(id) {
        change == id
    } else {
        change.starts_with(id)
    }
}

impl Until {
    /// Whether an event printed in this cycle, or the state the cycle left, ends the wait.
    fn met(&self, events: &[Event], state: &State) -> bool {
        let states = || state.changes.iter();
        match self {
            Until::Kind(kind, id) => {
                let state_hit = match (kind, id) {
                    (Kind::Landed, Some(id)) => {
                        states().any(|(c, cur)| names(state, c, id) && cur.status == "landed")
                    }
                    (Kind::Abandoned, Some(id)) => {
                        states().any(|(c, cur)| names(state, c, id) && cur.status == "abandoned")
                    }
                    _ => false,
                };
                state_hit
                    || events.iter().any(|ev| {
                        ev.kind() == *kind
                            && id.as_ref().is_none_or(|id| match &ev.details {
                                Details::Change(d)
                                    if *kind == Kind::MessagePosted
                                        && d.detail.get("task").is_some() =>
                                {
                                    d.detail["task"] == *id
                                }
                                Details::Change(d) => names(state, &d.change, id),
                                Details::Task(d) => d.task == *id,
                                _ => false,
                            })
                    })
            }
            Until::Clear(id) => states().any(|(c, cur)| {
                names(state, c, id)
                    && cur.status == "open"
                    && matches!(cur.verdict.as_str(), "clear" | "clear-carried")
            }),
            Until::Findings(id) => states().any(|(c, cur)| {
                names(state, c, id)
                    && cur.status == "open"
                    && (cur.verdict == "findings" || cur.phase == "changes-requested")
            }),
            Until::Phase(id, phase) => {
                states().any(|(c, cur)| names(state, c, id) && &cur.phase == phase)
            }
        }
    }
}

/// How long and how often `--changes` runs.
pub struct Limits {
    pub baseline: bool,
    pub once: bool,
    pub interval_secs: u64,
    pub max_idle_secs: u64,
    pub until: Vec<Until>,
    pub timeout_secs: u64,
}

/// A text from the data: control, ANSI, invisible and direction characters escaped, at most `MAX_TEXT` characters.
pub(super) fn clean(text: &str) -> String {
    crate::tidy_similarity::mask_bytes(text.as_bytes(), MAX_TEXT)
}

fn str_of<'a>(entry: &'a Value, key: &str) -> &'a str {
    source::field(entry, key)
}

struct Builder {
    time: String,
    now: i64,
}

impl Builder {
    #[allow(clippy::too_many_arguments)]
    fn event(
        &self,
        kind: Kind,
        key: &str,
        change: &str,
        head: &str,
        actor: &str,
        phase: &str,
        detail: Value,
    ) -> Event {
        Event::new(
            event_id(None, None, kind, &format!("{change}:{key}")),
            self.time.clone(),
            None,
            None,
            Details::Change(ChangeEvent {
                kind,
                change: change.to_owned(),
                head: head.to_owned(),
                actor: clean(actor),
                phase: phase.to_owned(),
                detail,
            }),
        )
    }
}

impl ChangeCursor {
    fn of(observed: &Observed, attention: &str) -> ChangeCursor {
        let heavy = observed.heavy.as_ref();
        ChangeCursor {
            review_tip: observed.review_tip.clone(),
            fingerprint: observed.fingerprint.clone(),
            head: observed.head.clone(),
            phase: heavy.map(|h| h.phase.clone()).unwrap_or_default(),
            verdict: heavy.map(|h| h.verdict.clone()).unwrap_or_default(),
            topic: clean(&observed.topic),
            work_item: clean(&observed.work_item),
            status: observed.status.clone(),
            claim: claim_id(observed),
            claim_stale: observed.claim.as_ref().is_some_and(|c| c.stale),
            attention: attention.to_owned(),
            patch_sets: heavy.map_or(0, |h| h.patch_sets as u64),
        }
    }
}

fn claim_id(observed: &Observed) -> String {
    observed
        .claim
        .as_ref()
        .map(|claim| format!("{}@{}", claim.agent, claim.epoch))
        .unwrap_or_default()
}

/// Since when a fingerprint says postponed; `None` for one written before that was watched.
fn postponed_in(fingerprint: &str) -> Option<&str> {
    let (_, rest) = fingerprint.split_once(POSTPONED_MARK)?;
    rest.split(LABELS_MARK).next()
}

/// The same fingerprint with another postponed part.
fn with_postponed(fingerprint: &str, since: &str) -> String {
    let Some((head, rest)) = fingerprint.split_once(POSTPONED_MARK) else {
        return fingerprint.to_owned();
    };
    let labels = rest.find(LABELS_MARK).map_or("", |at| &rest[at..]);
    format!("{head}{POSTPONED_MARK}{since}{labels}")
}

/// The labels a fingerprint holds; `None` for one written before labels were watched.
fn labels_in(fingerprint: &str) -> Option<BTreeSet<&str>> {
    let (_, labels) = fingerprint.split_once(LABELS_MARK)?;
    Some(
        labels
            .split(',')
            .filter(|label| !label.is_empty())
            .collect(),
    )
}

/// The detail and the actor of `labels-changed`, `None` when the set is the same. The actor is the one agent that every
/// added and removed label names, else empty.
fn label_change(before: &BTreeSet<&str>, observed: &Observed) -> Option<(Value, String)> {
    let now: BTreeSet<&str> = observed.labels.iter().map(String::as_str).collect();
    if now == *before {
        return None;
    }
    let added: Vec<&str> = now.difference(before).copied().collect();
    let removed: Vec<&str> = before.difference(&now).copied().collect();
    let authors: BTreeSet<Option<&String>> = added
        .iter()
        .chain(&removed)
        .map(|label| observed.label_authors.get(*label))
        .collect();
    let actor = match authors.iter().next() {
        Some(Some(agent)) if authors.len() == 1 => (*agent).clone(),
        _ => String::new(),
    };
    let shown = |labels: &mut dyn Iterator<Item = &str>| labels.map(clean).collect::<Vec<_>>();
    Some((
        json!({"old": shown(&mut before.iter().copied()), "new": shown(&mut now.iter().copied()),
            "added": shown(&mut added.iter().copied()), "removed": shown(&mut removed.iter().copied())}),
        actor,
    ))
}

fn text_field(detail: &Value, key: &str) -> String {
    detail[key].as_str().unwrap_or("").to_owned()
}

impl State {
    /// The transition of a `--changes` event: the cursor of its Change. Setting, never adding up: a second application of
    /// the same event (the live cycle, the commit, the replay) changes nothing.
    pub(super) fn apply_change(&mut self, event: &ChangeEvent) {
        let detail = &event.detail;
        if event.kind == Kind::Snapshot {
            for item in detail["changes"].as_array().into_iter().flatten() {
                let (Some(id), Ok(cursor)) = (
                    item["id"].as_str(),
                    serde_json::from_value::<ChangeCursor>(item["cursor"].clone()),
                ) else {
                    continue;
                };
                self.changes.insert(id.to_owned(), cursor);
            }
            let messages = detail["messages"].as_array().into_iter().flatten();
            self.messages
                .extend(messages.filter_map(Value::as_str).map(str::to_owned));
            self.changes_baselined = true;
            return;
        }
        // a message is no action of a Change: it moves no cursor, also when it names one
        if event.kind == Kind::MessagePosted {
            self.messages.insert(text_field(detail, "message"));
            return;
        }
        if event.kind == Kind::Unreadable && event.change.is_empty() {
            self.changes_overflow = detail["overflow"] == true;
            return;
        }
        if event.change.is_empty() {
            return;
        }
        let cursor = self.changes.entry(event.change.clone()).or_default();
        let entry = text_field(detail, "entry");
        if !entry.is_empty() {
            cursor.review_tip = entry;
        }
        match event.kind {
            Kind::ChangeStarted => {
                cursor.head = event.head.clone();
                cursor.phase = event.phase.clone();
                cursor.verdict = text_field(detail, "verdict");
                cursor.topic = text_field(detail, "topic");
                cursor.work_item = text_field(detail, "work_item");
                cursor.status = "open".into();
                cursor.review_tip = String::new();
            }
            Kind::NewPatchSet => cursor.head = event.head.clone(),
            Kind::PhaseChanged => {
                cursor.phase = event.phase.clone();
                cursor.verdict = text_field(detail, "verdict");
            }
            Kind::TopicChanged => cursor.topic = text_field(detail, "new"),
            Kind::WorkItemChanged => cursor.work_item = text_field(detail, "new"),
            Kind::PostponedChanged => {
                let since = detail["since"].as_u64().map(|at| at.to_string());
                cursor.fingerprint =
                    with_postponed(&cursor.fingerprint, since.as_deref().unwrap_or(""));
            }
            Kind::LabelsChanged => {
                if let Some((rest, _)) = cursor.fingerprint.split_once(LABELS_MARK) {
                    let new: Vec<&str> = detail["new"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .collect();
                    cursor.fingerprint = format!("{rest}{LABELS_MARK}{}", new.join(","));
                }
            }
            Kind::Landed | Kind::Abandoned if detail["scope"] == "change" => {
                cursor.status = text_field(detail, "status");
            }
            Kind::Reopened if detail["scope"] == "change" => cursor.status = "open".into(),
            Kind::ClaimTaken => {
                cursor.claim = text_field(detail, "claim");
                cursor.claim_stale = false;
            }
            Kind::ClaimReleased => {
                cursor.claim = String::new();
                cursor.claim_stale = false;
            }
            Kind::ClaimStale => cursor.claim_stale = true,
            _ => {}
        }
    }
}

/// The text of a `--changes` event for `--human`. The strings of a detail are escaped where the event is built, so they
/// are not escaped again here; only a control or invisible character that is still raw is masked.
pub(super) fn summary(d: &ChangeEvent) -> String {
    let mut parts = Vec::new();
    if !d.actor.is_empty() {
        parts.push(format!("by {}", d.actor));
    }
    if !d.phase.is_empty() {
        parts.push(format!("phase={}", d.phase));
    }
    if let Some(fields) = d.detail.as_object() {
        for (key, value) in fields {
            if matches!(key.as_str(), "entry" | "changes" | "claim" | "messages") {
                continue;
            }
            let text = match value {
                Value::String(text) => text.clone(),
                Value::Null => continue,
                other => other.to_string(),
            };
            parts.push(format!("{key}={}", crate::change::display_text(&text)));
        }
    }
    parts.join(" ")
}

pub(super) fn task_cycle(
    cursor: &mut Option<super::tasks::Cursor>,
    messages: &mut BTreeSet<String>,
    config: &Config,
    now: i64,
) -> Result<Vec<Event>, String> {
    let build = Builder {
        time: format_utc(now),
        now,
    };
    let news = message_news(&build, config, messages, None)?;
    let first = cursor.is_none();
    let mut events = super::tasks::cycle(cursor, config, now)?;
    let mut seen = news.other;
    if first && config.agent.is_none() {
        seen.extend(news.shown_ids);
    } else {
        events.extend(news.shown);
    }
    if let Some(Event {
        details: Details::Task(snapshot),
        ..
    }) = events.first_mut().filter(|_| first)
    {
        snapshot.messages.clone_from(&seen);
    }
    messages.extend(seen);
    for event in &events {
        if let Details::Change(details) = &event.details {
            messages.insert(text_field(&details.detail, "message"));
        }
    }
    Ok(events)
}

/// One cycle: observe, compare with the cursors, apply and return the events to print.
fn cycle(core: &mut Core, config: &Config, now: i64) -> Result<Vec<Event>, String> {
    if config.tasks {
        return task_cycle(
            &mut core.state.task_cursor,
            &mut core.state.messages,
            config,
            now,
        );
    }
    let known_open: BTreeSet<String> = core
        .state
        .changes
        .iter()
        .filter(|(_, cursor)| cursor.status == "open")
        .map(|(id, _)| id.clone())
        .collect();
    let observation = {
        let changes = &core.state.changes;
        let known = |id: &str| {
            changes.get(id).map(|cursor| source::Known {
                review_tip: cursor.review_tip.clone(),
                fingerprint: cursor.fingerprint.clone(),
            })
        };
        let previous = |id: &str| {
            changes.get(id).map(|cursor| {
                (
                    cursor.topic.clone(),
                    crate::change::meta::canonical_work_item(&cursor.work_item),
                )
            })
        };
        source::observe(&Request {
            dir: &config.repo,
            agent: config.agent.as_deref(),
            only: &config.only,
            topic: config.topic.as_deref(),
            work_item: config.work_item.as_deref(),
            known_open: &known_open,
            known: &known,
            previous: &previous,
            now,
        })?
    };
    let build = Builder {
        time: format_utc(now),
        now,
    };
    let mut events = Vec::new();
    let messages = message_news(&build, config, &core.state.messages, Some(&observation))?;
    if !core.state.changes_baselined {
        let items: Vec<Value> = observation
            .changes
            .iter()
            .map(|o| {
                let attention = o
                    .heavy
                    .as_ref()
                    .and_then(|h| h.attention.clone())
                    .unwrap_or_default();
                json!({"id": o.id, "name": clean(&o.name),
                    "cursor": ChangeCursor::of(o, &attention)})
            })
            .collect();
        let count = items.len();
        // what is there is the baseline; with `--for`, the unread messages of the agent are reported all the same
        let reported = if config.agent.is_some() {
            messages.shown
        } else {
            Vec::new()
        };
        let mut seen = messages.other;
        if config.agent.is_none() {
            seen.extend(messages.shown_ids);
        }
        let mut detail = json!({"count": count, "changes": items});
        if !seen.is_empty() {
            detail["messages"] = json!(seen);
        }
        let event = build.event(Kind::Snapshot, &format!("s{now}"), "", "", "", "", detail);
        core.state.apply(&event);
        core.state.changes_overflow = observation.overflow;
        for event in &reported {
            core.state.apply(event);
        }
        return Ok(std::iter::once(event).chain(reported).collect());
    }
    if observation.overflow != core.state.changes_overflow {
        if observation.overflow {
            let event = build.event(
                Kind::Unreadable,
                &format!("overflow:{now}"),
                "",
                "",
                "",
                "",
                json!({"reason": format!("more than {} Changes; the first ones are watched", source::MAX_CHANGES),
                    "overflow": true}),
            );
            core.state.apply(&event);
            events.push(event);
        } else {
            core.state.changes_overflow = false;
        }
    }
    for observed in &observation.changes {
        let old = core.state.changes.get(&observed.id).cloned();
        let produced = change_events(&build, config, observed, old.as_ref());
        for event in &produced.events {
            core.state.apply(event);
        }
        let cursor = core.state.changes.entry(observed.id.clone()).or_default();
        if observed.heavy.is_some() || old.is_none() {
            cursor.fingerprint = observed.fingerprint.clone();
            if let Some(heavy) = &observed.heavy {
                cursor.attention = heavy.attention.clone().unwrap_or_default();
                cursor.patch_sets = heavy.patch_sets as u64;
                if heavy.entries.is_ok() {
                    cursor.review_tip = observed.review_tip.clone();
                }
            }
        }
        events.extend(produced.shown);
    }
    // a message that this watcher does not report is seen all the same, so it is read once only
    core.state.messages.extend(messages.other);
    for event in &messages.shown {
        core.state.apply(event);
    }
    events.extend(messages.shown);
    Ok(events)
}

/// The messages that are new since the last cycle: the events of those to report, and the ids of the others.
struct MessageNews {
    shown: Vec<Event>,
    shown_ids: Vec<String>,
    other: Vec<String>,
}

/// `--for` and `--change` select in `watch_messages`; with `--topic` or `--wi` a message must name an observed Change.
fn message_news(
    build: &Builder,
    config: &Config,
    known: &BTreeSet<String>,
    observation: Option<&source::Observation>,
) -> Result<MessageNews, String> {
    let agent = config.agent.as_deref();
    let filtered = config.topic.is_some() || config.work_item.is_some();
    let mut news = MessageNews {
        shown: Vec::new(),
        shown_ids: Vec::new(),
        other: Vec::new(),
    };
    for message in
        crate::change::watch_messages(&config.repo, known, agent, &config.only, config.tasks)?
    {
        let change = message.change.unwrap_or_default();
        let selected =
            !filtered || observation.is_some_and(|obs| obs.changes.iter().any(|o| o.id == change));
        if !(message.wanted && selected) {
            news.other.push(message.id);
            continue;
        }
        let mut detail = json!({"message": message.id, "to": clean(&message.to),
            "reply_to": message.reply_to.unwrap_or_default(), "text": clean(&message.text)});
        if config.tasks {
            detail["task"] = json!(message.task);
        }
        if agent.is_some() {
            detail["attention"] = json!("message");
        }
        news.shown.push(build.event(
            Kind::MessagePosted,
            &message.id,
            &change,
            "",
            &message.from,
            "",
            detail,
        ));
        news.shown_ids.push(message.id);
    }
    Ok(news)
}

struct Produced {
    /// Every event of the Change in this cycle: all of them move the cursor.
    events: Vec<Event>,
    /// The events to print: with `--for`, only those that put the Change before the agent.
    shown: Vec<Event>,
}

fn change_events(
    build: &Builder,
    config: &Config,
    observed: &Observed,
    old: Option<&ChangeCursor>,
) -> Produced {
    let id = observed.id.as_str();
    let head = observed.head.as_str();
    let heavy = observed.heavy.as_ref();
    let phase = heavy
        .map(|h| h.phase.as_str())
        .or(old.map(|c| c.phase.as_str()))
        .unwrap_or("");
    let verdict = heavy
        .map(|h| h.verdict.clone())
        .or(old.map(|c| c.verdict.clone()))
        .unwrap_or_default();
    let mut events: Vec<Event> = Vec::new();
    let mut attention_events = 0;
    let mut claim_stale_events = 0;
    let secs = build.now;
    let synthetic;
    let old = match old {
        Some(old) => old,
        None => {
            events.push(build.event(
                Kind::ChangeStarted,
                head,
                id,
                head,
                "",
                phase,
                json!({"name": clean(&observed.name), "topic": clean(&observed.topic),
                    "work_item": clean(&observed.work_item), "verdict": verdict}),
            ));
            // The Change is new: its review actions are all new, and what it is now is what it started as.
            synthetic = ChangeCursor {
                review_tip: String::new(),
                claim: String::new(),
                claim_stale: false,
                ..ChangeCursor::of(observed, "")
            };
            &synthetic
        }
    };
    if observed.status != "open" {
        if old.status == "open" {
            let kind = if observed.status == "landed" {
                Kind::Landed
            } else {
                Kind::Abandoned
            };
            events.push(build.event(
                kind,
                &format!("{head}:{}", observed.status),
                id,
                head,
                "",
                &observed.status,
                json!({"scope": "change", "status": observed.status}),
            ));
        }
        return finish_events(
            config,
            observed,
            Some(old),
            events,
            attention_events,
            claim_stale_events,
        );
    }
    if old.status != "open" {
        events.push(build.event(
            Kind::Reopened,
            &format!("{head}:{secs}"),
            id,
            head,
            "",
            phase,
            json!({"scope": "change", "status": "open", "was": old.status}),
        ));
    }
    let name_topic = clean(&observed.topic);
    if name_topic != old.topic {
        events.push(build.event(
            Kind::TopicChanged,
            &format!("{secs}"),
            id,
            head,
            "",
            phase,
            json!({"old": old.topic, "new": name_topic}),
        ));
    }
    let work_item = clean(&observed.work_item);
    let old_work_item = crate::change::meta::canonical_work_item(&old.work_item);
    if work_item != old_work_item {
        events.push(build.event(
            Kind::WorkItemChanged,
            &format!("{secs}"),
            id,
            head,
            "",
            phase,
            json!({"old": old_work_item, "new": work_item}),
        ));
    }
    let since = observed
        .postponed
        .as_ref()
        .map(|(_, since)| since.to_string());
    if postponed_in(&old.fingerprint).is_some_and(|before| before != since.as_deref().unwrap_or(""))
    {
        let state = observed.postponed.as_ref();
        events.push(build.event(
            Kind::PostponedChanged,
            &format!("{secs}"),
            id,
            head,
            "",
            phase,
            json!({"postponed": state.is_some(),
                "reason": state.map(|(reason, _)| clean(reason)),
                "since": state.map(|(_, since)| *since)}),
        ));
    }
    if let Some((detail, actor)) =
        labels_in(&old.fingerprint).and_then(|before| label_change(&before, observed))
    {
        events.push(build.event(
            Kind::LabelsChanged,
            &format!("{secs}"),
            id,
            head,
            &actor,
            phase,
            detail,
        ));
    }
    if head != old.head {
        events.push(build.event(
            Kind::NewPatchSet,
            head,
            id,
            head,
            "",
            phase,
            json!({"old": old.head, "new": head,
                "patch_set": heavy.map_or(0, |h| h.patch_sets)}),
        ));
    }
    if let Some(heavy) = heavy {
        match &heavy.entries {
            Ok(entries) => {
                for entry in entries {
                    events.push(entry_event(
                        build,
                        id,
                        phase,
                        &heavy.verdict,
                        observed,
                        entry,
                    ));
                }
            }
            Err(reason) => events.push(build.event(
                Kind::Unreadable,
                &format!("{}:{secs}", observed.review_tip),
                id,
                head,
                "",
                phase,
                json!({"reason": clean(reason), "entry": observed.review_tip}),
            )),
        }
        attention_events = events.len();
        if heavy.phase != old.phase {
            events.push(build.event(
                Kind::PhaseChanged,
                &format!("{secs}:{}", heavy.phase),
                id,
                head,
                "",
                &heavy.phase,
                json!({"old": old.phase, "new": heavy.phase, "verdict": heavy.verdict}),
            ));
            attention_events = events.len();
        }
    }
    let claim = claim_id(observed);
    if claim != old.claim {
        if !old.claim.is_empty() && observed.claim.is_none() {
            events.push(build.event(
                Kind::ClaimReleased,
                &format!("{}:{secs}", old.claim),
                id,
                head,
                claim_agent(&old.claim),
                phase,
                json!({"actor": claim_agent(&old.claim), "agent": claim_agent(&old.claim), "claim": ""}),
            ));
        }
        if let Some(taken) = &observed.claim {
            events.push(build.event(
                Kind::ClaimTaken,
                &claim,
                id,
                head,
                &taken.agent,
                phase,
                json!({"actor": clean(&taken.agent), "agent": clean(&taken.agent), "epoch": taken.epoch, "claim": claim}),
            ));
        }
    }
    if let Some(taken) = observed
        .claim
        .as_ref()
        .filter(|c| c.stale && !old.claim_stale)
    {
        claim_stale_events = 1;
        events.push(build.event(
            Kind::ClaimStale,
            &claim,
            id,
            head,
            &taken.agent,
            phase,
            json!({"actor": clean(&taken.agent), "agent": clean(&taken.agent), "epoch": taken.epoch}),
        ));
    }
    finish_events(
        config,
        observed,
        Some(old),
        events,
        attention_events,
        claim_stale_events,
    )
}

fn claim_agent(claim: &str) -> &str {
    claim.rsplit_once('@').map_or(claim, |(agent, _)| agent)
}

/// The events to print. Without `--for` all of them. With `--for AGENT` those of a Change whose inbox kind for the agent
/// is new since the cursor (the review events and the phase change), and `claim-stale` of the agent's own claim.
fn finish_events(
    config: &Config,
    observed: &Observed,
    old: Option<&ChangeCursor>,
    events: Vec<Event>,
    attention_events: usize,
    stale_events: usize,
) -> Produced {
    let Some(agent) = config.agent.as_deref() else {
        return Produced {
            shown: events.clone(),
            events,
        };
    };
    let attention = observed
        .heavy
        .as_ref()
        .and_then(|heavy| heavy.attention.clone());
    let before = old.map_or("", |cursor| cursor.attention.as_str());
    let mut shown = Vec::new();
    for (index, mut event) in events.iter().cloned().enumerate() {
        let own_stale = event.kind() == Kind::ClaimStale
            && stale_events > 0
            && observed
                .claim
                .as_ref()
                .is_some_and(|claim| claim.agent == agent);
        let attended =
            index < attention_events && attention.as_deref().is_some_and(|kind| kind != before);
        if !(own_stale || attended) {
            continue;
        }
        if let (Details::Change(details), Some(kind)) = (&mut event.details, &attention) {
            if attended {
                if let Some(fields) = details.detail.as_object_mut() {
                    fields.insert("attention".into(), json!(kind));
                }
            }
        }
        shown.push(event);
    }
    Produced { events, shown }
}

fn entry_event(
    build: &Builder,
    id: &str,
    phase: &str,
    verdict: &str,
    observed: &Observed,
    entry: &Entry,
) -> Event {
    let value = &entry.value;
    let head = str_of(value, "head");
    let ps = value["ps"].as_u64().unwrap_or(0);
    let actor = str_of(value, "author");
    let mut detail = Map::new();
    detail.insert("entry".into(), json!(entry.commit));
    detail.insert("patch_set".into(), json!(ps));
    if let Some(model) = value["model"].as_str() {
        detail.insert("model".into(), json!(clean(model)));
    }
    let kind = match str_of(value, "kind") {
        "request" => {
            detail.insert("wip".into(), json!(str_of(value, "state") == "wip"));
            detail.insert(
                "reviewers".into(),
                json!(value["reviewers"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(clean)
                    .collect::<Vec<_>>()),
            );
            Kind::ReviewRequested
        }
        kind @ ("review" | "vote" | "carry") => {
            detail.insert("action".into(), json!(kind));
            detail.insert("votes".into(), value["votes"].clone());
            if head == observed.head {
                detail.insert("verdict".into(), json!(verdict));
            }
            if kind == "carry" {
                detail.insert("from".into(), json!(clean(str_of(value, "from"))));
                Kind::Carried
            } else {
                Kind::VotePosted
            }
        }
        "comment" => {
            for key in ["id", "parent", "severity"] {
                detail.insert(key.into(), json!(clean(str_of(value, key))));
            }
            detail.insert("file".into(), json!(clean(str_of(value, "file"))));
            detail.insert("line".into(), value["line"].clone());
            detail.insert("text".into(), json!(clean(str_of(value, "text"))));
            Kind::FindingOpened
        }
        "resolve" => {
            detail.insert("target".into(), json!(clean(str_of(value, "target"))));
            detail.insert("state".into(), json!(clean(str_of(value, "state"))));
            detail.insert("by_head".into(), json!(clean(str_of(value, "by_head"))));
            Kind::FindingResolved
        }
        _ => {
            detail.insert("scope".into(), json!("review"));
            if str_of(value, "state") == "abandoned" {
                Kind::Abandoned
            } else {
                Kind::Reopened
            }
        }
    };
    build.event(
        kind,
        &entry.commit,
        id,
        head,
        actor,
        phase,
        Value::Object(detail),
    )
}

// A pending line belongs to the selection at the time it was appended.
// Check the recovered cursors before Core can print or acknowledge it.
fn check_selection(state: &State, config: &Config) -> Result<(), WatchError> {
    let mismatch = |reason: &str| {
        WatchError::Io(format!(
            "this state directory {reason}; use a different --state-dir"
        ))
    };
    if config.tasks && state.changes_baselined {
        return Err(mismatch("already watches Changes"));
    }
    if (!config.tasks || config.workspace) && state.task_cursor.is_some() {
        return Err(mismatch("already watches a single Task repository"));
    }
    if !config.workspace && !state.task_repos.is_empty() {
        return Err(mismatch("already watches a workspace"));
    }
    if state
        .task_cursor
        .iter()
        .chain(
            state
                .task_repos
                .values()
                .filter_map(|progress| progress.cursor.as_ref()),
        )
        .any(|cursor| cursor.selection != config.only || cursor.agent != config.agent)
    {
        return Err(mismatch("belongs to another Task selection"));
    }
    Ok(())
}

/// The run of `--changes`: `--once` is one cycle, `--stream` repeats until a signal or `--max-idle`, `--until-event` until
/// an entry is met (exit 0) or `--timeout` passes (exit 4). The lock of the state directory is held for the whole run.
pub fn run(
    dir: &std::path::Path,
    config: &Config,
    limits: &Limits,
    out: &mut dyn Output,
    pace: &mut dyn Pace,
) -> Result<u8, WatchError> {
    let (mut core, report) = Core::open_checked(dir, limits.baseline, out, |state| {
        if limits.baseline && state.applied_seq == state.printed_seq {
            return Ok(());
        }
        check_selection(state, config)
    })?;
    if core.baseline {
        // Unlike a poll of current values, the Task journal records the
        // exact cursor, including how far an interrupted commit got.
        if limits.baseline {
            core.state.task_cursor = None;
            core.state.task_repos.clear();
        }
        core.state.changes.clear();
        core.state.changes_baselined = false;
        core.state.changes_overflow = false;
        // A lost state file replays Task cursors and the corresponding
        // inbox boundary together. Only an explicit baseline resets both.
        if !config.tasks || limits.baseline {
            core.state.messages.clear();
        }
        core.baseline = false;
    }
    if config.tasks && core.tail() == 0 {
        // Persist the initial acknowledgement boundary before the first
        // append. Otherwise a failed first print looks like a lost state
        // file, whose recovery deliberately baselines the journal silently.
        super::statedir::save_state(dir, &core.state)?;
    }
    // Core::open reprints unacknowledged lines before the first poll. A
    // transient event can be present only there, even within a partial step.
    let replay_hit = if config.tasks && report.reprinted > 0 && !limits.until.is_empty() {
        let replay = core.journal.after(core.tail() - report.reprinted)?;
        limits
            .until
            .iter()
            .any(|entry| entry.met(&replay, &core.state))
    } else {
        false
    };
    let started = pace.now_secs();
    let mut last_event = started;
    loop {
        let now = pace.now_secs();
        if limits.timeout_secs > 0 {
            let elapsed = u64::try_from(now.saturating_sub(started)).unwrap_or(u64::MAX);
            if elapsed >= limits.timeout_secs {
                core.close();
                out.stopped(Stop::Timeout);
                return Ok(EXIT_TIMEOUT);
            }
        }
        let mut workspace_met = false;
        let result = if config.workspace {
            super::task_workspace::cycle(&mut core.state, config, now, &limits.until).map(
                |(events, met)| {
                    workspace_met = met;
                    events
                },
            )
        } else {
            cycle(&mut core, config, now)
        };
        let events = match result {
            Ok(events) => events,
            Err(message) => {
                core.close();
                return Err(WatchError::Io(message));
            }
        };
        let written = match core.commit(&events, out) {
            Ok(written) => written,
            Err(err) => {
                core.close();
                return Err(err);
            }
        };
        if let Err(err) = core.heartbeat(now, if limits.once { "once" } else { "stream" }) {
            core.close();
            return Err(err);
        }
        if written
            .iter()
            .any(|ev| !matches!(ev.kind(), Kind::Snapshot | Kind::TaskSnapshot))
        {
            last_event = now;
        }
        let matched = replay_hit
            || limits
                .until
                .iter()
                .any(|entry| entry.met(&written, &core.state));
        let present = if config.workspace {
            workspace_met
        } else if config.tasks && !matched && !limits.until.is_empty() {
            let cursor = core
                .state
                .task_cursor
                .as_ref()
                .expect("a successful Task cycle sets its cursor");
            super::tasks::already_met(config, cursor, &limits.until).map_err(WatchError::Io)?
        } else {
            false
        };
        if matched || present {
            core.close();
            out.stopped(Stop::Until);
            return Ok(0);
        }
        if limits.once {
            core.close();
            return Ok(0);
        }
        let mut wait = limits.interval_secs;
        if limits.max_idle_secs > 0 {
            let idle = u64::try_from(now.saturating_sub(last_event)).unwrap_or(u64::MAX);
            let left = limits.max_idle_secs.saturating_sub(idle);
            if left == 0 {
                core.close();
                out.stopped(Stop::MaxIdle);
                return Ok(0);
            }
            wait = wait.min(left);
        }
        if limits.timeout_secs > 0 {
            let elapsed = u64::try_from(now.saturating_sub(started)).unwrap_or(u64::MAX);
            let left = limits.timeout_secs.saturating_sub(elapsed);
            if left == 0 {
                core.close();
                out.stopped(Stop::Timeout);
                return Ok(EXIT_TIMEOUT);
            }
            wait = wait.min(left);
        }
        if !pace.wait(wait) {
            core.close();
            out.stopped(Stop::Signal);
            return Ok(0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_human_summary_masks_what_is_still_raw_and_does_not_escape_twice() {
        let event = ChangeEvent {
            detail: serde_json::json!({"note": "a\u{1b}[2J\u{202e}b \\x1b"}),
            ..ChangeEvent::default()
        };
        let text = summary(&event);
        assert!(
            !text.chars().any(|c| c.is_control() || c == '\u{202e}'),
            "{text:?}"
        );
        assert!(
            text.starts_with("note=a") && text.ends_with(r"b \x1b"),
            "{text:?}"
        );
    }

    fn state(open: &[(&str, &str)]) -> State {
        let mut state = State::new();
        for (id, verdict) in open {
            state.changes.insert(
                (*id).to_string(),
                ChangeCursor {
                    status: "open".into(),
                    verdict: (*verdict).into(),
                    ..ChangeCursor::default()
                },
            );
        }
        state
    }

    // The replay after a crash applies the journalled event to the old state: the cursor then holds the new labels.
    #[test]
    fn a_replayed_labels_changed_moves_the_labels_of_the_cursor() {
        let mut state = state(&[("K7M39QW2X4TB", "")]);
        let cursor = state.changes.get_mut("K7M39QW2X4TB").unwrap();
        cursor.fingerprint = format!("h|m||{LABELS_MARK}old");
        let event = ChangeEvent {
            kind: Kind::LabelsChanged,
            change: "K7M39QW2X4TB".into(),
            detail: json!({"new": ["a", "b"]}),
            ..ChangeEvent::default()
        };
        state.apply_change(&event);
        state.apply_change(&event);
        let cursor = &state.changes["K7M39QW2X4TB"];
        assert_eq!(cursor.fingerprint, format!("h|m||{LABELS_MARK}a,b"));
    }

    #[test]
    fn a_full_id_names_its_change_and_not_the_longer_ids_that_it_is_a_prefix_of() {
        let both = state(&[("K7M39QW2X4TB0", "clear"), ("K7M39QW2X4TB", "no-review")]);
        // the 13 character change is clear, the 12 character one is not: clear:<12 characters> does not end the wait
        assert!(!Until::Clear("K7M39QW2X4TB".into()).met(&[], &both));
        assert!(Until::Clear("K7M39QW2X4TB0".into()).met(&[], &both));
        // a prefix that is no id of the state still names every change it starts
        assert!(Until::Clear("K7M3".into()).met(&[], &both));
        let other = state(&[("K7M39QW2X4TB0", "clear")]);
        assert!(Until::Clear("K7M39QW2X4TB".into()).met(&[], &other));
    }
}
