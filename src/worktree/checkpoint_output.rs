//! The terminal and older commands share a local report. Project the saved
//! checkpoint and current write facts without changing the stored plan.
use serde_json::Value;
use std::path::Path;
use stw_model::checkpoint::{CheckpointItem, CheckpointOutput, Inspection};
use stw_model::{CommitId, Envelope, Next, Outcome, Repo};

fn path(report: &Value, key: &str, root: Option<&Path>) -> Option<String> {
    let path = Path::new(report.get(key)?.as_str()?);
    let shown = root.and_then(|r| path.strip_prefix(r).ok()).unwrap_or(path);
    Some(if shown.as_os_str().is_empty() {
        ".".to_string()
    } else {
        shown.to_string_lossy().into_owned()
    })
}

fn next_step(report: &Value) -> Option<Next> {
    use crate::oplog::undo_plan::shell_word;
    match report["next"].as_str()? {
        "checkpoint" => {
            let plan = &report["plan"];
            let task = shell_word(plan["task"].as_str()?);
            let mut command = format!("stw worktree checkpoint --task {task}");
            for name in plan["included"].as_array()? {
                command.push_str(" --include ");
                command.push_str(&shell_word(name.as_str()?));
            }
            command.push_str(" --apply-plan FILE");
            Some(Next {
                command,
                why: "save data.items[0].plan as FILE outside the worktree and recheck it before publishing".into(),
            })
        }
        "resume" => Some(Next {
            command: format!(
                "stw worktree resume {} DESTINATION",
                report["checkpoint"].as_str()?
            ),
            why: "restore this checkpoint into a new linked worktree at DESTINATION".into(),
        }),
        _ => None,
    }
}

pub(super) fn schema5(
    name: &str,
    report: &Value,
    repo: Option<&str>,
    root: Option<&Path>,
    dry_run: bool,
    code: u8,
) -> Value {
    let begun = report["_begun"] == true;
    let failed = code != crate::error::exit::OK;
    let outcome = match (failed, begun) {
        (true, true) => Outcome::Failed,
        (true, false) => Outcome::Refused,
        _ if name == "inspect" => Outcome::Shown,
        _ if dry_run => Outcome::Planned,
        _ => Outcome::Done,
    };
    let error = failed.then(|| stw_model::Error {
        code: report["_error_code"]
            .as_str()
            .unwrap_or("worktree-failed")
            .into(),
        message: report["blocker"]
            .as_str()
            .unwrap_or("worktree operation failed")
            .into(),
        repo: repo.map(|key| Repo(key.into())),
        next: report["error"]["next"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(|command| Next {
                command: command.into(),
                why: "retry after addressing the refusal".into(),
            })
            .into_iter()
            .collect(),
    });
    let row = || {
        let field = |key: &str| report[key].as_str().map(str::to_owned);
        let files = |key: &str| {
            report[key].as_array().map(|names| {
                names
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            })
        };
        let repo = Repo(repo.unwrap_or(".").into());
        let via = field("via").unwrap_or_else(|| "git".into());
        let base = field("base").map(CommitId);
        let checkpoint = field("checkpoint").map(CommitId);
        let published = report["published"].as_bool();
        let included = files("included");
        let omitted = files("omitted");
        if name == "inspect" {
            return serde_json::to_value(Inspection {
                repo,
                via,
                base: base.expect("inspection reads the base"),
                checkpoint: checkpoint.expect("inspection finds the checkpoint"),
                published: published.expect("inspection checks publication"),
                included: included.expect("inspection reads included paths"),
                omitted: omitted.expect("inspection reads omitted paths"),
            })
            .expect("inspection serializes");
        }
        serde_json::to_value(CheckpointOutput {
            items: vec![CheckpointItem {
                repo,
                dry_run,
                changes: vec![],
                via,
                base,
                checkpoint,
                published,
                included,
                omitted,
                plan: report
                    .get("plan")
                    .map(|v| serde_json::from_value(v.clone()).expect("validated checkpoint plan")),
                destination: path(report, "destination", root),
                marker: path(report, "marker", root),
                restored: report["restored"].as_bool(),
                incomplete: report["incomplete"].as_bool(),
            }],
        })
        .expect("checkpoint result serializes")
    };
    let data = (!matches!(outcome, Outcome::Refused)).then(row);
    let next = if failed {
        vec![]
    } else {
        next_step(report).into_iter().collect()
    };
    let envelope = Envelope {
        schema_version: 5,
        command: format!("worktree {name}"),
        outcome,
        data,
        writes: report["_writes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        operation: None,
        next,
        notices: vec![],
        error,
    };
    serde_json::to_value(envelope).expect("worktree result serializes")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn validate(doc: &Value) {
        let schema = stw_model::schema::checkpoint_output(doc["command"].as_str().unwrap(), true);
        let validator = jsonschema::validator_for(&schema).unwrap();
        let errors: Vec<_> = validator.iter_errors(doc).map(|e| e.to_string()).collect();
        assert!(errors.is_empty(), "{errors:?}: {doc}");
    }

    #[test]
    fn failed_after_started_writes_keeps_known_partial_state() {
        let report = json!({
            "via":"git", "outcome":"refused", "blocker":"publication raced",
            "_error_code":"worktree-failed", "_begun":true, "_writes":["objects"],
            "base":"a".repeat(40), "checkpoint":"b".repeat(40), "published":false,
            "included":[], "omitted":[]
        });
        let result = schema5(
            "checkpoint",
            &report,
            Some("."),
            Some(Path::new("/repo")),
            false,
            1,
        );
        validate(&result);
        assert_eq!(result["outcome"], "failed");
        assert_eq!(result["writes"], json!(["objects"]));
        assert_eq!(result["data"]["items"][0]["checkpoint"], "b".repeat(40));
        assert_eq!(result["data"]["items"][0]["published"], false);
        assert_eq!(result["error"]["message"], "publication raced");
    }

    #[test]
    fn resume_paths_are_relative_when_inside_the_repository() {
        let report = json!({
            "via":"git", "destination":"/repo/.worktrees/task",
            "marker":"/repo/.worktrees/task.stw-handoff-incomplete",
            "restored":true, "incomplete":false, "_writes":["file","worktree"]
        });
        let result = schema5(
            "resume",
            &report,
            Some("."),
            Some(Path::new("/repo")),
            false,
            0,
        );
        validate(&result);
        assert_eq!(result["data"]["items"][0]["destination"], ".worktrees/task");
        assert_eq!(
            result["data"]["items"][0]["marker"],
            ".worktrees/task.stw-handoff-incomplete"
        );
        assert_eq!(
            path(
                &json!({"destination":"/elsewhere/task"}),
                "destination",
                Some(Path::new("/repo"))
            )
            .as_deref(),
            Some("/elsewhere/task")
        );
    }
}
