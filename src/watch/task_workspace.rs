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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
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
    let repos = crate::repo::list_repos_checked(&config.repo).map_err(|e| e.to_string())?;
    let time = format_utc(now);
    let mut events = Vec::new();
    let mut met = false;
    // Before the root was ".", its basename was the key and a module
    // of that name was escaped with "./". Keep both journal positions.
    if !state.task_repos.contains_key(".") {
        if let Some(root) = repos.first() {
            for (old, new) in [
                (root.name.clone(), ".".to_owned()),
                (format!("./{}", root.name), root.name.clone()),
            ] {
                if let Some(progress) = state.task_repos.remove(&old) {
                    state.task_repos.insert(new.clone(), progress);
                }
                if let Some(health) = state.health.remove(&old) {
                    state.health.insert(new, health);
                }
            }
        }
    }
    let mut missing = state.task_repos.keys().cloned().collect::<BTreeSet<_>>();
    let mut polls = Vec::new();
    for repo in repos {
        let name = if repo.path == config.repo {
            ".".to_owned()
        } else {
            repo.name
        };
        missing.remove(&name);
        polls.push((name, Some(repo.path)));
    }
    polls.extend(missing.into_iter().map(|name| (name, None)));
    for (name, checkout) in polls {
        let progress = state.task_repos.entry(name.clone()).or_default();
        let mut next = progress.clone();
        let last_error = next.error.take();
        let health = state.health.get(&name).cloned().unwrap_or_default();
        let result = match checkout {
            Some(repo) => {
                let local = Config {
                    repo,
                    workspace: false,
                    ..config.clone()
                };
                read(&mut next, &local, now, until)
            }
            None => Err(format!("repository {name} is missing from the workspace")),
        };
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
                let message = super::changes::clean(&error);
                if health.error_open && last_error.as_ref() == Some(&message) {
                    continue;
                }
                let code = "task-read";
                let episode = health.episode.saturating_add(1);
                let failures = health.failures.saturating_add(1);
                emit(
                    Kind::WatchError,
                    &key_error(code, episode, failures),
                    Details::WatchError(WatchError {
                        repo: Some(name.clone()),
                        code: code.into(),
                        message,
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
