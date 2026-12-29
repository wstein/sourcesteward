//! Schema 5 for undo and redo. Ref moves include branches and journal metadata,
//! while changes describe only the stands that actually move.
use super::{values, Cmd, Kind, Plan, Refusal, Report, UndoArgs};
use stw_model::return_report::{ReturnResult, ReturnedRef, Returns};
use stw_model::{
    ChangeId, CommitId, Envelope, Error, Next, OperationId, Outcome, Repo, WrittenChange,
};

pub(super) fn refs(plan: &Plan) -> Vec<ReturnedRef> {
    plan.steps
        .iter()
        .map(|s| {
            let (from, to) = values(plan, s);
            ReturnedRef {
                r#ref: stw_model::RefName(s.entry.name.clone()),
                from: from.map(CommitId),
                to: if s.left.is_some() {
                    s.current.clone()
                } else {
                    to
                }
                .map(CommitId),
                files: if matches!(s.kind, Kind::RefOnly) {
                    "unchanged"
                } else {
                    "moved"
                }
                .into(),
                already: s.done && s.left.is_none(),
                left: s.left.map(String::from),
            }
        })
        .collect()
}

pub(super) fn changes(plan: &Plan, refs: &[ReturnedRef]) -> Vec<WrittenChange> {
    plan.steps
        .iter()
        .zip(refs)
        .filter(|(_, r)| !r.already && r.left.is_none() && r.from != r.to)
        .filter_map(|(step, r)| {
            let id = crate::change::stand_change(&step.entry.name).or_else(|| {
                plan.stands
                    .iter()
                    .find(|(path, _)| {
                        step.entry.name == "HEAD"
                            && (path.is_empty() || path == &step.entry.worktree)
                    })
                    .map(|(_, stand)| stand.cid.as_str())
            })?;
            Some(WrittenChange {
                change: ChangeId(id.to_owned()),
                before: r.from.clone(),
                after: r.to.clone(),
                base: None,
                patch_set: None,
            })
        })
        .collect()
}

/// A held journal ref is a local write, but not a branch movement.
/// An interrupted invocation reports only steps completed by this invocation.
pub(super) struct Progress {
    operation: String,
    holds: bool,
    pub journal: bool,
    pub moved: Vec<bool>,
    pub files: Vec<bool>,
}

impl Progress {
    pub(super) fn new(plan: &Plan, record: &super::Record) -> Self {
        Self {
            operation: record.id.clone(),
            holds: plan.resume.is_none() && record.refs.iter().any(|e| e.before.is_some()),
            journal: plan.resume.is_none(),
            moved: vec![false; plan.steps.len()],
            files: vec![false; plan.steps.len()],
        }
    }

    pub(super) fn failure(self, plan: &Plan) -> Option<Box<Report>> {
        let mut rep = super::report("failed", Some(self.operation), plan, String::new());
        rep.published_differs = None;
        for (i, row) in rep.refs.iter_mut().enumerate() {
            if !self.moved[i] || row.already || row.left.is_some() || row.from == row.to {
                row.left = Some("not moved".into());
            }
            if matches!(plan.steps[i].kind, Kind::Stand(_)) && !self.files[i] {
                row.files = "unchanged".into();
            }
        }
        rep.changes = changes(plan, &rep.refs);
        rep.refs.retain(|row| row.left.is_none());
        if self.holds || !rep.refs.is_empty() {
            rep.writes.push("local-ref");
        }
        if self.journal || rep.refs.iter().any(|r| r.files == "moved") {
            rep.writes.push("file");
        }
        (!rep.writes.is_empty()).then(|| Box::new(rep))
    }
}

fn item(repo: Repo, dry_run: bool, mut rep: Report) -> ReturnResult {
    ReturnResult {
        repo,
        dry_run,
        changes: rep.changes,
        target: OperationId(rep.target),
        target_command: rep.target_command,
        refs: rep.refs,
        not_undone: rep.not_undone,
        published_differs: rep.published_differs,
        autostash: rep
            .fields
            .remove("autostash")
            .map(|rows| serde_json::from_value(rows).expect("return pins"))
            .unwrap_or_default(),
    }
}

pub(super) fn emit(
    cmd: Cmd,
    args: &UndoArgs,
    repo: Option<Repo>,
    result: Result<Report, Refusal>,
) -> u8 {
    let mut doc = Envelope::<Returns> {
        schema_version: 5,
        command: cmd.name().into(),
        outcome: Outcome::Refused,
        data: None,
        writes: vec![],
        operation: None,
        next: vec![],
        notices: vec![],
        error: None,
    };
    let status = match result {
        Ok(mut rep) => {
            doc.outcome = match rep.outcome {
                "planned" => Outcome::Planned,
                "unchanged" => Outcome::Ok,
                "aborted" => Outcome::Aborted,
                _ => Outcome::Done,
            };
            doc.writes = rep.writes.drain(..).map(String::from).collect();
            doc.operation = rep.operation.take().map(OperationId);
            doc.next = rep
                .next
                .drain(..)
                .map(|(command, why)| Next { command, why })
                .collect();
            doc.data = Some(Returns {
                items: vec![item(repo.expect("resolved repository"), args.dry_run, rep)],
            });
            crate::error::exit::OK
        }
        Err(r) => {
            if r.object_writes_unknown {
                doc.notices.push(stw_model::Notice {
                    code: crate::error::OBJECT_WRITES_UNKNOWN.into(),
                    message: crate::error::OBJECT_WRITES_UNKNOWN_MESSAGE.into(),
                    source: cmd.name().into(),
                    repos: repo.clone().into_iter().collect(),
                    changes: vec![],
                    count: None,
                });
            }
            if let Some(mut partial) = r.partial {
                doc.outcome = Outcome::Failed;
                doc.writes = partial.writes.drain(..).map(String::from).collect();
                doc.operation = partial.operation.take().map(OperationId);
                doc.data = Some(Returns {
                    items: vec![item(
                        repo.clone().expect("prepared repository"),
                        false,
                        *partial,
                    )],
                });
            } else if r.exit == crate::error::exit::FAILED {
                doc.outcome = Outcome::Failed;
            }
            doc.error = Some(Error {
                code: r.code.into(),
                message: r.message,
                next: vec![Next {
                    command: r.next,
                    why: "inspect the operation or resolve the refusal".into(),
                }],
                repo,
            });
            r.exit
        }
    };
    crate::output::print_report(&doc);
    status
}
