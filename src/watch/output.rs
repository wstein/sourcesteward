//! Watch stdout has a different lifetime from the journal. Project a replayed event
//! exactly like a live event, without changing its durable identity or cursor.
use super::{event::Event, statedir::Status, WatchError};
use stw_model::{watch, Envelope, Outcome, Repo};

fn report<T>(command: &str, outcome: Outcome, data: T) -> Envelope<T> {
    Envelope {
        schema_version: 5,
        command: command.into(),
        outcome,
        data: Some(data),
        writes: vec![],
        operation: None,
        next: vec![],
        notices: vec![],
        error: None,
    }
}

pub(crate) fn refused(command: &str, error: WatchError, json: bool, started: bool) -> u8 {
    if !json || error == WatchError::OutputClosed {
        return super::command::report_watch_error(error);
    }
    let code = match &error {
        WatchError::StateDirUsage | WatchError::InsideWorkTree(_) => "usage",
        WatchError::Locked(_) => "watch-locked",
        WatchError::CorruptState(_) => "corrupt-state",
        WatchError::StateDirMode(_) => "state-dir-mode",
        _ => "io",
    };
    let envelope = Envelope::<()> {
        schema_version: 5,
        command: command.into(),
        outcome: if started {
            Outcome::Failed
        } else {
            Outcome::Refused
        },
        data: None,
        writes: vec![],
        operation: None,
        next: vec![],
        notices: vec![],
        error: Some(stw_model::Error {
            code: code.into(),
            message: error.to_string(),
            repo: None,
            next: vec![],
        }),
    };
    let out = std::io::stdout();
    if serde_json::to_writer(out.lock(), &envelope).is_ok() {
        use std::io::Write;
        let _ = writeln!(out.lock());
    }
    super::command::watch_error_exit(error)
}

pub(super) fn line(event: &Event, change_repo: Option<&Repo>) -> Result<String, WatchError> {
    let invalid = |e: serde_json::Error| WatchError::Io(e.to_string());
    let mut details: std::collections::BTreeMap<String, serde_json::Value> =
        serde_json::from_value(serde_json::to_value(&event.details).map_err(invalid)?)
            .map_err(invalid)?;
    if let Some(detail) = details
        .get_mut("detail")
        .and_then(serde_json::Value::as_object_mut)
    {
        if detail.contains_key("actor") {
            detail.remove("agent");
        }
    }
    // The journal needs the whole cursor for replay. Consumers only need the
    // immutable State ID to inspect the event at the same point in history.
    if let super::event::Details::Task(task) = &event.details {
        details.remove("cursor");
        details.remove("messages");
        details.insert(
            "state".into(),
            serde_json::Value::String(task.cursor.state.clone()),
        );
    }
    let item = watch::Event {
        seq: event.seq,
        id: event.id.clone(),
        time: event.time.clone(),
        repo: event.repo.clone().map(Repo).or_else(|| {
            (event.kind().is_change() || super::event::Kind::TASKS.contains(&event.kind()))
                .then(|| change_repo.cloned())
                .flatten()
        }),
        pr: event.pr,
        kind: event.kind().as_str().into(),
        details,
    };
    serde_json::to_string(&report("watch", Outcome::Listed, item)).map_err(invalid)
}

pub(super) fn status(status: Status) -> Envelope<watch::Status> {
    let data = watch::Status {
        state_dir: status.state_dir,
        heartbeat: status.heartbeat.map(|beat| watch::Heartbeat {
            time: beat.time,
            age_seconds: beat.age_seconds,
            pid: beat.pid,
        }),
        fresh: status.fresh,
        interval_seconds: status.interval_seconds,
        seq: status.seq,
        lock_held: status.lock_held,
        repos: status
            .repos
            .into_iter()
            .map(|repo| watch::StatusRepo {
                repo: Repo(repo.repo),
                last_ok: repo.last_ok,
                age_seconds: repo.age_seconds,
                failures: repo.failures,
                open_error: repo.open_error,
            })
            .collect(),
    };
    report("watch status", Outcome::Shown, data)
}
