//! The data store under `refs/stw/data/<category>/<id>` (D-20261219-11, P0 spike `spikes/stw/data-store`).
//!
//! A record is a chain of commits without a branch. Every commit holds the events so far as `000001.json`,
//! `000002.json`, ... (one canonical JSON object each: sorted keys, two-space indentation, final line feed) and
//! names the previous commit as its parent. A change of a record is a new event; an event is never replaced.
//! The ref update is a compare and swap on the previous tip, so two writers cannot both append at the same place.
//! There is no ref `refs/stw/data` itself: Git cannot hold a ref and refs below it.
#[allow(unused_imports)] // the tests of the stub use them
use gix::objs::{
    tree::{Entry, EntryKind},
    Tree,
};
use gix::ObjectId;
use serde_json::Value;

use super::{store::RefUpdate, Ctx, Refusal, Result};

pub(super) const PREFIX: &str = "refs/stw/data/";
/// Categories that `stw data push` sends and `stw sync` fetches.
pub(super) const PUBLIC: [&str; 5] = ["changes", "backlog", "decisions", "debt-ledger", "logbook"];
/// Categories that stay in this repository: the dayboard (day state), conflict records and their object pins.
pub(super) const LOCAL: [&str; 3] = ["dayboard", "conflicts", "conflict-pins"];

#[cfg(test)]
mod tests;

fn invalid(message: impl Into<String>) -> Refusal {
    Refusal::new("invalid-data-record", message, "stw data --help")
}

// Stubs: the next commit builds the store.
pub(super) fn is_public(category: &str) -> bool {
    PUBLIC.contains(&category)
}

pub(super) fn record_ref(_category: &str, _id: &str) -> Result<String> {
    Err(invalid("not built"))
}

pub(super) fn canonical(_value: &Value) -> Result<Vec<u8>> {
    Err(invalid("not built"))
}

pub(super) fn commit(
    _repo: &gix::Repository,
    _tree: ObjectId,
    _parents: Vec<ObjectId>,
    _message: &str,
) -> Result<ObjectId> {
    Err(invalid("not built"))
}

pub(super) fn entries(_repo: &gix::Repository, _tip: Option<ObjectId>) -> Result<Vec<Entry>> {
    Err(invalid("not built"))
}

pub(super) fn stage_append(
    _ctx: &Ctx,
    _category: &str,
    _id: &str,
    _event: &Value,
) -> Result<RefUpdate> {
    Err(invalid("not built"))
}

pub(super) fn append(_ctx: &Ctx, _category: &str, _id: &str, _event: &Value) -> Result<usize> {
    Err(invalid("not built"))
}

pub(super) fn events(_ctx: &Ctx, _category: &str, _id: &str) -> Result<Vec<Value>> {
    Err(invalid("not built"))
}

pub(super) fn list(_ctx: &Ctx, _category: Option<&str>) -> Result<Vec<(String, String)>> {
    Err(invalid("not built"))
}
