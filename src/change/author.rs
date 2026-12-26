//! Who started a Change: one fact of the record, written by `start` and never again. It is shown to people and is
//! never a permission; the owner of the work stays what the claim and the review requests say.
use serde_json::{json, Value};

use super::{claim, Change};

const KIND: &str = "author";

/// Record the caller of `start`. An empty value says that nobody could be named, so that no later claim is taken for
/// the author.
pub(super) fn record(change: &mut Change) {
    let who = claim::Who::caller(claim::Role::Author);
    change.add_fact(
        KIND,
        json!({"v": who.as_ref().map_or("", |who| &who.agent), "model": who.as_ref().and_then(|who| who.model.as_ref())}),
    );
}

/// `{actor, model}` or `null`. Only the stored fact says who started: a claim names who works now, so a record
/// from before the fact existed has no author. A record can come from another clone, so what `start` would refuse
/// is left out here as well.
pub(crate) fn author_json(change: &Change) -> Value {
    let Some(fact) = change.facts(KIND).next() else {
        return Value::Null;
    };
    match fact["v"].as_str().filter(|agent| claim::valid_agent(agent)) {
        Some(agent) => json!({
            "actor": agent,
            "model": fact["model"].as_str().filter(|model| claim::valid_model(model)),
        }),
        None => Value::Null,
    }
}
