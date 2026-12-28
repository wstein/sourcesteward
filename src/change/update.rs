//! Project the effects already recorded by the command. Do not retry a write to produce a report.
use super::{
    store::{Ctx, PatchNumbers},
    Refusal, Report, Result,
};
use serde_json::{json, Value};
use stw_model::{update as wire, ChangeId, Notice};

pub(super) fn handles(command: &str) -> bool {
    matches!(
        command,
        "change set"
            | "change save"
            | "change repair"
            | "change hook status"
            | "change hook install"
            | "change hook remove"
            | "change label"
            | "change recover"
            | "change resolve"
            | "change reconcile"
            | "change abandon"
            | "change reopen"
            | "review comment"
            | "review resolve"
            | "review abandon"
    )
}

fn subject(row: &Value) -> Option<&str> {
    row["id"].as_str().or_else(|| row["change"]["id"].as_str())
}

pub(super) fn notices(command: &str, fields: &serde_json::Map<String, Value>) -> Vec<Notice> {
    let source = Value::Object(fields.clone());
    source["warnings"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|w| w.is_object())
        .map(|w| Notice {
            code: w["code"].as_str().unwrap_or("warning").into(),
            message: w["message"]
                .as_str()
                .unwrap_or("invalid label facts")
                .into(),
            source: command.into(),
            repos: vec![],
            changes: subject(&source)
                .map(|id| ChangeId(id.into()))
                .into_iter()
                .collect(),
            count: w["count"].as_u64(),
        })
        .collect()
}

/// Commands still share a few internal fields with their text and auto-save callers.
/// Only fields of the typed contract reach the CLI.
fn encode<T: serde::de::DeserializeOwned + serde::Serialize>(doc: Value) -> Result<Value> {
    let output: T = serde_json::from_value(doc)?;
    Ok(serde_json::to_value(output)?)
}

fn row(ctx: &Ctx, command: &str, mut doc: Value) -> Result<Value> {
    let id = subject(&doc)
        .ok_or_else(|| Refusal::failed("missing Change id in write report"))?
        .to_owned();
    // Recovery pins can outlive a record and a plain branch can own a pin.
    let saved = if command == "change reconcile" && doc["state"] == "skipped" {
        None
    } else if command == "change recover" {
        ctx.load(&id).ok()
    } else {
        Some(ctx.load(&id)?)
    };
    let current = saved.as_ref().map(|c| c.head.to_string());
    let prior = doc["previous_head"].as_str().map(str::to_owned);
    let next = doc["new_head"]
        .as_str()
        .or_else(|| doc["kept_head"].as_str())
        .or_else(|| doc["head"].as_str())
        .or_else(|| doc["change"]["head"].as_str())
        .map(str::to_owned)
        .or_else(|| current.clone());
    let base = doc["change"]["base"]
        .as_str()
        .map(str::to_owned)
        .or_else(|| {
            saved
                .as_ref()
                .and_then(|c| c.base().ok())
                .map(|v| v.to_string())
        });
    let patch = saved.as_ref().and_then(|c| {
        let ps = PatchNumbers::read(c);
        let head = next.as_deref()?;
        ps.numbers
            .get(head)
            .filter(|_| ps.current == Some(head))
            .map(|n| format!("{id}/{n}"))
    });
    if command == "change save" {
        doc["explicit_base"] = doc["base"].take();
    }
    let meta = doc["change"].take();
    doc["change"] = json!(id);
    doc["before"] = json!(prior.or(current));
    doc["after"] = json!(next);
    doc["base"] = json!(base);
    doc["patch_set"] = json!(patch);
    if command == "change set" {
        doc["title"] = meta["name"].clone();
        for field in ["work_item", "topic", "postponed", "follows", "labels"] {
            doc[field] = meta[field].clone();
        }
        if let Some(at) = doc["postponed"]["since"].as_i64() {
            doc["postponed"]["since"] = json!(stw_model::Time::from_seconds(at)?);
        }
    }
    if command == "change repair" && doc["warnings"].is_null() {
        doc["warnings"] = json!([]);
    }
    if command == "change save" {
        for field in ["first_commit", "predecessors", "worktree_state"] {
            doc[field] = meta[field].clone();
        }
    }
    if command == "change abandon" {
        if let Some(at) = doc["expires_at"].as_i64() {
            doc["expires_at"] = json!(stw_model::Time::from_seconds(at)?);
        }
        let claim = &mut doc["claim_released"];
        if claim.is_object() {
            if let Some(seconds) = claim["since"].as_i64() {
                claim["since"] = json!(stw_model::Time::from_seconds(seconds)?);
            }
        }
    }
    Ok(doc)
}

pub(super) fn project(ctx: &Ctx, command: &str, preview: bool, report: &mut Report) -> Result<()> {
    let mut doc = Value::Object(std::mem::take(&mut report.fields));
    let repo = crate::output::model_repo(&ctx.repo)?;
    let dry_run = preview || doc["dry_run"] == true || report.outcome == "planned";
    let branch =
        command == "change recover" && doc["id"].as_str().is_some_and(super::edits::standalone);
    let mut changes = Vec::new();
    if command == "change reconcile" {
        for step in doc["changes"].as_array().into_iter().flatten() {
            changes.push(row(ctx, command, step.clone())?);
        }
    } else if !branch && !command.starts_with("change hook ") {
        let above = doc["above"].take();
        changes.push(row(ctx, command, doc.take())?);
        for moved in above.as_array().into_iter().flatten() {
            changes.push(row(ctx, command, moved.clone())?);
        }
    }
    let mut item = json!({"repo":repo,"dry_run":dry_run,"changes":changes});
    if command == "change reconcile" {
        item["reconciled"] = doc["reconciled"].clone();
    } else if branch {
        item["owner"] = doc["id"].take();
        for field in ["pins", "ref", "oid", "worktree", "head"] {
            item[field] = doc[field].take();
        }
    } else if command.starts_with("change hook ") {
        if command == "change hook status" {
            report.outcome = "shown";
        }
        for (k, v) in doc.as_object().into_iter().flatten() {
            item[k] = v.clone();
        }
    }
    if let Some(first) = item["changes"]
        .as_array_mut()
        .and_then(|seq| seq.first_mut())
    {
        for key in ["operation", "undo", "warnings"] {
            if let Some(value) = first.get(key) {
                report.field(key, value.clone());
            }
        }
        if first.get("warnings").is_some() {
            report.field("id", first["change"].clone());
            if command == "change label" {
                first
                    .as_object_mut()
                    .expect("change result")
                    .remove("warnings");
            }
        }
    }
    let output = json!({"items":[item]});
    let data = match command {
        "change set" => encode::<wire::Updates<wire::Set>>(output)?,
        "change save" => encode::<wire::Updates<wire::Save>>(output)?,
        "change repair" => encode::<wire::Updates<wire::Repair>>(output)?,
        "change hook status" => encode::<wire::HookOutput>(output)?,
        "change hook install" => encode::<wire::HookOutput>(output)?,
        "change hook remove" => encode::<wire::HookOutput>(output)?,
        "change label" => encode::<wire::Updates<wire::Label>>(output)?,
        "change recover" => encode::<wire::RecoveryOutput>(output)?,
        "change resolve" => encode::<wire::Updates<wire::Resolve>>(output)?,
        "change reconcile" => encode::<wire::Reconcile>(output)?,
        "change abandon" => encode::<wire::Updates<wire::Abandon>>(output)?,
        "change reopen" => encode::<wire::Updates<wire::Reopen>>(output)?,
        _ => return Err(Refusal::failed("unexpected change report")),
    };
    report.field("data", data);
    Ok(())
}
