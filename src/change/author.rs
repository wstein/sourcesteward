//! Who started a Change: one fact of the record, written by `start` and never again. It is shown to people and is
//! never a permission; the owner of the work stays what the claim and the review requests say.
use serde_json::{json, Value};

use super::{claim, Change, Ctx};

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

/// `{agent, model}` or `null`. A record from before the fact existed takes what its claim still says.
pub(crate) fn author_json(ctx: &Ctx, change: &Change) -> Value {
    let Some(fact) = change.facts(KIND).next() else {
        return claim::author_of(ctx, &change.id);
    };
    match fact["v"].as_str().filter(|agent| !agent.is_empty()) {
        Some(agent) => json!({"agent": agent, "model": fact["model"].as_str()}),
        None => Value::Null,
    }
}
