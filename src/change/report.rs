//! Shared Change results and command output rendering.
use super::*;
use std::fmt::Write as _;

/// A refusal with the Change command's partial output and auto-save details.
pub(crate) type Refusal = crate::error::Refusal<Value, (Value, String)>;

pub(super) type Result<T> = std::result::Result<T, Refusal>;

impl Refusal {
    pub(crate) fn exit_code(&self) -> u8 {
        if self.exit == exit::USAGE && (!self.writes.is_empty() || self.failed) {
            exit::FAILED
        } else {
            self.exit
        }
    }

    pub(super) fn new(
        code: &'static str,
        message: impl Into<String>,
        next: impl Into<String>,
    ) -> Refusal {
        let failed = matches!(code, "unreadable-record" | "ref-unreadable");
        Refusal {
            object_writes_unknown: false,
            code,
            message: message.into(),
            next: next.into(),
            exit: if failed { exit::FAILED } else { exit::USAGE },
            failed,
            writes: Vec::new(),
            auto_save: None,
            partial: None,
            suggestion: None,
        }
    }

    pub(super) fn after_start(mut self) -> Refusal {
        self.exit = exit::FAILED;
        self.failed = true;
        self
    }

    pub(super) fn after_start_if(self, started: bool) -> Refusal {
        if started && self.exit == exit::USAGE {
            self.after_start()
        } else {
            self
        }
    }

    pub(super) fn usage(
        code: &'static str,
        message: impl Into<String>,
        next: impl Into<String>,
    ) -> Refusal {
        Refusal {
            exit: exit::USAGE,
            ..Refusal::new(code, message, next)
        }
    }

    pub(super) fn interrupted() -> Refusal {
        Refusal {
            exit: exit::INTERRUPTED,
            ..Refusal::new(
                "interrupted",
                "interrupted; no commit is lost",
                "stw change",
            )
        }
    }

    pub(super) fn failed(message: impl Into<String>) -> Refusal {
        Refusal {
            failed: true,
            exit: exit::FAILED,
            ..Refusal::new("failed", message, "stw change")
        }
    }
}

impl<E: std::error::Error + Send + Sync + 'static> From<E> for Refusal {
    fn from(e: E) -> Refusal {
        Refusal::failed(e.to_string())
    }
}

impl From<crate::error::Error> for Refusal {
    fn from(e: crate::error::Error) -> Refusal {
        let mut out = Refusal::failed(e.to_string());
        if e.kind() == crate::error::Kind::Usage {
            out.code = "usage";
            out.exit = exit::USAGE;
            out.failed = false;
        }
        out
    }
}

impl From<crate::commit_write::SignError> for Refusal {
    fn from(e: crate::commit_write::SignError) -> Refusal {
        let failed = e.started;
        let mut error = Refusal::new(e.code, e.message, e.next);
        if failed {
            error.failed = true;
            error.exit = exit::FAILED;
        }
        error
    }
}

/// The result of a command that went through.
pub(crate) struct Report {
    pub(super) outcome: &'static str,
    pub(super) writes: Vec<&'static str>,
    pub(crate) next: Vec<(String, String)>,
    /// The fields of this command.
    pub(crate) fields: Map<String, Value>,
    pub(crate) text: String,
    pub(super) patch: Option<Vec<u8>>,
}

impl Report {
    pub(super) fn new(outcome: &'static str) -> Report {
        Report {
            outcome,
            writes: Vec::new(),
            next: Vec::new(),
            fields: Map::new(),
            text: String::new(),
            patch: None,
        }
    }

    pub(super) fn field(&mut self, key: &str, value: Value) {
        self.fields.insert(key.to_string(), value);
    }

    pub(super) fn next(&mut self, command: impl Into<String>, why: impl Into<String>) {
        self.next.push((command.into(), why.into()));
    }
}

pub(super) fn document(
    command: &str,
    outcome: &str,
    writes: &[&str],
    next: &[(String, String)],
) -> Value {
    json!({
        "schema_version": 4,
        "command": command,
        "outcome": outcome,
        "writes": writes,
        "operation": null,
        "undo": null,
        "next": next.iter().map(|(c, w)| json!({"command": c, "why": w})).collect::<Vec<_>>(),
    })
}

pub(super) fn render_report(command: &str, json: bool, result: Result<Report>) -> u8 {
    // a line that a prefix lookup left for the person (D-31): the JSON document carries it as `notes`
    let notes = shortid::take_notes();
    if !json {
        for line in &notes {
            eprintln!("{line}");
        }
    }
    if json
        && (super::update::handles(command)
            || matches!(
                command,
                "message list"
                    | "message read"
                    | "message send"
                    | "message wait"
                    | "data read"
                    | "data list"
                    | "data append"
                    | "data fetch"
                    | "data push"
                    | "change show"
                    | "change list"
                    | "change path"
                    | "change land"
                    | "review status"
                    | "review inbox"
            ))
    {
        return render_change(command, result, notes);
    }
    match result {
        Ok(report) => {
            if json {
                let mut doc = document(command, report.outcome, &report.writes, &report.next);
                for (key, value) in report.fields {
                    doc[key] = value;
                }
                if !notes.is_empty() {
                    doc["notes"] = json!(notes);
                }
                print_json(&doc);
            } else {
                if let Some(bytes) = report.patch {
                    use std::io::Write;
                    let mut out = std::io::stdout().lock();
                    if let Err(error) = out.write_all(&bytes).and_then(|_| out.flush()) {
                        if error.kind() == std::io::ErrorKind::BrokenPipe {
                            return exit::OK;
                        }
                        eprintln!("cannot write patch: {error}");
                        return exit::FAILED;
                    }
                    return exit::OK;
                }
                let mut text = report.text;
                if !report.next.is_empty() {
                    text.push_str("\nnext\n");
                    for (command, why) in &report.next {
                        let _ = writeln!(text, "{}", crate::output::next_line(command, why));
                    }
                }
                print!("{text}");
            }
            exit::OK
        }
        Err(refusal) => {
            if json {
                let outcome = if refusal.failed { "failed" } else { "refused" };
                let next = [(refusal.next.clone(), "see the error".to_string())];
                let mut doc = document(command, outcome, &refusal.writes, &next);
                doc["error"] =
                    json!({"code": refusal.code, "message": refusal.message, "next": refusal.next});
                if !notes.is_empty() {
                    doc["notes"] = json!(notes);
                }
                if let Some((row, _)) = &refusal.auto_save {
                    doc["auto_save"] = row.clone();
                }
                print_json(&doc);
            } else {
                if let Some((_, line)) = &refusal.auto_save {
                    eprint!("{line}");
                }
                eprintln!(
                    "error: {}: {}\nnext:  {}",
                    refusal.code, refusal.message, refusal.next
                );
            }
            refusal.exit_code()
        }
    }
}

fn render_change(command: &str, result: Result<Report>, notes: Vec<String>) -> u8 {
    let (report, code) = change_document(command, result, notes);
    crate::output::print_report(&report);
    code
}

pub(super) fn change_document(
    command: &str,
    result: Result<Report>,
    notes: Vec<String>,
) -> (stw_model::Envelope<Value>, u8) {
    use stw_model::{Envelope, Next, Notice, Outcome};
    let mut report = Envelope {
        schema_version: 5,
        command: command.into(),
        outcome: Outcome::Shown,
        data: None,
        writes: vec![],
        operation: None,
        next: vec![],
        notices: notes
            .into_iter()
            .map(|message| Notice {
                code: "short-id".into(),
                message,
                source: command.into(),
                repos: vec![],
                changes: vec![],
                count: None,
            })
            .collect(),
        error: None,
    };
    if command.starts_with("message ") {
        report.notices.push(Notice {
            code: "message-trust".into(),
            message: super::message::NOTICE.into(),
            source: command.into(),
            repos: vec![],
            changes: vec![],
            count: None,
        });
    }
    let code = match result {
        Ok(mut success) => {
            if command.starts_with("data ") || command.starts_with("message ") {
                report.outcome = match success.outcome {
                    _ if command == "message list" => Outcome::Listed,
                    "listed" => Outcome::Listed,
                    "done" => Outcome::Done,
                    _ => Outcome::Shown,
                };
            }
            if matches!(command, "change list" | "review status" | "review inbox") {
                report.outcome = Outcome::Listed
            }
            if command == "change land" {
                report.outcome = if success.outcome == "planned" {
                    Outcome::Planned
                } else {
                    Outcome::Done
                };
            }
            if super::update::handles(command) {
                report.outcome = match success.outcome {
                    "planned" => Outcome::Planned,
                    "shown" => Outcome::Shown,
                    "listed" => Outcome::Listed,
                    "unchanged" => Outcome::Ok,
                    "opened" => Outcome::Opened,
                    "aborted" => Outcome::Aborted,
                    _ => Outcome::Done,
                };
                report.operation = success
                    .fields
                    .get("operation")
                    .and_then(Value::as_str)
                    .map(|id| stw_model::OperationId(id.into()));
                if let Some(undo) = success.fields.get("undo").and_then(Value::as_str) {
                    success
                        .next
                        .insert(0, (undo.into(), "undo this operation".into()));
                }
                report
                    .notices
                    .extend(super::update::notices(command, &success.fields));
            }
            report.writes = success.writes.into_iter().map(String::from).collect();
            for id in success.fields.get("lookup").unwrap_or(&Value::Null)["unreadable"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                report.notices.push(Notice {
                    code: "unreadable-record".into(),
                    message: format!("Cannot read Change {id} during lookup"),
                    source: command.into(),
                    repos: vec![],
                    changes: vec![stw_model::ChangeId(id.into())],
                    count: None,
                });
            }
            for finding in success
                .fields
                .get("findings")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                report.notices.push(stw_model::Notice {
                    code: finding["code"].as_str().unwrap_or("record-warning").into(),
                    message: finding["message"].as_str().unwrap_or_default().into(),
                    source: command.into(),
                    repos: vec![],
                    changes: finding["id"]
                        .as_str()
                        .map(|id| stw_model::ChangeId(id.into()))
                        .into_iter()
                        .collect(),
                    count: None,
                });
            }
            for message in success
                .fields
                .get("warnings")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                report.notices.push(stw_model::Notice {
                    code: "warning".into(),
                    message: message.into(),
                    source: command.into(),
                    repos: vec![],
                    changes: vec![],
                    count: None,
                });
            }
            for id in success
                .fields
                .get("ignored")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                report.notices.push(stw_model::Notice {
                    code: "ignored-label".into(),
                    message: "ignored the historical Verified label".into(),
                    source: command.into(),
                    repos: vec![],
                    changes: vec![stw_model::ChangeId(id.into())],
                    count: None,
                });
            }
            report.data = success.fields.remove("data");
            report.next = success
                .next
                .into_iter()
                .map(|(command, why)| Next { command, why })
                .collect();
            exit::OK
        }
        Err(error) => {
            let code = error.exit_code();
            report.data = error.partial.map(|value| *value);
            report.writes = error.writes.into_iter().map(String::from).collect();
            report.outcome = if error.failed {
                Outcome::Failed
            } else {
                Outcome::Refused
            };
            let next = Next {
                command: error.next,
                why: "see the error".into(),
            };
            report.error = Some(stw_model::Error {
                code: error.code.into(),
                message: error.message,
                next: vec![next],
                repo: None,
            });
            code
        }
    };
    (report, code)
}

#[cfg(test)]
mod shared_refusal_tests {
    #[test]
    fn usage_error_before_writes_exits_two() {
        let error = super::Refusal::from(crate::error::Error::usage("bad arguments"));
        assert_eq!(super::render_change("change save", Err(error), vec![]), 2);
    }

    #[test]
    fn change_uses_the_shared_refusal_type() {
        fn shared(_: &crate::error::Refusal<serde_json::Value, (serde_json::Value, String)>) {}
        shared(&super::Refusal::new(
            "no-change",
            "no change",
            "stw change list",
        ));
    }
}
