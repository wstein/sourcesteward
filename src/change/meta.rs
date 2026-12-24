//! The work item and the topic of a Change (D-20261220-52..54): two optional facts of the record, never a trailer.
//! A fact `{"k":"wi"|"topic","v":VALUE}`; the last one counts and an empty value removes. One work item per Change.
//! `set --name` appends the fact `name` that `start` writes; a name is never removed.
//! `set --postponed` (D-20261223-168) appends `{"k":"postponed","v":REASON,"by":AGENT}`; an empty value ends the state.
//! The status of the Change stays `open`, so an older stw reads it as before.
use serde_json::{json, Value};

use super::view::display_text;
use super::{
    claim, clean_name, clean_reason, open_change, require_open, Change, Ctx, Refusal, Report,
    Result, LIVE,
};

const WI_KIND: &str = "wi";
const TOPIC_KIND: &str = "topic";
const NAME_KIND: &str = "name";
const POSTPONED_KIND: &str = "postponed";
/// `set` writes no journal record either: the way back is the other option.
const POSTPONED_NOTE: &str =
    "note: stw undo does not take this back; use --no-postponed or --postponed REASON\n";
const TOPIC_LIMIT: usize = 40;
/// `set` writes no journal record, so `stw undo` would take back the operation before it.
const RENAME_NOTE: &str =
    "note: stw undo does not take back a rename; to go back, set the earlier name (stw change show lists it)\n";
const NUMBER_DIGITS: usize = 9;
/// A record keeps at most this many facts of one kind; the oldest go first.
const MAX_FACTS: usize = 16;

/// A work item is `WI-<digits>` (a backlog entry) or `<owner>/<repo>#<n>` (a GitHub issue).
pub(super) fn validate_work_item(value: &str) -> Result<()> {
    let digits = |text: &str| {
        (1..=NUMBER_DIGITS).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit())
    };
    let issue = || {
        let (path, number) = value.split_once('#')?;
        let (owner, repo) = path.split_once('/')?;
        let owner_ok = (1..=39).contains(&owner.len())
            && owner
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            && !owner.starts_with('-')
            && !owner.ends_with('-');
        let repo_ok = (1..=100).contains(&repo.len())
            && repo
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
            && repo != "."
            && repo != "..";
        let number_ok = digits(number) && !number.starts_with('0');
        (owner_ok && repo_ok && number_ok).then_some(())
    };
    if value.strip_prefix("WI-").is_some_and(digits) || issue().is_some() {
        return Ok(());
    }
    Err(Refusal::usage(
        "bad-work-item",
        format!(
            "a work item is WI-<digits> or <owner>/<repo>#<number>, not {:?}",
            value.chars().take(60).collect::<String>()
        ),
        "stw change set --help",
    ))
}

/// The one spelling of a work item: `WI-0007` is `WI-7` (all zeros: `WI-0`). Anything else is returned as given. Used for
/// what is recorded, for records written before, and for the value of a filter.
pub(crate) fn canonical_work_item(value: &str) -> String {
    match value.strip_prefix("WI-") {
        Some(number) if !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()) => {
            let short = number.trim_start_matches('0');
            format!("WI-{}", if short.is_empty() { "0" } else { short })
        }
        _ => value.to_string(),
    }
}

/// A topic is a short slug: 1-40 lowercase ASCII letters, digits and single inner hyphens.
pub(super) fn validate_topic(value: &str) -> Result<()> {
    if !(1..=TOPIC_LIMIT).contains(&value.len())
        || !value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        || value.starts_with('-')
        || value.ends_with('-')
        || value.contains("--")
    {
        return Err(Refusal::usage(
            "bad-topic",
            format!(
                "a topic has 1-{TOPIC_LIMIT} lowercase ASCII letters, digits or single inner hyphens, not {:?}",
                value.chars().take(60).collect::<String>()
            ),
            "stw change set --help",
        ));
    }
    Ok(())
}

/// Check a value that may also be empty (remove).
fn checked(value: Option<&str>, validate: fn(&str) -> Result<()>) -> Result<()> {
    match value {
        Some(value) if !value.is_empty() => validate(value),
        _ => Ok(()),
    }
}

pub(super) fn validate(wi: Option<&str>, topic: Option<&str>) -> Result<()> {
    checked(wi, validate_work_item)?;
    checked(topic, validate_topic)
}

/// The filter values of `stw change list` and `stw watch --changes`: the same validation, the message as text.
pub(crate) fn validate_filters(
    wi: Option<&str>,
    topic: Option<&str>,
) -> std::result::Result<(), String> {
    validate(wi, topic).map_err(|refusal| refusal.message)
}

/// Why a Change rests, since when (seconds) and who said so.
pub(crate) struct Postponed<'a> {
    pub reason: &'a str,
    /// The first fact of the state that lasts now: a changed reason does not start it again.
    pub since: u64,
    pub by: Option<&'a str>,
}

impl Change {
    /// `None` when the Change is not postponed, and for a closed one.
    pub(crate) fn postponed(&self) -> Option<Postponed<'_>> {
        if self.closed {
            return None;
        }
        let facts: Vec<&Value> = self.facts(POSTPONED_KIND).collect();
        let last = facts.last()?;
        let reason = last["v"].as_str().filter(|reason| !reason.is_empty())?;
        let first = facts
            .iter()
            .rev()
            .take_while(|fact| fact["v"].as_str().is_some_and(|v| !v.is_empty()))
            .last()
            .unwrap_or(last);
        Some(Postponed {
            reason,
            since: first["at"].as_u64().unwrap_or(0),
            by: last["by"]
                .as_str()
                .filter(|agent| claim::valid_agent(agent)),
        })
    }

    /// `{reason, since, by}` or `null`, the same in every command.
    pub(crate) fn postponed_json(&self) -> Value {
        self.postponed().map_or(
            Value::Null,
            |state| json!({"reason": state.reason, "since": state.since, "by": state.by}),
        )
    }

    fn current(&self, kind: &str) -> Option<&str> {
        self.value(kind).filter(|value| !value.is_empty())
    }

    pub fn work_item(&self) -> Option<String> {
        self.current(WI_KIND).map(canonical_work_item)
    }

    pub fn topic(&self) -> Option<&str> {
        self.current(TOPIC_KIND)
    }
}

/// A postponed Change asks for nothing, in no phase: `postponed` is its field in a record or a row.
pub(crate) fn rests(postponed: &Value) -> bool {
    !postponed.is_null()
}

/// Refuse what means work on a postponed Change: ending the state stays a decision of its own.
pub(crate) fn require_not_postponed(change: &Change) -> Result<()> {
    let Some(state) = change.postponed() else {
        return Ok(());
    };
    Err(Refusal::new(
        "postponed",
        format!(
            "change {id} is postponed: {}; end it with `stw change set {id} --no-postponed`",
            display_text(state.reason),
            id = change.id
        ),
        format!("stw change set {} --no-postponed", change.id),
    ))
}

/// Record the reason, or end the state with `None`: no fact when nothing changes.
fn postpone(change: &mut Change, reason: Option<&str>) -> bool {
    let now = change.postponed().map(|state| state.reason);
    if now == reason {
        return false;
    }
    let by = claim::Who::caller(claim::Role::Author).map(|who| who.agent);
    // older facts of the lasting state go first when the cap is reached: `since` is then the oldest kept one
    add_capped(change, POSTPONED_KIND, reason.unwrap_or(""));
    if let Some(fact) = change.meta["facts"]
        .as_array_mut()
        .and_then(|facts| facts.last_mut())
    {
        fact["by"] = json!(by);
    }
    true
}

/// `["WI-7", "topic stack"]` for a text line: what the Change has. A stored value is not trusted.
pub(crate) fn parts(work_item: &Value, topic: &Value) -> Vec<String> {
    let parts = unmasked_parts(work_item, topic);
    parts.iter().map(|part| display_text(part)).collect()
}

/// `parts` without the mask, for a caller that escapes the text itself.
pub(crate) fn unmasked_parts(work_item: &Value, topic: &Value) -> Vec<String> {
    [
        work_item.as_str().map(str::to_owned),
        topic.as_str().map(|topic| format!("topic {topic}")),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// ` [WI-7 · topic stack]` for a list line, empty when the Change has neither.
pub(crate) fn tag(work_item: &Value, topic: &Value) -> String {
    let parts = parts(work_item, topic);
    if parts.is_empty() {
        String::new()
    } else {
        format!(" [{}]", parts.join(" · "))
    }
}

/// Whether a Change passes the filters of `list` (all given values must match).
pub(super) fn matches(doc: &Value, wi: Option<&str>, topic: Option<&str>) -> bool {
    wi.is_none_or(|wi| doc["work_item"] == canonical_work_item(wi).as_str())
        && topic.is_none_or(|topic| doc["topic"] == topic)
}

/// Append a fact and drop the oldest of its kind beyond `MAX_FACTS`.
fn add_capped(change: &mut Change, kind: &str, value: &str) {
    if let Some(facts) = change.meta["facts"].as_array_mut() {
        let same = facts.iter().filter(|fact| fact["k"] == kind).count();
        let mut drop = (same + 1).saturating_sub(MAX_FACTS);
        facts.retain(|fact| {
            let old = fact["k"] == kind && drop > 0;
            if old {
                drop -= 1;
            }
            !old
        });
    }
    change.add_fact(kind, json!({"v": value}));
}

/// Record a new name: no fact when it is the current one. Returns whether a fact was appended.
fn rename(change: &mut Change, name: Option<&str>) -> bool {
    let Some(name) = name.filter(|name| *name != change.name()) else {
        return false;
    };
    add_capped(change, NAME_KIND, name);
    true
}

/// Record what the Change follows; an empty value removes the record. Returns whether a fact was appended.
fn follow(ctx: &Ctx, change: &mut Change, typed: &str) -> Result<bool> {
    let value = match typed {
        "" => String::new(),
        typed => super::follows::resolve(ctx, &change.id, typed)?.value(),
    };
    if change.value(super::follows::KIND).unwrap_or("") == value {
        return Ok(false);
    }
    if value.is_empty() {
        super::follows::check_removal(ctx, change)?;
    }
    add_capped(change, super::follows::KIND, &value);
    Ok(true)
}

/// Record a value: no fact when nothing changes. Returns whether a fact was appended.
pub(super) fn record(change: &mut Change, wi: Option<&str>, topic: Option<&str>) -> bool {
    let mut changed = false;
    let wi = wi.map(canonical_work_item);
    for (kind, value, current) in [
        (WI_KIND, wi.as_deref(), change.work_item()),
        (TOPIC_KIND, topic, change.topic().map(str::to_owned)),
    ] {
        let Some(value) = value else { continue };
        if current.as_deref().unwrap_or("") == value {
            continue;
        }
        add_capped(change, kind, value);
        changed = true;
    }
    changed
}

pub(super) fn run(
    ctx: &Ctx,
    typed: &str,
    name: Option<&str>,
    wi: Option<&str>,
    topic: Option<&str>,
    follows: Option<&str>,
    postponed: Option<Option<String>>,
    dry_run: bool,
) -> Result<Report> {
    let unnamed = name.is_none() && wi.is_none() && topic.is_none() && follows.is_none();
    if unnamed && postponed.is_none() {
        return Err(Refusal::usage(
            "usage",
            "name --name TEXT, --wi ID, --topic NAME (an empty value removes these two), --follows BRANCH|ID, --postponed REASON or --no-postponed",
            "stw change set --help",
        ));
    }
    // the check of `start`; only the way on differs
    let name = name
        .map(|name| clean_name(Some(name)))
        .transpose()
        .map_err(|mut refusal| {
            refusal.next = "stw change set ID --name TEXT".into();
            refusal
        })?;
    validate(wi, topic)?;
    let postponed = match postponed {
        Some(Some(text)) => {
            let next = "stw change set ID --postponed REASON";
            let reason = clean_reason(Some(&text)).map_err(|mut refusal| {
                refusal.next = next.into();
                refusal
            })?;
            Some(Some(reason.ok_or_else(|| {
                Refusal::usage(
                    "bad-reason",
                    "say in a few words why the change is postponed",
                    next,
                )
            })?))
        }
        other => other,
    };
    let (cid, _lock) = open_change(ctx, typed)?;
    let change = ctx.load(&cid)?;
    require_open(&change)?;
    // two `set` at once could each pass the check for a circle and close one together
    let _repository = match follows {
        Some(_) => Some(ctx.repo_lock()?),
        None => None,
    };
    let mut updated = change.clone();
    let renamed = rename(&mut updated, name.as_deref());
    let followed = match follows {
        Some(typed) => follow(ctx, &mut updated, typed)?,
        None => false,
    };
    let recorded = record(&mut updated, wi, topic);
    let rested = postponed
        .as_ref()
        .is_some_and(|reason| postpone(&mut updated, reason.as_deref()));
    let changed = recorded || renamed || rested || followed;
    let outcome = if !changed {
        "unchanged"
    } else if dry_run {
        "planned"
    } else {
        "done"
    };
    let mut report = Report::new(outcome);
    if changed && !dry_run {
        let meta = ctx.write_record(&updated.meta)?;
        crate::journal::pause_point("before-meta-ref");
        ctx.update_refs(&[(format!("{LIVE}{cid}/meta"), change.meta_oid, Some(meta))])?;
        updated.meta_oid = Some(meta);
        report.writes = vec!["local-ref"];
    }
    let doc = super::describe(ctx, &updated)?;
    let shown_name = name.map_or_else(String::new, |name| format!(" \"{}\"", display_text(&name)));
    report.text = format!(
        "{} {cid}{shown_name}{}\n",
        match outcome {
            "planned" => "would set",
            "unchanged" => "nothing to change on",
            _ => "set",
        },
        tag(&doc["work_item"], &doc["topic"])
    );
    if followed {
        if let Some(line) = super::follows::line(&doc["follows"]) {
            report.text.push_str(&format!("follows {line}\n"));
        }
    }
    if renamed && !dry_run {
        report.text.push_str(RENAME_NOTE);
    }
    if rested && !dry_run {
        report.text.push_str(POSTPONED_NOTE);
    }
    report.field("id", json!(cid));
    report.field("change", doc);
    Ok(report)
}

/// A typed Change id or id prefix in its canonical spelling, for `stw watch --changes`.
pub(crate) fn normalize_id(text: &str) -> Option<String> {
    super::id::normalize(text)
}
