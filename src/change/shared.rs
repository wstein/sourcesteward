//! Shared Change identity, update and open-state checks.
use super::*;

/// The commit id of `--expect-head`: in full, so that no abbreviation or name stands for a head
/// that nobody looked at.
pub(super) fn full_id(typed: &str) -> Result<ObjectId> {
    ObjectId::from_hex(typed.as_bytes()).map_err(|_| {
        Refusal::usage(
            "short-sha",
            format!("--expect-head needs the full commit id, not {typed:?}"),
            "stw change show ID",
        )
    })
}

/// Write what [`edges::update`] found: head, record and predecessors in one ref transaction.
/// Returns the change as it is stored now.
pub(super) fn write_update(ctx: &Ctx, before: &Change, update: &edges::Update) -> Result<Change> {
    write_update_with_head_lease(ctx, before, update, before.head)
}

pub(super) fn write_update_with_head_lease(
    ctx: &Ctx,
    before: &Change,
    update: &edges::Update,
    observed: ObjectId,
) -> Result<Change> {
    if !update.changed {
        return Ok(before.clone());
    }
    let cid = &before.id;
    let head = update.change.head;
    let mut after = update.change.clone();
    let command = crate::cli::CHANGE_COMMAND
        .get()
        .map_or("save", |(name, _)| name.as_str());
    let operation = super::stand::save_operation();
    after.number_edges(before, command, operation.as_deref())?;
    let meta = ctx.write_record(&after.meta)?;
    let mut refs = vec![
        (format!("{LIVE}{cid}/head"), Some(observed), Some(head)),
        (format!("{LIVE}{cid}/meta"), before.meta_oid, Some(meta)),
    ];
    for (number, commit) in &update.preds {
        refs.push((format!("{LIVE}{cid}/pred/{number}"), None, Some(*commit)));
    }
    ctx.update_refs(&refs)?;
    after.meta_oid = Some(meta);
    after
        .local
        .insert("saved_head".into(), json!(head.to_string()));
    ctx.save_local(cid, &after.local)?;
    Ok(after)
}

/// A change that a command is about to write, and its id.
pub(super) fn open_change(ctx: &Ctx, typed: &str) -> Result<(String, store::Lock)> {
    let cid = ctx.resolve_for_write(typed)?;
    let lock = ctx.lock(&cid)?;
    crate::signals::arm_stop().map_err(Refusal::failed)?;
    Ok((cid, lock))
}

pub(super) fn require_open(change: &Change) -> Result<()> {
    if change.closed {
        return Err(Refusal::new(
            "change-closed",
            format!("change {} is {}", change.id, change.status()),
            if change.status() == "landed" {
                "stw change start".to_string()
            } else {
                format!("stw change reopen {}", change.id)
            },
        ));
    }
    Ok(())
}
