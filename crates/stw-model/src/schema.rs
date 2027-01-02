//! Generate the public wire schemas and the closed producer contract.
use super::*;
use serde_json::{json, Value};

fn visit(value: &mut Value, closed: bool) {
    match value {
        Value::Object(map) => {
            if let Some(fields) = map.get("properties").and_then(Value::as_object) {
                let mut required: Vec<_> = fields
                    .keys()
                    .filter(|k| {
                        let optional_scan = fields.contains_key("paths")
                            && matches!(k.as_str(), "depth" | "limit" | "timeout");
                        let optional_stack = fields.contains_key("worktrees")
                            && matches!(k.as_str(), "kind" | "depth" | "stack");
                        let optional_task = fields.contains_key("reply_to")
                            && fields.contains_key("read_by")
                            && k.as_str() == "task";
                        let optional_evidence = fields.contains_key("comment_id")
                            && fields.contains_key("review_id")
                            && matches!(k.as_str(), "comment_id" | "review_id");
                        !matches!(k.as_str(), "path_bytes" | "repo_bytes")
                            && !optional_scan
                            && !optional_stack
                            && !optional_evidence
                            && !optional_task
                    })
                    .cloned()
                    .collect();
                required.sort();
                map.insert("required".into(), json!(required));
                if closed {
                    map.insert("additionalProperties".into(), json!(false));
                }
            }
            if !closed {
                if let Some(alternatives) = map.remove("oneOf") {
                    map.insert("anyOf".into(), alternatives);
                }
                // A public reader may encounter a new discriminator or enum string.
                if let Some(values) = map.remove("enum") {
                    map.insert("examples".into(), values);
                }
                if let Some(tag) = map.remove("const") {
                    map.insert("examples".into(), json!([tag]));
                }
            }
            for child in map.values_mut() {
                visit(child, closed);
            }
        }
        Value::Array(values) => {
            for child in values {
                visit(child, closed);
            }
        }
        _ => {}
    }
}

fn generate<T: JsonSchema>(closed: bool) -> Value {
    let mut schema = serde_json::to_value(schemars::schema_for!(T)).unwrap();
    visit(&mut schema, closed);
    schema.sort_all_objects();
    schema
}

fn output<T: JsonSchema>(command: &str, closed: bool) -> Value {
    let mut root = generate::<Envelope<T>>(closed);
    root["properties"]["command"] = json!({"const":command});
    root.sort_all_objects();
    root
}

pub fn return_report(command: &str, closed: bool) -> Value {
    output::<return_report::Returns>(command, closed)
}

pub fn hooks_output(command: &str, closed: bool) -> Value {
    match command {
        "oplog hooks status" => output::<hooks::HooksData>(command, closed),
        _ => output::<hooks::HookWrites>(command, closed),
    }
}

pub fn oplog_timeline(closed: bool) -> Value {
    output::<history::Timeline>("oplog timeline", closed)
}

pub fn oplog_evolog(closed: bool) -> Value {
    output::<history::Evolog>("oplog evolog", closed)
}

pub fn oplog_operations(closed: bool) -> Value {
    output::<history::Operations>("oplog operations", closed)
}

pub fn data_output(command: &str, closed: bool) -> Value {
    match command {
        "data list" => output::<data::DataList>(command, closed),
        "data read" => output::<data::DataRead>(command, closed),
        "data append" => output::<data::DataWrite>(command, closed),
        "data fetch" => output::<data::DataWrite>(command, closed),
        "data push" => output::<data::DataWrite>(command, closed),
        _ => unreachable!(),
    }
}

pub fn message_output(command: &str, closed: bool) -> Value {
    match command {
        "message wake" => output::<message::Wakes>(command, closed),
        "message list" | "message wait" => output::<Page<message::Message>>(command, closed),
        _ => output::<message::MessageWrites>(command, closed),
    }
}

pub fn watch_output(command: &str, closed: bool) -> Value {
    match command {
        "watch status" => output::<watch::Status>(command, closed),
        _ => output::<watch::Event>(command, closed),
    }
}

pub fn setup_output(command: &str, closed: bool) -> Value {
    match command {
        "clone" => output::<setup::Clones>(command, closed),
        "repo bump" => output::<setup::Bumps>(command, closed),
        _ => unreachable!(),
    }
}

pub fn checkpoint_output(command: &str, closed: bool) -> Value {
    match command {
        "worktree inspect" => output::<checkpoint::Inspection>(command, closed),
        _ => output::<checkpoint::CheckpointOutput>(command, closed),
    }
}

pub fn ci(closed: bool) -> Value {
    output::<Ci>("ci", closed)
}

/// The same contract serves published schema files and closed producer tests.
pub fn change_show(closed: bool) -> Value {
    output::<change::ShowChange>("change show", closed)
}

/// Workspace and local status use the same command envelope.
pub fn status(closed: bool) -> Value {
    output::<repository::StatusResponse>("status", closed)
}

pub fn web_overview(closed: bool) -> Value {
    generate::<web::Overview>(closed)
}
pub fn web_work_items(closed: bool) -> Value {
    generate::<web::WebWorkItems>(closed)
}
pub fn web_work_item(closed: bool) -> Value {
    generate::<web::WebWorkItemPage>(closed)
}
pub fn web_task_items(closed: bool) -> Value {
    generate::<web::WebTaskItems>(closed)
}
pub fn web_task(closed: bool) -> Value {
    generate::<web::WebTaskPage>(closed)
}
pub fn web_commit(closed: bool) -> Value {
    generate::<web::WebCommitPage>(closed)
}
pub fn web_records(closed: bool) -> Value {
    generate::<web::WebRecords>(closed)
}
pub fn web_record(closed: bool) -> Value {
    generate::<web::WebRecordPage>(closed)
}
pub fn web_tree(closed: bool) -> Value {
    generate::<web::WebTree>(closed)
}
pub fn web_content(closed: bool) -> Value {
    generate::<web::WebContent>(closed)
}
pub fn web_annotation(closed: bool) -> Value {
    generate::<web::WebAnnotation>(closed)
}
pub fn web_history(closed: bool) -> Value {
    generate::<web::WebHistory>(closed)
}
pub fn web_ends(closed: bool) -> Value {
    generate::<web::WebEnds>(closed)
}
pub fn web_diff(closed: bool) -> Value {
    generate::<web::WebDiff>(closed)
}

pub fn files() -> Vec<(&'static str, Value)> {
    vec![
        ("cli/5/data-list.json", data_output("data list", false)),
        ("cli/5/data-read.json", data_output("data read", false)),
        ("cli/5/data-append.json", data_output("data append", false)),
        ("cli/5/data-fetch.json", data_output("data fetch", false)),
        ("cli/5/data-push.json", data_output("data push", false)),
        ("model/1/decision.json", generate::<data::Decision>(false)),
        ("model/1/nit.json", generate::<data::Nit>(false)),
        ("cli/5/clone.json", setup_output("clone", false)),
        ("cli/5/repo-bump.json", setup_output("repo bump", false)),
        (
            "cli/5/worktree-inspect.json",
            checkpoint_output("worktree inspect", false),
        ),
        (
            "cli/5/worktree-resume.json",
            checkpoint_output("worktree resume", false),
        ),
        (
            "cli/5/worktree-checkpoint.json",
            checkpoint_output("worktree checkpoint", false),
        ),
        ("model/1/message.json", generate::<message::Message>(false)),
        (
            "cli/5/message-wake.json",
            message_output("message wake", false),
        ),
        (
            "cli/5/message-send.json",
            message_output("message send", false),
        ),
        (
            "cli/5/message-read.json",
            message_output("message read", false),
        ),
        (
            "cli/5/message-list.json",
            message_output("message list", false),
        ),
        (
            "cli/5/message-wait.json",
            message_output("message wait", false),
        ),
        ("cli/5/watch.json", watch_output("watch", false)),
        (
            "cli/5/watch-status.json",
            watch_output("watch status", false),
        ),
        ("model/1/commit.json", generate::<inspection::Commit>(false)),
        (
            "model/1/commit-brief.json",
            generate::<inspection::CommitBrief>(false),
        ),
        (
            "model/1/commit-item.json",
            generate::<inspection::CommitItem>(false),
        ),
        (
            "model/1/file-change.json",
            generate::<inspection::FileChange>(false),
        ),
        ("model/1/diff.json", generate::<inspection::Diff>(false)),
        (
            "model/1/operation.json",
            generate::<history::Operation>(false),
        ),
        ("cli/5/oplog-timeline.json", oplog_timeline(false)),
        ("cli/5/oplog-evolog.json", oplog_evolog(false)),
        ("model/1/step.json", generate::<history::Step>(false)),
        ("cli/5/undo.json", return_report("undo", false)),
        ("cli/5/redo.json", return_report("redo", false)),
        ("cli/5/oplog-operations.json", oplog_operations(false)),
        ("model/1/error.json", generate::<Error>(false)),
        ("model/1/write-result.json", generate::<WriteResult>(false)),
        ("model/1/actor.json", generate::<Actor>(false)),
        ("model/1/path.json", generate::<FilePath>(false)),
        ("model/1/page.json", generate::<Page<Repo>>(false)),
        (
            "cli/5/oplog-hooks-status.json",
            hooks_output("oplog hooks status", false),
        ),
        (
            "cli/5/oplog-hooks-install.json",
            hooks_output("oplog hooks install", false),
        ),
        (
            "cli/5/oplog-hooks-uninstall.json",
            hooks_output("oplog hooks uninstall", false),
        ),
        ("cli/5/ci.json", ci(false)),
        ("cli/5/status.json", status(false)),
        ("api/1/overview.json", web_overview(false)),
        ("api/1/task.json", web_task(false)),
        ("api/1/work-items.json", web_work_items(false)),
        ("api/1/work-item.json", web_work_item(false)),
        ("api/1/task-items.json", web_task_items(false)),
        ("api/1/commit.json", web_commit(false)),
        ("api/1/diff.json", web_diff(false)),
        ("api/1/ends.json", web_ends(false)),
        ("api/1/records.json", web_records(false)),
        ("api/1/record.json", web_record(false)),
        ("api/1/tree.json", web_tree(false)),
        ("api/1/content.json", web_content(false)),
        ("api/1/annotate.json", web_annotation(false)),
        ("api/1/history.json", web_history(false)),
        (
            "model/1/repository.json",
            generate::<repository::Repository>(false),
        ),
        (
            "model/1/worktree.json",
            generate::<repository::Worktree>(false),
        ),
        ("model/1/issue.json", generate::<repository::Issue>(false)),
        (
            "model/1/pull-request.json",
            generate::<repository::PullRequest>(false),
        ),
        ("model/1/change.json", generate::<change::Change>(false)),
        (
            "model/1/change-item.json",
            generate::<change::ChangeItem>(false),
        ),
        (
            "model/1/patch-set.json",
            generate::<change::PatchSet>(false),
        ),
        ("model/1/vote.json", generate::<change::Vote>(false)),
        ("model/1/finding.json", generate::<change::Finding>(false)),
        ("model/1/claim.json", generate::<change::Claim>(false)),
        ("model/1/landing.json", generate::<change::Landing>(false)),
        ("model/1/target.json", generate::<change::Target>(false)),
        ("cli/5/change-show.json", change_show(false)),
        (
            "cli/5/change-set.json",
            output::<update::Updates<update::Set>>("change set", false),
        ),
        (
            "cli/5/change-save.json",
            output::<update::Updates<update::Save>>("change save", false),
        ),
        (
            "cli/5/change-repair.json",
            output::<update::Updates<update::Repair>>("change repair", false),
        ),
        (
            "cli/5/change-hook-status.json",
            output::<update::HookOutput>("change hook status", false),
        ),
        (
            "cli/5/change-hook-install.json",
            output::<update::HookOutput>("change hook install", false),
        ),
        (
            "cli/5/change-hook-remove.json",
            output::<update::HookOutput>("change hook remove", false),
        ),
        (
            "cli/5/change-label.json",
            output::<update::Updates<update::Label>>("change label", false),
        ),
        (
            "cli/5/change-recover.json",
            output::<update::RecoveryOutput>("change recover", false),
        ),
        (
            "cli/5/change-resolve.json",
            output::<update::Updates<update::Resolve>>("change resolve", false),
        ),
        (
            "cli/5/change-reconcile.json",
            output::<update::Reconcile>("change reconcile", false),
        ),
        (
            "cli/5/change-abandon.json",
            output::<update::Updates<update::Abandon>>("change abandon", false),
        ),
        (
            "cli/5/change-reopen.json",
            output::<update::Updates<update::Reopen>>("change reopen", false),
        ),
        (
            "cli/5/review-comment.json",
            output::<update::Updates<update::Comment>>("review comment", false),
        ),
        (
            "cli/5/review-resolve.json",
            output::<update::Updates<update::Comment>>("review resolve", false),
        ),
        (
            "cli/5/review-abandon.json",
            output::<update::Updates<update::ReviewAbandon>>("review abandon", false),
        ),
        (
            "cli/5/change-path.json",
            output::<change::ChangePath>("change path", false),
        ),
        (
            "cli/5/change-list.json",
            output::<Page<change::ChangeItem>>("change list", false),
        ),
        (
            "cli/5/review-status.json",
            output::<Page<change::Change>>("review status", false),
        ),
        (
            "cli/5/review-inbox.json",
            output::<change::Inbox>("review inbox", false),
        ),
        (
            "cli/5/change-land.json",
            output::<change::Land>("change land", false),
        ),
    ]
    .into_iter()
    .map(|(name, mut schema)| {
        schema["$id"] = json!(format!(
            "https://wstein.github.io/sourcesteward/schema/{name}"
        ));
        schema.sort_all_objects();
        (name, schema)
    })
    .collect()
}
