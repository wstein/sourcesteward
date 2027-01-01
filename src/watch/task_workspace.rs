//! Poll the local workspace in one cycle. The journal sequence belongs to
//! the run; State history and message IDs belong to one checkout each.
use super::changes::{task_cycle, Config, Until};
use super::event::{
    event_id, format_utc, key_error, key_recovered_error, Details, Event, Kind, WatchError,
    WatchRecovered,
};
use super::state::State;
use super::tasks::{already_met, Cursor};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Progress {
    pub cursor: Option<Cursor>,
    pub messages: BTreeSet<String>,
}

impl Progress {
    pub(super) fn replay(&mut self, details: &Details) {
        match details {
            Details::Task(task) => {
                self.cursor = Some(task.cursor.clone());
                self.messages.extend(task.messages.iter().cloned());
            }
            Details::Change(message) if message.kind == Kind::MessagePosted => {
                if let Some(id) = message.detail["message"].as_str() {
                    self.messages.insert(id.to_owned());
                }
            }
            _ => {}
        }
    }
}

fn read(
    progress: &mut Progress,
    config: &Config,
    now: i64,
    until: &[Until],
) -> Result<(Vec<Event>, bool), String> {
    // Never discover the parent checkout in place of a broken submodule.
    crate::repo::open_isolated(&config.repo).map_err(|e| e.to_string())?;
    let events = task_cycle(&mut progress.cursor, &mut progress.messages, config, now)?;
    let cursor = progress
        .cursor
        .as_ref()
        .expect("a Task poll sets its cursor");
    let met = !until.is_empty() && already_met(config, cursor, until)?;
    Ok((events, met))
}

pub(super) fn cycle(
    state: &mut State,
    config: &Config,
    now: i64,
    until: &[Until],
) -> Result<(Vec<Event>, bool), String> {
    if state.changes_baselined || state.task_cursor.is_some() {
        return Err(
            "this state directory already watches a single repository; use a different --state-dir"
                .into(),
        );
    }
    let repos = crate::repo::list_repos_checked(&config.repo).map_err(|e| e.to_string())?;
    let time = format_utc(now);
    let mut events = Vec::new();
    let mut met = false;
    if state
        .task_repos
        .values()
        .filter_map(|p| p.cursor.as_ref())
        .any(|cursor| cursor.selection != config.only || cursor.agent != config.agent)
    {
        return Err("this state directory belongs to another Task selection".into());
    }
    for repo in repos {
        let name = repo.name;
        let local = Config {
            repo: repo.path,
            workspace: false,
            ..config.clone()
        };
        let progress = state.task_repos.entry(name.clone()).or_default();
        let mut next = progress.clone();
        let health = state.health.get(&name).cloned().unwrap_or_default();
        let result = read(&mut next, &local, now, until);
        let mut emit = |kind, key: &str, details| {
            let event = Event::new(
                event_id(Some(&name), None, kind, key),
                time.clone(),
                Some(name.clone()),
                None,
                details,
            );
            state.apply(&event);
            events.push(event);
        };
        match result {
            Err(error) => {
                let code = "task-read";
                let episode = health.episode.saturating_add(1);
                let failures = health.failures.saturating_add(1);
                emit(
                    Kind::WatchError,
                    &key_error(code, episode, failures),
                    Details::WatchError(WatchError {
                        repo: Some(name.clone()),
                        code: code.into(),
                        message: super::changes::clean(&error),
                        failures,
                        retry_in_seconds: 0,
                    }),
                );
            }
            Ok((batch, present)) => {
                if health.error_open {
                    emit(
                        Kind::WatchRecovered,
                        &key_recovered_error(health.episode),
                        Details::WatchRecovered(WatchRecovered {
                            repo: Some(name.clone()),
                            after_failures: health.failures,
                        }),
                    );
                }
                met |= present;
                for mut event in batch {
                    event.id = event_id(Some(&name), None, event.kind(), &event.id);
                    event.repo = Some(name.clone());
                    events.push(event);
                }
                state.task_repos.insert(name, next);
            }
        }
    }
    Ok((events, met))
}
