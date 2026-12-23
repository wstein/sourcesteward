//! The life of a claim on a Change: who takes it at which step, who gives it up, and the clean-up
//! of claims that nothing releases any more. The commands that move a Change call this; none of them
//! refuses because of a claim (that is a later, separate step).
use super::*;
use crate::change::store::{CLOSED, LIVE};

/// Who takes a claim: the agent, its optional model label and what it does.
pub(crate) struct Who {
    pub agent: String,
    pub model: Option<String>,
    pub role: Role,
}

impl Who {
    /// The caller of a command, from `STW_AGENT` and `STW_MODEL` (the rule of `stw claim`). The agent
    /// `human` (no `STW_AGENT` at a terminal) always has the role `human`. A caller that cannot be
    /// named (`unknown`: no `STW_AGENT`, no terminal) takes no claim: it would only block the named
    /// agents that follow.
    pub(crate) fn caller(role: Role) -> Option<Self> {
        let agent = claim_agent(None).ok().filter(|agent| agent != "unknown")?;
        let model = claim_model(None).ok().flatten();
        let role = if agent == "human" { Role::Human } else { role };
        Some(Self { agent, model, role })
    }

    /// A named agent without a model label, such as the reviewer of `review start --reviewer`.
    pub(crate) fn named(agent: &str, role: Role) -> Self {
        Self {
            agent: agent.to_owned(),
            model: None,
            role,
        }
    }
}

/// `git config user.name`, read only.
fn git_name(ctx: &Ctx) -> Option<String> {
    let name = ctx.repo.config_snapshot().string("user.name")?.to_string();
    let name: String = clean(name.trim()).chars().take(MAX_FIELD).collect();
    (!name.is_empty()).then_some(name)
}

/// A new claim record. The Git name is carried for the agent `human` only.
pub(super) fn compose(
    ctx: &Ctx,
    subject: &str,
    branch: &str,
    head: ObjectId,
    who: &Who,
    previous: Option<Owner>,
) -> Claim {
    let time = gix::date::Time::now_utc();
    let created = time
        .format(gix::date::time::format::ISO8601_STRICT)
        .map(|text| text.replace("+00:00", "Z"))
        .unwrap_or_default();
    Claim {
        v: 1,
        subject: subject.to_owned(),
        branch: branch.to_owned(),
        owner: Owner {
            agent: who.agent.clone(),
            created,
        },
        model: who.model.clone(),
        role: Some(who.role),
        work_owner: None,
        git_name: (who.agent == "human").then(|| git_name(ctx)).flatten(),
        session: clean(&std::env::var("STW_SESSION").unwrap_or_default())
            .chars()
            .take(MAX_FIELD)
            .collect(),
        task: String::new(),
        reference: String::new(),
        epoch: time.seconds,
        head_at_claim: head.to_string(),
        previous,
    }
}

impl Claim {
    /// The display form: `{agent, model, role, since, git_name?, previous?}`.
    pub(crate) fn view(&self) -> serde_json::Value {
        let mut value = json!({
            "agent": self.owner.agent,
            "model": self.model,
            "role": self.role_name(),
            "since": self.owner.created,
        });
        if let Some(name) = &self.git_name {
            value["git_name"] = json!(name);
        }
        if let Some(previous) = &self.previous {
            value["previous"] = json!({"agent": previous.agent, "since": previous.created});
        }
        value
    }
}

/// The claim of a Change for a display: the object of [`Claim::view`], or `null` when it is free or
/// cannot be read.
pub(crate) fn claim_json(ctx: &Ctx, cid: &str) -> serde_json::Value {
    claim_change_ref(cid)
        .ok()
        .and_then(|key| read_claim(&ctx.repo, &key).ok().flatten())
        .map_or(serde_json::Value::Null, |(_, claim)| claim.view())
}

/// The author as far as the claim of a Change still tells: the owner of the work that a reviewer or lander holds, or
/// the holder of an author claim.
pub(crate) fn author_of(ctx: &Ctx, cid: &str) -> serde_json::Value {
    let claim = claim_change_ref(cid)
        .ok()
        .and_then(|key| read_claim(&ctx.repo, &key).ok().flatten());
    match claim {
        Some((_, claim)) => match (&claim.work_owner, claim.role) {
            (Some(owner), _) => json!({"agent": owner, "model": null}),
            (None, Some(Role::Author)) => json!({"agent": claim.owner.agent, "model": claim.model}),
            _ => serde_json::Value::Null,
        },
        None => serde_json::Value::Null,
    }
}

/// A claim that was written, with what it replaced, so a step that fails afterwards can put it back.
pub(crate) struct Taken {
    key: String,
    new: ObjectId,
    old: Option<ObjectId>,
    /// The claim that this one replaced, for a report.
    pub replaced: Option<serde_json::Value>,
    pub claim: serde_json::Value,
}

/// Take the claim of a Change for `who`; a claim that stands is replaced and its owner recorded as the
/// previous owner (as `--steal` does).
pub(crate) fn take(ctx: &Ctx, cid: &str, who: &Who, head: ObjectId) -> Result<Taken> {
    let key = claim_change_ref(cid)?;
    let held = read_claim(&ctx.repo, &key).map_err(|err| incomplete(err.to_string()))?;
    let claim = compose(
        ctx,
        &format!("change:{cid}"),
        "",
        head,
        who,
        held.as_ref().map(|(_, claim)| claim.owner.clone()),
    );
    // a reviewer or lander holds the Change for a step; the owner of the work stays on the record
    let mut claim = claim;
    if matches!(who.role, Role::Reviewer | Role::Lander) {
        claim.work_owner = held
            .as_ref()
            .and_then(|(_, held)| held.work_owner())
            .map(str::to_owned);
    }
    let new = ctx.write_record(&serde_json::to_value(&claim)?)?;
    let old = held.as_ref().map(|(oid, _)| *oid);
    ctx.update_refs_for(&[(key.clone(), old, Some(new))], "claim")?;
    Ok(Taken {
        key,
        new,
        old,
        replaced: held.map(|(_, claim)| claim.view()),
        claim: claim.view(),
    })
}

/// Put the replaced claim back (or remove the new one) after a step failed. Best effort: a claim that
/// changed meanwhile stays as it is.
pub(crate) fn restore(ctx: &Ctx, taken: &Taken) {
    let _ = ctx.update_refs_for(&[(taken.key.clone(), Some(taken.new), taken.old)], "claim");
}

/// Release the claim of a Change, whoever holds it. Returns the claim that was released.
pub(crate) fn release(ctx: &Ctx, cid: &str) -> Result<Option<serde_json::Value>> {
    release_where(ctx, cid, |_| true)
}

/// Release the claim of a Change if `agent` holds it in `role`.
pub(crate) fn release_if(
    ctx: &Ctx,
    cid: &str,
    agent: &str,
    role: Role,
) -> Result<Option<serde_json::Value>> {
    release_where(ctx, cid, |claim| {
        claim.owner.agent == agent && claim.role == Some(role)
    })
}

fn release_where(
    ctx: &Ctx,
    cid: &str,
    wanted: impl Fn(&Claim) -> bool,
) -> Result<Option<serde_json::Value>> {
    let key = claim_change_ref(cid)?;
    let Some((oid, claim)) =
        read_claim(&ctx.repo, &key).map_err(|err| incomplete(err.to_string()))?
    else {
        return Ok(None);
    };
    if !wanted(&claim) {
        return Ok(None);
    }
    ctx.update_refs_for(&[(key, Some(oid), None)], "claim")?;
    Ok(Some(claim.view()))
}

/// Release and say so in a report: the field `claim_released` and one line of text.
pub(crate) fn forget(ctx: &Ctx, cid: &str, report: &mut Report) {
    if let Ok(Some(released)) = release(ctx, cid) {
        note_release(report, &released);
    }
}

pub(crate) fn note_release(report: &mut Report, released: &serde_json::Value) {
    let _ = writeln!(
        report.text,
        "claim released: {} ({})",
        released["agent"].as_str().unwrap_or("?"),
        released["role"].as_str().unwrap_or("unknown"),
    );
    report.field("claim_released", released.clone());
}

/// `review start`: the claim of the author goes to the first reviewer, who is at work now. Returns
/// the new claim and, when there was one, the claim that was handed over. The reviewer works in own
/// copies, not in the Change worktree: the claim only shows who is on it.
pub(crate) fn handover(ctx: &Ctx, cid: &str, reviewer: &str, head: ObjectId) -> Result<Taken> {
    take(ctx, cid, &Who::named(reviewer, Role::Reviewer), head)
}

/// The agent that owns the work of a Change according to its claim, if there is one.
pub(crate) fn work_owner_of(ctx: &Ctx, cid: &str) -> Option<String> {
    let key = claim_change_ref(cid).ok()?;
    let (_, claim) = read_claim(&ctx.repo, &key).ok()??;
    claim.work_owner().map(str::to_owned)
}

/// `review post` by the reviewer who holds the claim: the claim goes back to the owner of the work as
/// `author`, or is released when no owner is recorded. Returns the claim of the reviewer.
pub(crate) fn finish_review(
    ctx: &Ctx,
    cid: &str,
    reviewer: &str,
    head: ObjectId,
) -> Option<serde_json::Value> {
    let key = claim_change_ref(cid).ok()?;
    let (_, claim) = read_claim(&ctx.repo, &key).ok()??;
    if claim.owner.agent != reviewer || claim.role != Some(Role::Reviewer) {
        return None;
    }
    let back = claim.work_owner.clone();
    let released = claim.view();
    match back {
        Some(owner) => {
            take(ctx, cid, &Who::named(&owner, Role::Author), head).ok()?;
        }
        None => {
            release_if(ctx, cid, reviewer, Role::Reviewer).ok()?;
        }
    }
    Some(released)
}

/// `stw claim --prune`: release the claims of Changes that are landed or abandoned. A claim of an open
/// Change, of a branch, or of a Change without a record is kept.
pub(super) fn prune(ctx: &Ctx, dry_run: bool) -> Result<Report> {
    let live = ctx.ids(LIVE)?;
    let closed = ctx.ids(CLOSED)?;
    let mut report = Report::new(if dry_run { "planned" } else { "done" });
    let mut released = Vec::new();
    let mut kept = 0usize;
    for reference in ctx.repo.references()?.prefixed(PREFIX)? {
        let reference = reference.map_err(|err| incomplete(err.to_string()))?;
        if released.len() + kept == MAX_CLAIMS {
            return Err(incomplete("claim list exceeds 1,000 records"));
        }
        let key = reference.name().as_bstr().to_string();
        let (oid, claim) = read_claim(&ctx.repo, &key)
            .map_err(|err| incomplete(err.to_string()))?
            .ok_or_else(|| incomplete("a claim changed while it was being read"))?;
        let cid = claim.subject.strip_prefix("change:");
        let gone = cid.filter(|cid| closed.contains(*cid) && !live.contains(*cid));
        let Some(cid) = gone else {
            kept += 1;
            continue;
        };
        let status = ctx
            .load(cid)
            .map(|change| change.status().to_owned())
            .unwrap_or_else(|_| "closed".into());
        if !dry_run {
            ctx.update_refs_for(&[(key, Some(oid), None)], "claim")?;
        }
        let _ = writeln!(
            report.text,
            "{}{}  {} ({}), Change {status}",
            if dry_run {
                "would release "
            } else {
                "released "
            },
            claim.subject,
            claim.owner.agent,
            claim.role_name(),
        );
        let mut row = claim.view();
        row["subject"] = json!(claim.subject);
        row["status"] = json!(status);
        released.push(row);
    }
    if released.is_empty() {
        report.text = "No claim of a landed or abandoned Change.\n".into();
    } else if dry_run {
        report.text.push_str("nothing was written\n");
    } else {
        report.writes = vec!["local-refs"];
    }
    report.field("dry_run", json!(dry_run));
    report.field("released", json!(released));
    report.field("kept", json!(kept));
    Ok(report)
}
