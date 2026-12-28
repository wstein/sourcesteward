//! Repository-local categories stored as bounded Change metadata facts.
use std::collections::{BTreeMap, BTreeSet};

use clap::Subcommand;
use serde_json::{json, Value};

use super::{
    claim, local_review, open_change, require_open, Change, Ctx, Refusal, Report, Result, LIVE,
};

const NEEDS_OWNER: &str = "needs-owner";
const MAX_LABELS: usize = 8;
const MAX_FACTS: usize = 64;

#[derive(Subcommand)]
pub(super) enum Action {
    /// Add a local label to an open Change
    Add {
        /// Label of 1 to 24 lowercase letters, digits and inner hyphens (at most eight per Change)
        label: String,
    },
    /// Remove a local label from an open Change
    Rm {
        /// Label to remove
        label: String,
    },
    /// List the current local labels
    List,
}

pub(super) fn validate(label: &str) -> Result<()> {
    if !(1..=24).contains(&label.len())
        || !label
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        || label.starts_with('-')
        || label.ends_with('-')
        || label.contains("--")
    {
        return Err(Refusal::usage(
            "bad-label",
            "label must contain 1–24 lowercase ASCII letters, digits or single internal hyphens",
            "stw change label --help",
        ));
    }
    if matches!(
        label,
        "needs-rebase" | "conflict" | "waiting-owner" | "waiting-codex"
    ) {
        return Err(Refusal::usage(
            "reserved-label",
            "label name is reserved for a computed workflow state",
            "stw change label --help",
        ));
    }
    Ok(())
}

#[derive(Default)]
pub(super) struct State {
    active: BTreeMap<String, Value>,
    /// The removal of each label that is not active again.
    removed: BTreeMap<String, Value>,
    pub accepted: BTreeSet<usize>,
    pub invalid: usize,
}

impl State {
    pub fn labels(&self) -> Vec<String> {
        self.active.keys().cloned().collect()
    }

    /// The agent of the fact that added an active label or removed an inactive one; none after that fact was compacted.
    pub fn author(&self, label: &str) -> Option<&str> {
        self.active.get(label).or_else(|| self.removed.get(label))?["by"].as_str()
    }

    pub fn warnings(&self) -> Vec<Value> {
        if self.invalid == 0 {
            Vec::new()
        } else {
            vec![json!({"code":"bad-label-fact", "count":self.invalid})]
        }
    }
}

/// The stored array order is authoritative, even if clock values disagree.
pub(super) fn derive(facts: &[Value]) -> State {
    let mut state = State::default();
    for (index, fact) in facts
        .iter()
        .enumerate()
        .filter(|(_, fact)| fact["k"] == "label")
    {
        let valid = fact["v"]
            .as_str()
            .filter(|value| validate(value).is_ok())
            .zip(fact["op"].as_str())
            .filter(|_| {
                fact["at"].as_u64().is_some()
                    && fact["by"]
                        .as_str()
                        .is_some_and(|agent| claim::claim_agent(Some(agent)).is_ok())
            });
        let Some((label, op)) = valid else {
            state.invalid += 1;
            continue;
        };
        match op {
            "add" if state.active.contains_key(label) || state.active.len() < MAX_LABELS => {
                state.removed.remove(label);
                state.active.insert(label.to_owned(), fact.clone());
            }
            "rm" => {
                state.active.remove(label);
                state.removed.insert(label.to_owned(), fact.clone());
            }
            _ => {
                state.invalid += 1;
                continue;
            }
        }
        state.accepted.insert(index);
    }
    state
}

/// Append a mutation, compacting only label facts when the next one would
/// cross the limit. The surviving additions retain their original provenance.
fn change_labels(change: &mut Change, label: &str, add: bool, agent: &str) -> Result<bool> {
    validate(label)?;
    let state = change.labels();
    if state.active.contains_key(label) == add {
        return Ok(false);
    }
    if add && state.active.len() == MAX_LABELS {
        return Err(Refusal::new(
            "too-many-labels",
            "a Change may have at most eight labels",
            format!("stw change label {} list", change.id),
        ));
    }
    if change.facts("label").count() >= MAX_FACTS {
        let facts = change.meta["facts"]
            .as_array_mut()
            .expect("validated Change facts");
        facts.retain(|fact| fact["k"] != "label");
        facts.extend(state.active.into_values());
    }
    change.add_fact(
        "label",
        json!({"v":label, "op":if add {"add"} else {"rm"}, "by":agent}),
    );
    Ok(true)
}

/// Attribute an automatic removal to stw, independently of who closes the Change.
pub(super) fn clear_owner_request(change: &mut Change) -> Result<()> {
    change_labels(change, NEEDS_OWNER, false, "stw")?;
    Ok(())
}

fn report(change: &Change, outcome: &'static str) -> Report {
    let state = change.labels();
    let labels = state.labels();
    let mut report = Report::new(outcome);
    report.text = labels.join("\n");
    if !labels.is_empty() {
        report.text.push('\n');
    }
    if state.invalid > 0 {
        report
            .text
            .push_str(&format!("warning: {} invalid label facts\n", state.invalid));
    }
    report.field("id", json!(change.id));
    report.field("labels", json!(labels));
    report.field("warnings", json!(state.warnings()));
    report
}

pub(super) fn run(
    ctx: &Ctx,
    typed: &str,
    action: Option<Action>,
    agent: Option<&str>,
    dry_run: bool,
) -> Result<Report> {
    let (label, add) = match action.unwrap_or(Action::List) {
        Action::List => return Ok(report(&ctx.load(&ctx.resolve(typed)?)?, "shown")),
        Action::Add { label } => (label, true),
        Action::Rm { label } => (label, false),
    };
    validate(&label)?;
    let (cid, _lock) = open_change(ctx, typed)?;
    let change = ctx.load(&cid)?;
    require_open(&change)?;
    let agent = claim::claim_agent(agent)?;
    if label != NEEDS_OWNER
        && agent != "human"
        && !local_review::label_owners(ctx, &cid)?.contains(&agent)
    {
        return Err(Refusal::new(
            "not-allowed",
            "only human or the recorded Change owner may modify this label",
            format!("stw change label {cid} list"),
        ));
    }
    let mut updated = change.clone();
    if !change_labels(&mut updated, &label, add, &agent)? {
        return Ok(report(&change, "unchanged"));
    }
    if dry_run {
        return Ok(report(&updated, "planned"));
    }
    let meta = ctx.write_record(&updated.meta)?;
    crate::journal::pause_point("before-label-ref");
    ctx.update_refs(&[(format!("{LIVE}{cid}/meta"), change.meta_oid, Some(meta))])?;
    let mut result = report(&updated, "done");
    result.writes = vec!["local-ref"];
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn label_validation_rejects_non_ascii_and_control_values() {
        for value in [
            "\0", "\u{85}", "\u{200e}", "\u{2066}", "\u{feff}", "-x", "x-", "x--y",
        ] {
            assert_eq!(validate(value).unwrap_err().code, "bad-label");
        }
        for value in ["x", "a-0", "123456789012345678901234"] {
            assert!(validate(value).is_ok());
        }
    }

    #[test]
    fn label_projection_skips_excess_labels_and_uses_array_order() {
        let mut facts = (0..9).map(|i| json!({"k":"label", "v":format!("label-{i}"), "op":"add", "at":9-i, "by":"human"})).collect::<Vec<_>>();
        facts.push(json!({"k":"label", "v":"label-0", "op":"rm", "at":0, "by":"human"}));
        let state = derive(&facts);
        assert_eq!(state.invalid, 1);
        assert_eq!(
            state.labels(),
            (1..8).map(|i| format!("label-{i}")).collect::<Vec<_>>()
        );
    }
}
