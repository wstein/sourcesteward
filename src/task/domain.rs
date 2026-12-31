//! Input rules shared by every caller, without a repository handle.
pub fn title(input: &str) -> Result<&str, &'static str> {
    if input.chars().any(char::is_control) {
        return Err("control character in Task title");
    }
    let title = input.trim();
    if title.is_empty() {
        return Err("missing Task title");
    }
    Ok(title)
}

pub fn choose<T: Copy + Eq>(
    streams: &[(&str, T)],
    target: Option<&str>,
    default: Option<T>,
) -> Result<T, String> {
    if target.is_none() && default.is_none() && streams.len() == 1 {
        return Ok(streams[0].1);
    }
    let mut matches = streams
        .iter()
        .filter(|(name, id)| target.map_or(Some(*id) == default, |wanted| wanted == *name));
    if let (Some((_, id)), None) = (matches.next(), matches.next()) {
        return Ok(*id);
    }
    let names = streams
        .iter()
        .map(|(name, _)| *name)
        .collect::<Vec<_>>()
        .join(", ");
    Err(format!(
        "choose a unique Stream with --into (registered: {names})"
    ))
}

/// Only a planned Task can acquire its initial claim. Resolve exactly one target.
pub fn start<T: Eq, S: Copy>(
    open: bool,
    has_base: bool,
    claimed: bool,
    target: T,
    streams: &[(T, S)],
) -> Result<S, &'static str> {
    if claimed {
        return Err("Task already claimed");
    }
    if !open || has_base {
        return Err("expected a planned Task");
    }
    let mut found = streams.iter().filter(|(id, _)| *id == target);
    match (found.next(), found.next()) {
        (Some((_, stream)), None) => Ok(*stream),
        _ => Err("expected one registered target Stream"),
    }
}

/// What the stored Task says about its end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Life {
    Open,
    Landed,
    Abandoned,
}

/// The state every surface shows for a Task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Created,
    Active,
    /// Claimed, but this clone has no checkout for the claim: started elsewhere or interrupted.
    Elsewhere,
    Landed,
    Abandoned,
    /// Stored facts that no command of this version writes, or that cannot be read.
    Unknown,
}

/// `claim` is absent without a claim, and otherwise says whether this clone has its checkout.
pub fn state(life: Life, has_base: bool, claim: Option<bool>) -> State {
    match (life, has_base, claim) {
        (Life::Landed, ..) => State::Landed,
        (Life::Abandoned, ..) => State::Abandoned,
        (Life::Open, false, None) => State::Created,
        (Life::Open, true, Some(true)) => State::Active,
        (Life::Open, true, Some(false)) => State::Elsewhere,
        (Life::Open, ..) => State::Unknown,
    }
}
