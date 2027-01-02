//! `stw watch --changes`: the arguments of the local mode of `stw watch` turned into a run of `watch::changes`.
use super::*;

pub(super) fn run(a: WatchArgs, json: bool) -> Result<u8> {
    use crate::watch::changes;
    use crate::watch::command;
    let until = !a.until_event.is_empty();
    if [a.once, a.stream, until]
        .into_iter()
        .filter(|on| *on)
        .count()
        != 1
    {
        return Err(Error::usage(
            "pass exactly one of --once, --stream and --until-event",
        ));
    }
    if a.interval.is_some() && !(a.stream || until) {
        return Err(Error::usage(
            "--interval is only valid with --stream or --until-event",
        ));
    }
    if a.max_idle.is_some() && !a.stream {
        return Err(Error::usage("--max-idle is only valid with --stream"));
    }
    if a.timeout.is_some() && !until {
        return Err(Error::usage("--timeout is only valid with --until-event"));
    }
    if let Some(agent) = &a.for_agent {
        if !crate::change::claim::valid_agent(agent) {
            return Err(Error::usage(format!("--for: {agent:?} is no agent id")));
        }
    }
    crate::change::meta::validate_filters(a.wi.as_deref(), a.topic.as_deref())
        .map_err(Error::usage)?;
    let wi =
        a.wi.as_deref()
            .map(crate::change::meta::canonical_work_item);
    let mut only = Vec::new();
    for typed in &a.change {
        only.push(crate::change::meta::normalize_id(typed).ok_or_else(|| {
            Error::usage(format!("--change: {typed:?} is no Change id or prefix"))
        })?);
    }
    for id in &a.task {
        only.push(crate::watch::tasks::task_id(id).map_err(Error::usage)?);
    }
    only.sort();
    if a.tasks {
        only.dedup();
    }
    let entries = a
        .until_event
        .iter()
        .map(|entry| {
            if a.tasks {
                crate::watch::tasks::parse_until(entry)
            } else {
                changes::parse_until(entry)
            }
        })
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(Error::usage)?;
    if a.tasks && !only.is_empty() {
        for entry in &entries {
            if let changes::Until::Kind(_, Some(id)) = entry {
                if !only.contains(id) {
                    return Err(Error::usage(format!(
                        "Task {id} is outside the --task selection"
                    )));
                }
            }
        }
    }
    let interval_secs = match a.interval.as_deref() {
        Some(text) => {
            let secs = command::parse_duration_secs(text).map_err(Error::usage)?;
            if secs < changes::MIN_INTERVAL_SECS {
                return Err(Error::usage(format!(
                    "--interval {text} is below the minimum of {}s",
                    changes::MIN_INTERVAL_SECS
                )));
            }
            secs
        }
        None => changes::DEFAULT_INTERVAL_SECS,
    };
    let max_idle_secs = match a.max_idle.as_deref() {
        Some(text) => command::parse_duration_secs(text).map_err(Error::usage)?,
        None => 0,
    };
    let timeout_secs = if until {
        match a.timeout.as_deref() {
            Some(text) => match command::parse_duration_secs(text).map_err(Error::usage)? {
                0 => return Err(Error::usage("--timeout must be a duration above 0")),
                secs => secs,
            },
            None => 590,
        }
    } else {
        0
    };
    let cwd = std::env::current_dir()?;
    let cwd = if a.workspace {
        let current = crate::repo::discover::discover(&cwd)
            .ok_or_else(|| Error::usage("no current Git repository"))?;
        let main = crate::repo::worktrees::main_work_tree(&current)
            .ok_or_else(|| Error::usage("no main checkout for --workspace"))?;
        crate::repo::topmost_superproject(&main)
    } else {
        cwd
    };
    let repo = crate::repo::discover::discover(&cwd)
        .ok_or_else(|| Error::usage("no current Git repository"))?;
    let git_dir = repo
        .common_dir()
        .canonicalize()
        .unwrap_or_else(|_| repo.common_dir().to_path_buf());
    let dir = match &a.state_dir {
        Some(dir) if dir.is_absolute() => dir.clone(),
        Some(_) => return Err(Error::usage("the state directory must be an absolute path")),
        None => {
            let selection = format!(
                "for={}\nchange={}\ntopic={}\nwi={}",
                a.for_agent.as_deref().unwrap_or(""),
                only.join(","),
                a.topic.as_deref().unwrap_or(""),
                wi.as_deref().unwrap_or("")
            );
            let selection = if a.tasks {
                let mut key = format!("tasks={}", only.join(","));
                if a.workspace {
                    key.push_str("\nworkspace");
                }
                if let Some(agent) = &a.for_agent {
                    key.push_str(&format!("\nfor={agent}"));
                }
                key
            } else {
                selection
            };
            command::state_dir_for_changes(&git_dir.to_string_lossy(), &selection)
        }
    };
    let model_repo = crate::output::model_repo(&repo)?;
    let config = changes::Config {
        repo: cwd,
        tasks: a.tasks,
        workspace: a.workspace,
        agent: a.for_agent.clone(),
        only,
        topic: a.topic.clone(),
        work_item: wi,
    };
    let limits = changes::Limits {
        baseline: a.baseline,
        once: a.once,
        interval_secs,
        max_idle_secs,
        until: entries,
        timeout_secs,
    };
    let sources = crate::watch::templates::merge(
        Default::default(),
        a.template.as_deref(),
        &a.template_string,
    )
    .map_err(Error::usage)?;
    let compiled = if sources.is_empty() {
        None
    } else {
        Some(crate::watch::templates::Templates::compile(&sources).map_err(Error::usage)?)
    };
    let mut output = command::Lines::new(std::io::stdout(), a.human)
        .with_diagnostics(a.verbose, std::io::stderr())
        .with_change_repo(model_repo);
    if let Some(templates) = compiled {
        output = output.with_templates(templates);
    }
    let started = std::time::Instant::now();
    let result = if a.once {
        changes::run(&dir, &config, &limits, &mut output, &mut OnceClock)
    } else {
        let mut pace = command::LivePace::install()
            .map_err(|err| Error::new(crate::error::Kind::Repository, err.to_string()))?;
        changes::run(&dir, &config, &limits, &mut output, &mut pace)
    };
    match result {
        Ok(code) => {
            let resume = if a.tasks {
                "the next run follows the saved State cursor and reports each intermediate Task transition"
            } else {
                crate::watch::stop::MISSED_CHANGES
            };
            say_why_stopped(&output, started, resume);
            Ok(code)
        }
        Err(err) => Ok(crate::watch::output::refused(
            "watch",
            err,
            json,
            output.has_started(),
        )),
    }
}

/// The clock of `--once`: one cycle and no wait.
struct OnceClock;

impl crate::watch::command::Pace for OnceClock {
    fn now_secs(&mut self) -> i64 {
        crate::tidy::now_secs()
    }
    fn wait(&mut self, _seconds: u64) -> bool {
        false
    }
}
