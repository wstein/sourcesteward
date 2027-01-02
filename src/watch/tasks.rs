//! Local Task transitions from the pinned State history. The cursor in a journal event
//! also names the part of its metadata commit already appended in case a write stops.
use super::changes::{Config, Until};
use super::event::{event_id, format_utc, Details, Event, Kind};
use crate::task_storage::store::events::{history, Action, Transition};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cursor {
    pub repository: String,
    pub selection: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    pub state: String,
    pub offset: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskEvent {
    #[serde(skip, default = "snapshot")]
    pub kind: Kind,
    pub task: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    pub holder: Option<String>,
    pub previous_holder: Option<String>,
    pub revision: Option<u64>,
    pub cursor: Cursor,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub messages: Vec<String>,
}

fn snapshot() -> Kind {
    Kind::TaskSnapshot
}

pub(crate) fn task_id(text: &str) -> Result<String, String> {
    crate::change::meta::normalize_id(text)
        .filter(|id| id.len() == 21)
        .ok_or_else(|| format!("{text:?}: expected a full Task ID"))
}

pub(crate) fn parse_until(entry: &str) -> Result<Until, String> {
    let (kind, task) = match entry.split_once(':') {
        Some((kind, task)) => (kind, Some(task_id(task)?)),
        None => (entry, None),
    };
    let kind = Kind::parse(kind)
        .filter(|kind| {
            (Kind::TASKS.contains(kind) && *kind != Kind::TaskSnapshot)
                || *kind == Kind::MessagePosted
        })
        .ok_or_else(|| format!("--until-event {entry:?}: expected a Task event kind"))?;
    Ok(Until::Kind(kind, task))
}

/// A named wait also accepts a fact that already holds at the State observed
/// in this cycle. An unnamed wait or a change of holder needs an actual event.
pub(super) fn already_met(
    config: &Config,
    cursor: &Cursor,
    entries: &[Until],
) -> Result<bool, String> {
    use crate::task_storage::store::events::task_at;
    for entry in entries {
        let Until::Kind(kind, Some(id)) = entry else {
            continue;
        };
        if matches!(
            kind,
            Kind::TaskHolderChanged
                | Kind::TaskReopened
                | Kind::TaskAbandoned
                | Kind::MessagePosted
        ) {
            continue;
        }
        let task = task_at(&config.repo, &cursor.state, id).map_err(|error| error.to_string())?;
        if config
            .agent
            .as_ref()
            .is_some_and(|agent| !task.belongs_to(agent))
        {
            continue;
        }
        let met = match kind {
            Kind::TaskCreated => task.exists,
            Kind::TaskStarted => task.started,
            Kind::TaskFinished => task.finished,
            Kind::TaskSaved => task.revision.is_some(),
            Kind::TaskLanded => task.landed,
            _ => false,
        };
        if met {
            return Ok(true);
        }
    }
    Ok(false)
}

fn event(now: i64, cursor: Cursor, transition: Option<Transition>) -> Event {
    let (kind, task, title, previous_holder, holder, revision) = match transition {
        None => (
            Kind::TaskSnapshot,
            String::new(),
            String::new(),
            None,
            None,
            None,
        ),
        Some(step) => {
            let (kind, revision) = match step.action {
                Action::Created => (Kind::TaskCreated, None),
                Action::Started => (Kind::TaskStarted, None),
                Action::Finished => (Kind::TaskFinished, None),
                Action::Reopened => (Kind::TaskReopened, None),
                Action::Abandoned => (Kind::TaskAbandoned, None),
                Action::Saved(number) => (Kind::TaskSaved, Some(number)),
                Action::Landed => (Kind::TaskLanded, None),
                Action::HolderChanged => (Kind::TaskHolderChanged, None),
            };
            let clean = |actor: String| crate::tidy_similarity::mask_bytes(actor.as_bytes(), 200);
            (
                kind,
                step.task,
                super::changes::clean(&step.title),
                step.before.map(clean),
                step.holder.map(clean),
                revision,
            )
        }
    };
    let key = format!("{}:{}:{task}", cursor.repository, cursor.state);
    Event::new(
        event_id(None, None, kind, &key),
        format_utc(now),
        None,
        None,
        Details::Task(TaskEvent {
            kind,
            task,
            title,
            holder,
            previous_holder,
            revision,
            cursor,
            messages: Vec::new(),
        }),
    )
}

pub(super) fn cycle(
    saved: &mut Option<Cursor>,
    config: &Config,
    now: i64,
) -> Result<Vec<Event>, String> {
    let previous = saved.as_ref();
    let seen = previous.map(|cursor| (cursor.state.as_str(), cursor.offset));
    let history = history(&config.repo, seen, &config.only, config.agent.as_deref())
        .map_err(|e| e.to_string())?;
    let mut cursor = Cursor {
        repository: history.repository,
        selection: config.only.clone(),
        agent: config.agent.clone(),
        state: history.tip.clone(),
        offset: 0,
    };
    let Some(previous) = previous else {
        let baseline = event(now, cursor.clone(), None);
        *saved = Some(cursor);
        return Ok(vec![baseline]);
    };
    if previous.repository != cursor.repository {
        return Err("this state directory belongs to another repository".into());
    }
    if previous.offset == 0 && previous.state == history.tip {
        return Ok(Vec::new());
    }
    let mut events = Vec::new();
    for step in history.steps {
        let skip = if step.state == previous.state {
            previous.offset
        } else {
            0
        };
        if skip > step.transitions.len() {
            return Err("invalid offset in saved Task cursor".into());
        }
        for (index, transition) in step.transitions.into_iter().enumerate().skip(skip) {
            cursor.state.clone_from(&step.state);
            cursor.offset = index + 1;
            events.push(event(now, cursor.clone(), Some(transition)));
        }
    }
    // A fully written cycle also covers State commits without matching events.
    // On partial replay the journal restores the exact event position instead.
    cursor.state = history.tip;
    cursor.offset = 0;
    *saved = Some(cursor);
    Ok(events)
}
