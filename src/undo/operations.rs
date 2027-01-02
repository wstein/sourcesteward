//! Schema 5 projection of the clone-local operations journal.
use crate::journal::{Record, STATE_COMPLETED, STATE_FAILED, STATE_PREPARED};
use stw_model::history::{ChangedRef, Operation, Operations, State};
use stw_model::{CommitId, Envelope, Known, Notice, OperationId, Outcome, Reason, RefName, Repo};

fn state(value: &str) -> Option<State> {
    match value {
        STATE_PREPARED => Some(State::Prepared),
        STATE_COMPLETED => Some(State::Completed),
        STATE_FAILED => Some(State::Failed),
        _ => None,
    }
}

// This is an observation, not an undo preflight. Unknown keeps it from promising
// that refs, worktree state and later records will still permit an undo.
fn can_undo(record: &Record, records: &[Record]) -> &'static str {
    if record.state == STATE_PREPARED {
        return "unfinished";
    }
    if record.state != STATE_COMPLETED {
        return "unknown";
    }
    if record.is_undo() {
        return if record.command == "undo" {
            "redo-only"
        } else {
            "undo-of-undo"
        };
    }
    if !record.undone_by.is_empty() {
        return match records.iter().find(|r| r.id == record.undone_by) {
            Some(undo)
                if undo.command == "undo"
                    && undo.undo_of == record.id
                    && undo.state == STATE_COMPLETED
                    && undo.undone_by.is_empty() =>
            {
                "already-undone"
            }
            _ => "unknown",
        };
    }
    if record.refs.is_empty() {
        return "nothing-to-undo";
    }
    "unknown"
}

/// Journal text as it is printed: the stored record stays as it is.
fn shown(text: &str) -> String {
    crate::git_runner::redact(text, &[])
}

fn project(
    record: &Record,
    records: &[Record],
    common: &std::path::Path,
    repo: &Repo,
) -> Option<Operation> {
    let refs = record
        .refs
        .iter()
        .map(|r| {
            Some(ChangedRef {
                r#ref: RefName(r.name.clone()),
                before: r.before.clone().map(CommitId),
                after: r.after.clone().map(CommitId),
                state: state(&r.state)?,
                files: if r.moved { "moved" } else { "untouched" }.into(),
                kind: r.kind.map(|kind| kind.name().to_owned()),
            })
        })
        .collect::<Option<Vec<_>>>()?;
    let nonempty = |s: &str| (!s.is_empty()).then(|| OperationId(s.to_owned()));
    Some(Operation {
        id: OperationId(record.id.clone()),
        repo: repo.clone(),
        worktree: crate::oplog::worktree_key(common, &record.worktree),
        command: record.command.clone(),
        args: record.args.iter().map(|arg| shown(arg)).collect(),
        at: stw_model::history::operation_time(&record.started, record.started_us),
        by: match &record.by {
            Some(by) => Known::Ok { value: by.clone() },
            None => Known::Unknown {
                reason: Reason::NotRecorded,
            },
        },
        state: state(&record.state)?,
        refs,
        can_undo: can_undo(record, records).into(),
        undone_by: nonempty(&record.undone_by),
        undo_of: nonempty(&record.undo_of),
        notes: record.notes.iter().map(|note| shown(note)).collect(),
    })
}

pub(super) fn report(
    repo: &gix::Repository,
    records: &[Record],
    shown: &[Record],
    damaged: &[String],
) -> Envelope<Operations> {
    let common = std::fs::canonicalize(repo.common_dir())
        .unwrap_or_else(|_| repo.common_dir().to_path_buf());
    let key = Repo(crate::oplog::repo_key(&common));
    let mut notices = Vec::new();
    let mut items = Vec::new();
    if shown.len() < records.len() {
        notices.push(Notice {
            code: "operation-limit".into(),
            message: "Only the newest operations were requested.".into(),
            source: "journal".into(),
            repos: vec![key.clone()],
            changes: vec![],
            count: Some((records.len() - shown.len()) as u64),
        });
    }
    for record in shown {
        match project(record, records, &common, &key) {
            Some(item) => {
                if item.at.is_none() {
                    notices.push(Notice {
                        code: "time-unknown".into(),
                        message: format!("operation {} has no valid recorded time", record.id),
                        source: "journal".into(),
                        repos: vec![key.clone()],
                        changes: vec![],
                        count: Some(1),
                    });
                }
                items.push(item);
            }
            None => notices.push(Notice {
                code: "journal-record-invalid".into(),
                message: format!("operation {} has an unknown state", record.id),
                source: "journal".into(),
                repos: vec![key.clone()],
                changes: vec![],
                count: Some(1),
            }),
        }
    }
    for detail in damaged {
        notices.push(Notice {
            code: "journal-record-damaged".into(),
            message: detail.clone(),
            source: "journal".into(),
            repos: vec![key.clone()],
            changes: vec![],
            count: Some(1),
        });
    }
    items.sort_by(|a, b| a.id.0.cmp(&b.id.0));
    Envelope {
        schema_version: 5,
        command: "oplog operations".into(),
        outcome: Outcome::Listed,
        data: Some(Operations {
            items,
            next_cursor: None,
            total: Some((records.len() + damaged.len()) as u64),
        }),
        writes: vec![],
        operation: None,
        next: vec![],
        notices,
        error: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::journal::RefChange;
    use serde_json::{json, Value};

    fn record() -> Record {
        Record {
            id: "tidy-20261111T125456Z-aaaa".into(),
            command: "tidy".into(),
            by: Some("reviewer".into()),
            args: vec!["--dry-run".into()],
            started: "2026-11-11T13:54:56+01:00".into(),
            started_us: 0,
            version: "old".into(),
            worktree: String::new(),
            change: String::new(),
            state: STATE_COMPLETED.into(),
            refs: vec![RefChange {
                n: 1,
                name: "refs/heads/main".into(),
                before: Some("a".repeat(40)),
                after: Some("b".repeat(40)),
                state: STATE_COMPLETED.into(),
                moved: true,
                worktree: String::new(),
                kind: None,
            }],
            notes: vec!["kept".into()],
            undo_of: String::new(),
            undone_by: String::new(),
        }
    }

    fn output(records: &[Record], shown: &[Record], damaged: &[String]) -> Value {
        let d = tempfile::tempdir().unwrap();
        let repo = gix::init(d.path()).unwrap();
        let value = serde_json::to_value(report(&repo, records, shown, damaged)).unwrap();
        let schema = stw_model::schema::oplog_operations(true);
        let validator = jsonschema::validator_for(&schema).unwrap();
        let errors: Vec<_> = validator
            .iter_errors(&value)
            .map(|e| e.to_string())
            .collect();
        assert!(errors.is_empty(), "{errors:?}: {value}");
        value
    }

    #[test]
    fn addresses_are_printed_without_their_parameters() {
        let mut record = record();
        record.args = vec!["https://host/x?key=zzz".into()];
        record.notes = vec!["pushed to https://host/x?key=zzz".into()];
        let v = output(
            std::slice::from_ref(&record),
            std::slice::from_ref(&record),
            &[],
        );
        let item = &v["data"]["items"][0];
        assert_eq!(item["args"], json!(["https://host/x?key=***"]));
        assert_eq!(item["notes"], json!(["pushed to https://host/x?key=***"]));
    }

    #[test]
    fn projects_complete_record_and_utc_time() {
        let mut record = record();
        record.refs[0].kind = Some(crate::journal::RefKind::Branch);
        let mut legacy_ref = record.refs[0].clone();
        legacy_ref.kind = None;
        legacy_ref.moved = false;
        record.refs.push(legacy_ref);
        let v = output(
            std::slice::from_ref(&record),
            std::slice::from_ref(&record),
            &[],
        );
        let item = &v["data"]["items"][0];
        assert_eq!(v["schema_version"], 5);
        assert_eq!(v["outcome"], "listed");
        assert_eq!(v["data"]["total"], 1);
        assert_eq!(item["repo"], ".");
        assert!(item["worktree"].is_null());
        assert_eq!(item["at"], "2026-11-11T12:54:56Z");
        assert_eq!(item["by"], json!({"state":"ok","value":"reviewer"}));
        assert_eq!(item["args"], json!(["--dry-run"]));
        assert_eq!(item["refs"][0]["ref"], "refs/heads/main");
        assert_eq!(item["refs"][0]["before"], "a".repeat(40));
        assert_eq!(item["refs"][0]["after"], "b".repeat(40));
        assert_eq!(item["refs"][0]["state"], "completed");
        assert_eq!(item["refs"][0]["files"], "moved");
        assert_eq!(item["refs"][0]["kind"], "branch");
        assert!(item["refs"][1]["kind"].is_null());
        assert_eq!(item["refs"][1]["files"], "untouched");
        assert_eq!(item["can_undo"], "unknown");
        assert_eq!(item["notes"], json!(["kept"]));
        assert!(item.get("yours").is_none());
    }

    #[test]
    fn missing_time_and_invalid_state_are_not_invented() {
        let mut missing = record();
        missing.started = "invalid".into();
        missing.started_us = 0;
        missing.by = None;
        let v = output(
            std::slice::from_ref(&missing),
            std::slice::from_ref(&missing),
            &[],
        );
        assert!(v["data"]["items"][0]["at"].is_null());
        assert_eq!(
            v["data"]["items"][0]["by"],
            json!({"state":"unknown","reason":"not-recorded"})
        );
        assert_eq!(v["notices"][0]["code"], "time-unknown");
        missing.state = "unexpected".into();
        let v = output(
            std::slice::from_ref(&missing),
            std::slice::from_ref(&missing),
            &["damaged record".into()],
        );
        assert_eq!(v["data"]["total"], 2);
        assert_eq!(v["data"]["items"], json!([]));
        assert_eq!(v["notices"][0]["code"], "journal-record-invalid");
        assert_eq!(v["notices"][1]["code"], "journal-record-damaged");
    }

    #[test]
    fn microsecond_timestamp_is_used_when_started_is_invalid() {
        let mut operation = record();
        operation.started = "invalid".into();
        operation.started_us = 1_794_401_696_000_001;
        let v = output(
            std::slice::from_ref(&operation),
            std::slice::from_ref(&operation),
            &[],
        );
        assert_eq!(v["data"]["items"][0]["at"], "2026-11-11T12:54:56.000001Z");
        assert_eq!(v["notices"], json!([]));
    }

    #[test]
    fn undo_advice_does_not_infer_missing_links() {
        let mut operation = record();
        assert_eq!(can_undo(&operation, &[]), "unknown");
        operation.undone_by = "missing".into();
        assert_eq!(can_undo(&operation, &[]), "unknown");
        let mut undo = record();
        undo.id = "missing".into();
        undo.command = "undo".into();
        undo.undo_of = operation.id.clone();
        assert_eq!(can_undo(&operation, &[undo]), "already-undone");
        let mut undo = record();
        undo.id = "missing".into();
        undo.command = "undo".into();
        undo.undo_of = operation.id.clone();
        undo.undone_by = "redo".into();
        assert_eq!(can_undo(&operation, &[undo]), "unknown");
        operation.state = STATE_PREPARED.into();
        assert_eq!(can_undo(&operation, &[]), "unfinished");
        operation.state = STATE_COMPLETED.into();
        operation.command = "undo".into();
        operation.undo_of = "older".into();
        assert_eq!(can_undo(&operation, &[]), "redo-only");
        operation.command = "redo".into();
        assert_eq!(can_undo(&operation, &[]), "undo-of-undo");
        operation.undo_of.clear();
        operation.undone_by.clear();
        operation.refs.clear();
        assert_eq!(can_undo(&operation, &[]), "nothing-to-undo");
    }
}
