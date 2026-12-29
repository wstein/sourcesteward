//! Local reviews of saved Change patch sets. The JSON and Git metadata are compatible with the MoonBit spike.
mod actor;
mod commands;
mod policy;
mod projection;
pub(super) use projection::inspect;
pub(crate) use projection::status_items;
mod record_json;
pub(crate) use commands::Command;
pub(super) use commands::{
    carry_after_reword, carry_after_rewrite, carry_after_stamp, pending_request, protect_clear,
    public_result, published_gate, reviewed_landing,
};
pub(crate) use commands::{topic_review, TopicReview};
mod repository_status;
mod store;

/// The time of the newest review action, 0 without one.
pub(super) fn last_created(ctx: &crate::change::store::Ctx, id: &str) -> super::Result<u64> {
    let tip = ctx.reference(&store::ref_name(id))?;
    let history =
        store::read(&ctx.repo, id, tip).map_err(|why| super::Refusal::failed(why.message))?;
    Ok(history
        .iter()
        .filter_map(|row| crate::github::parse_utc(row["created"].as_str()?))
        .max()
        .and_then(|at| u64::try_from(at).ok())
        .unwrap_or_default())
}
pub(super) enum RecordCheck {
    Valid,
    Invalid,
    Unsupported,
}

pub(super) fn check_record(
    repo: &gix::Repository,
    id: &str,
    tip: gix::ObjectId,
    charge: impl FnMut(gix::ObjectId, u64) -> bool,
) -> RecordCheck {
    match store::read_with_budget(repo, id, Some(tip), charge, true) {
        Ok(_) => RecordCheck::Valid,
        Err(issue) if issue.code == "unsupported-schema" => RecordCheck::Unsupported,
        Err(_) => RecordCheck::Invalid,
    }
}
mod versions;
pub(super) fn check_change_record(
    change: super::store::Change,
    predecessors: Vec<(usize, gix::ObjectId)>,
) -> bool {
    versions::Subject::from_record(change, || Ok(predecessors)).is_ok()
}
pub(crate) mod watch;
pub(crate) use repository_status::open_changes;
mod worktrees;
pub(super) use worktrees::dirty_files_in;
pub(crate) use worktrees::{has_dirty_change, report as worktrees_report};

use serde_json::{json, Value};

type Result<T> = std::result::Result<T, Issue>;

type Issue = crate::error::Refusal<(), Value>;

impl Issue {
    fn new(exit: u8, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            exit,
            code,
            message: message.into(),
            next: match code {
                "unknown-base" => "stw review start CHANGE --base REV",
                _ => "stw review --help",
            }
            .into(),
            auto_save: None,
            ..Default::default()
        }
    }
    fn incomplete(message: impl Into<String>) -> Self {
        Self::new(3, "incomplete", message)
    }
    /// Internal status 1 marks a review refusal for carry calculations. Only
    /// the command boundary maps it to the process exit code.
    fn process_exit(&self) -> u8 {
        match (self.exit, self.auto_save.is_some() || self.failed) {
            (1 | 2, true) => crate::error::exit::FAILED,
            (1, false) => crate::error::exit::USAGE,
            (other, _) => other,
        }
    }
    fn json(&self) -> Value {
        if self.exit == 3 {
            json!({"v":1, "code": self.code, "message": self.message, "next": self.next, "state":"unknown", "incomplete":true})
        } else if let Some(row) = &self.auto_save {
            json!({"v":1, "code": self.code, "message":self.message, "next":self.next,
                "writes":["local-ref","file"], "auto_save": row})
        } else {
            json!({"v":1, "code": self.code, "message":self.message, "next":self.next})
        }
    }
}

impl<E: std::error::Error> From<E> for Issue {
    fn from(error: E) -> Self {
        Self::incomplete(error.to_string())
    }
}

impl From<super::Refusal> for Issue {
    fn from(error: super::Refusal) -> Self {
        let mut issue = if error.failed && error.code == "failed" {
            Self::incomplete(error.message)
        } else {
            match error.code {
                "no-change" | "not-found" => Self::new(1, "not-a-change", error.message),
                "ambiguous-commit" => Self::new(1, "ambiguous", error.message),
                "unreadable-record" => Self::incomplete(error.message),
                code => Self::new(error.exit, code, error.message),
            }
        };
        issue.next = error.next;
        issue.failed = error.failed;
        issue
    }
}

/// Label writes are allowed to every owner: the owner named by the claim and the owner of the latest
/// review request.
pub(super) fn label_owners(ctx: &super::Ctx, cid: &str) -> super::Result<Vec<String>> {
    let key = super::claim::claim_change_ref(cid)?;
    let mut owners = Vec::new();
    // a reviewer or lander holds the Change for a step: the owner stays the author
    if let Some((_, record)) = super::claim::read_claim(&ctx.repo, &key)? {
        owners.extend(record.work_owner().map(str::to_owned));
    }
    let read = || store::read(&ctx.repo, cid, store::tip(ctx, cid)?);
    match read() {
        Ok(history) => owners.extend(
            history
                .iter()
                .rev()
                .find(|row| row["kind"] == "request")
                .map(|row| policy::request_owner_of(row).to_owned()),
        ),
        Err(_) if !owners.is_empty() => {}
        Err(error) => {
            return Err(super::Refusal::new(
                "unreadable-record",
                error.message,
                format!("stw review status {cid}"),
            ));
        }
    }
    Ok(owners)
}

/// A vote or its proven carry establishes a baseline. A request alone does not.
pub(super) fn reviewed_head(
    ctx: &super::Ctx,
    change: &super::Change,
) -> super::Result<gix::ObjectId> {
    let cid = &change.id;
    let next = format!("stw review status {cid}");
    let read = || store::read(&ctx.repo, cid, store::tip(ctx, cid)?);
    let history = read().map_err(|e| super::Refusal::new("unreadable-review", e.message, &next))?;
    let row = history
        .iter()
        .rev()
        .find(|row| {
            matches!(store::text(row, "kind"), "review" | "vote" | "carry")
                && row["votes"]["Code-Review"].as_i64().is_some_and(|v| v != 0)
        })
        .ok_or_else(|| {
            super::Refusal::new("no-review", "no Code-Review vote for this Change", &next)
        })?;
    let base = change.base()?;
    let head = store::oid(store::text(row, "head"))
        .ok_or_else(|| super::Refusal::new("unreadable-review", "missing reviewed head", &next))?;
    if head != change.head
        && (store::oid(store::text(row, "base")) != Some(base)
            || !crate::repo::is_ancestor(&ctx.repo, base, head)?)
    {
        return Err(super::Refusal::new("review-base-changed","the reviewed base differs after a rebase; a direct diff could include unrelated upstream changes",format!("stw change diff {cid}")));
    }
    Ok(head)
}

#[cfg(test)]
mod next_step_tests {
    use super::Issue;

    #[test]
    fn review_uses_the_shared_refusal_type() {
        fn shared(_: &crate::error::Refusal<(), serde_json::Value>) {}
        shared(&Issue::new(1, "unknown-base", "base required"));
    }

    #[test]
    fn unknown_base_names_the_review_start_recovery() {
        let issue = Issue::new(1, "unknown-base", "an exact review base is required");
        assert_eq!(issue.json()["next"], "stw review start CHANGE --base REV");
    }

    #[test]
    fn preserves_the_next_step_of_a_change_refusal() {
        let refusal = crate::change::Refusal::new("no-change", "no change", "stw change list");
        let issue = Issue::from(refusal);
        assert_eq!(issue.json()["next"], "stw change list");
    }
}

/// Resolve against the named record. The returned copy is a read-only view;
/// it never goes back to the record writer or moves a checkout.
pub(super) fn addressed(
    ctx: &super::Ctx,
    change: super::Change,
    address: &super::address::Address<'_>,
) -> super::Result<super::Change> {
    let subject = versions::Subject::load(ctx, change)
        .map_err(|why| super::Refusal::new(why.code, why.message, "stw change list"))?;
    let (ps, head) = resolve_patch(ctx, &subject, address)?;
    // A saved ancestor has its own range; an unsaved ancestor uses the selected range.
    let ps = subject.patch(head).unwrap_or(ps);
    let mut view = subject.change;
    view.head = ps.head;
    view.meta["current"] = json!(ps.number);
    let base = view.base()?;
    view.head = head;
    view.meta["current"] = Value::Null;
    view.add_fact("base", json!({"v":base.to_string(),"why":"address"}));
    Ok(view)
}

/// Project a recorded branch head using the saved range that contains it.
pub(super) fn branch_view(
    ctx: &super::Ctx,
    change: super::Change,
    head: gix::ObjectId,
) -> super::Result<super::Change> {
    let subject = versions::Subject::load(ctx, change)
        .map_err(|why| super::Refusal::new(why.code, why.message, "stw change list"))?;
    let mut selected = subject.patch(head).ok().filter(|ps| !ps.discarded);
    if selected.is_none() {
        for ps in subject.versions.iter().rev().filter(|ps| !ps.discarded) {
            let Some(base) = ps.base else { continue };
            let within = crate::repo::is_ancestor(&ctx.repo, head, ps.head)
                .and_then(|yes| {
                    if yes {
                        crate::repo::is_ancestor(&ctx.repo, base, head)
                    } else {
                        Ok(false)
                    }
                })
                .map_err(|e| super::Refusal::failed(e.to_string()))?;
            if within {
                selected = Some(*ps);
                break;
            }
        }
    }
    let ps = selected.ok_or_else(|| {
        super::Refusal::new(
            "no-change",
            "the branch head has no recorded patch set range",
            "stw change list",
        )
    })?;
    let mut view = subject.change;
    view.head = ps.head;
    view.meta["current"] = json!(ps.number);
    let base = view.base()?;
    view.head = head;
    view.meta["current"] = Value::Null;
    view.add_fact("base", json!({"v":base.to_string(),"why":"address"}));
    Ok(view)
}

fn resolve_patch(
    ctx: &super::Ctx,
    subject: &versions::Subject,
    address: &super::address::Address<'_>,
) -> super::Result<(versions::PatchSet, gix::ObjectId)> {
    use super::address::Selector;
    let change = &subject.change;
    let id = change.id.as_str();
    let next = format!("stw change show {id}");
    let refuse = |why: Issue| super::Refusal::new(why.code, why.message, &next);
    let available = || subject.versions.iter().filter(|ps| !ps.discarded);
    let missing = || super::Refusal::new("not-a-version", "no such patch set", &next);
    let ps = match address.selector {
        Selector::Current => subject.current(None).map_err(refuse)?,
        Selector::Number(n) => subject.current(Some(n)).map_err(refuse)?,
        Selector::Before(offset) => {
            let mut versions: Vec<_> = available().collect();
            versions.sort_by_key(|ps| ps.number);
            *versions.into_iter().rev().nth(offset).ok_or_else(missing)?
        }
        Selector::Reviewed => {
            let rows =
                store::read(&ctx.repo, id, store::tip(ctx, id).map_err(refuse)?).map_err(refuse)?;
            let review = policy::Review::from_subject(ctx, subject, &rows).map_err(refuse)?;
            rows.iter()
                .rev()
                .find_map(|row| {
                    if row["votes"]["Code-Review"] != 2 {
                        return None;
                    }
                    let head = store::oid(store::text(row, "head"))?;
                    let ps = subject.patch(head).ok()?;
                    let assessment = review.overview(ps).assessment;
                    let sequence = row["seq"].as_u64().unwrap_or_default();
                    let effective = if row["kind"] == "carry" {
                        assessment.votes.values().any(|vote| {
                            vote.value == 2 && vote.carried && vote.sequence == sequence
                        })
                    } else {
                        assessment
                            .votes
                            .get(store::text(row, "author"))
                            .is_some_and(|vote| vote.value == 2 && vote.sequence == sequence)
                    };
                    (!ps.discarded
                        && effective
                        && matches!(assessment.verdict, "clear" | "clear-carried"))
                    .then_some(ps)
                })
                .ok_or_else(|| super::Refusal::new("no-clear", "no CLEAR on this Change", &next))?
        }
        Selector::Landed => {
            if change.status() != "landed" {
                return Err(super::Refusal::new(
                    "not-landed",
                    "this Change has not landed",
                    &next,
                ));
            }
            subject.current(None).map_err(refuse)?
        }
    };
    let head = if address.ancestry.is_empty() {
        ps.head
    } else {
        versions::commit(ctx, &format!("{}{}", ps.head, address.ancestry)).map_err(refuse)?
    };
    Ok((ps, head))
}
