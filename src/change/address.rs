//! Parse the Change portion before resolving any Git ancestry. Only a
//! numeric first-parent walk or a parent number can reach Git.
use super::{id, Change, Ctx, Refusal, Result};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Selector {
    Current,
    Number(usize),
    Before(usize),
    Reviewed,
    Landed,
}

pub(super) struct Address<'a> {
    pub id: &'a str,
    pub selector: Selector,
    pub ancestry: &'a str,
}

fn positive(value: &str) -> Option<usize> {
    if value.starts_with('0') || !value.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    value.parse().ok()
}

pub(super) fn parse(input: &str) -> Result<Option<Address<'_>>> {
    if input.starts_with("refs/heads/") {
        return Ok(None);
    }
    let Some(at) = input.find(['/', '~', '^', '@', '%']) else {
        return Ok(None);
    };
    let (typed, rest) = input.split_at(at);
    let invalid = || {
        Refusal::usage(
            "bad-address",
            format!("invalid Change address {input:?}"),
            "stw change show ID/2",
        )
    };
    if !id::normalize(typed).is_some_and(|s| id::leads(&s)) {
        return Err(invalid());
    }
    let split = rest.find(['~', '^']).unwrap_or(rest.len());
    let (name, ancestry) = rest.split_at(split);
    let selector = match name {
        "" => Selector::Current,
        "/latest" => Selector::Before(0),
        "/reviewed" => Selector::Reviewed,
        "/landed" => Selector::Landed,
        _ => {
            if let Some(raw) = name.strip_prefix("/-") {
                Selector::Before(positive(raw).ok_or_else(invalid)?)
            } else {
                Selector::Number(
                    name.strip_prefix('/')
                        .and_then(positive)
                        .ok_or_else(invalid)?,
                )
            }
        }
    };
    let mut tail = ancestry;
    while !tail.is_empty() {
        let Some(after) = tail.strip_prefix(['~', '^']) else {
            return Err(invalid());
        };
        tail = after.trim_start_matches(|c: char| c.is_ascii_digit());
        let digits = &after[..after.len() - tail.len()];
        if !digits.is_empty() && digits.parse::<u32>().is_err() {
            return Err(invalid());
        }
    }
    Ok(Some(Address {
        id: typed,
        selector,
        ancestry,
    }))
}

pub(super) fn read(ctx: &Ctx, address: &Address<'_>) -> Result<Change> {
    let id = ctx.resolve(address.id)?;
    super::local_review::addressed(ctx, ctx.load(&id)?, address)
}

/// Explicit local branch names are resolved before any abbreviated Change
/// lookup. A colliding bare prefix still belongs to the Change.
pub(super) fn branch(ctx: &Ctx, raw: &str) -> Result<Option<gix::ObjectId>> {
    if !raw.starts_with("refs/heads/") {
        return Ok(None);
    }
    ctx.reference(raw)?.map(Some).ok_or_else(|| {
        Refusal::new(
            "unknown-branch",
            format!("no branch named {raw}"),
            "stw change list",
        )
    })
}
