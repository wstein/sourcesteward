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
    /// A verified Finish exists and the Task no longer has a claim.
    Finished,
    Landed,
    Abandoned,
    /// Stored facts that no command of this version writes, or that cannot be read.
    Unknown,
}

/// What every surface shows a Task as. This enum and `phase` are the one place where that is derived; a new state
/// (finished, the review states) adds a variant here, and the compiler names what has to follow.
///
/// Precedence, the first that holds, as in the previous viewer: landed or abandoned as stored; unreadable; planned;
/// on its Stream and not finished; started elsewhere; unsaved; not started; in work. The previous viewer puts "your turn"
/// and "postponed" behind "on its Stream", and then "review not read", "ready to land", "in review" and "fix" before
/// "in work"; those facts are not stored yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// Every Record is on the Stream and the Task is not finished.
    OnStream,
    /// No Record and nothing changed in its checkout.
    NotStarted,
    /// No Record, and the checkout is not read.
    Unread,
    /// The checkout holds commits that are no Record.
    Unsaved,
    InWork,
    Planned,
    /// Claimed, and this clone has no checkout for the claim.
    Elsewhere,
    /// Finished with every Record on the Stream: done, though no landing is recorded.
    FinishedOnStream,
    /// The Task is finished, but whether its Records are on the Stream could not be established.
    FinishedStreamUnknown,
    Finished,
    Landed,
    Abandoned,
    Unreadable,
}

impl Phase {
    /// Stable spelling shared by the command line and the Monitor.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OnStream => "on-stream",
            Self::NotStarted => "not-started",
            Self::Unread => "unread",
            Self::Unsaved => "unsaved",
            Self::InWork => "in-work",
            Self::Planned => "planned",
            Self::Elsewhere => "elsewhere",
            Self::FinishedOnStream => "finished-on-stream",
            Self::FinishedStreamUnknown => "finished-stream-unknown",
            Self::Finished => "finished",
            Self::Landed => "landed",
            Self::Abandoned => "abandoned",
            Self::Unreadable => "unreadable",
        }
    }
}

/// What the checkout of a Task tells; absent values are not read.
#[derive(Debug, Default, Clone, Copy)]
pub struct Checkout {
    /// Whether a file differs from the base.
    pub changed: Option<bool>,
    pub unrecorded: Option<u64>,
}

pub fn phase(state: State, records: usize, on_stream: bool, checkout: Checkout) -> Phase {
    let on_stream = records > 0 && on_stream;
    let unrecorded = checkout.unrecorded.unwrap_or(0) > 0;
    match state {
        State::Landed => Phase::Landed,
        State::Abandoned => Phase::Abandoned,
        State::Unknown => Phase::Unreadable,
        State::Created => Phase::Planned,
        // Nothing is left to do: finished, and every Record is on the Stream. No landing is claimed.
        State::Finished if on_stream => Phase::FinishedOnStream,
        State::Finished => Phase::Finished,
        State::Active | State::Elsewhere if on_stream => Phase::OnStream,
        State::Elsewhere => Phase::Elsewhere,
        State::Active if unrecorded => Phase::Unsaved,
        State::Active if records == 0 && checkout.changed.is_none() => Phase::Unread,
        State::Active if records == 0 && checkout.changed == Some(false) => Phase::NotStarted,
        State::Active => Phase::InWork,
    }
}

/// Whether reading the checkout of a Task can still change what `phase` says of it: until it is read, no state is
/// claimed. What the Records alone prove, and a state without a checkout to read, stay as they are.
pub fn awaits_checkout(state: State, records: usize, on_stream: bool) -> bool {
    match state {
        State::Active => records == 0 || !on_stream,
        State::Elsewhere | State::Finished => records > 0 && !on_stream,
        _ => false,
    }
}

/// The tool an agent works with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    Claude,
    Codex,
    Grok,
    Agy,
}

impl Tool {
    /// From the start of an agent's name; a name that says none stays without one.
    pub fn of_agent(name: &str) -> Option<Self> {
        let first = name
            .split(|c: char| !c.is_ascii_alphanumeric())
            .next()?
            .to_ascii_lowercase();
        match first.as_str() {
            "claude" | "opus" | "sonnet" | "haiku" | "fable" => Some(Self::Claude),
            "codex" | "gpt" => Some(Self::Codex),
            "grok" => Some(Self::Grok),
            "agy" | "gemini" => Some(Self::Agy),
            _ => None,
        }
    }

    /// From the `Co-Authored-By` lines of a commit message, by the address that the tool signs with.
    pub fn of_message(message: &str) -> Option<Self> {
        message.lines().rev().find_map(|line| {
            let (key, value) = line.split_once(':')?;
            if !key.eq_ignore_ascii_case("co-authored-by") {
                return None;
            }
            let value = value.trim_end().to_ascii_lowercase();
            if value.ends_with("<noreply@anthropic.com>") {
                Some(Self::Claude)
            } else if value.ends_with("<noreply@openai.com>") {
                Some(Self::Codex)
            } else {
                None
            }
        })
    }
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

#[cfg(test)]
mod phase_tests {
    use super::*;

    #[test]
    fn an_unread_checkout_claims_no_state_that_reading_could_change() {
        for (state, records, on_stream, expected) in [
            (State::Active, 0, false, true),
            (State::Active, 1, false, true),
            (State::Active, 1, true, false),
            (State::Elsewhere, 1, false, true),
            (State::Elsewhere, 1, true, false),
            (State::Elsewhere, 0, false, false),
            (State::Finished, 1, false, true),
            (State::Finished, 1, true, false),
            (State::Finished, 0, false, false),
            (State::Created, 0, false, false),
            (State::Landed, 1, false, false),
            (State::Abandoned, 1, false, false),
            (State::Unknown, 1, false, false),
        ] {
            assert_eq!(
                awaits_checkout(state, records, on_stream),
                expected,
                "{state:?} {records} {on_stream}"
            );
        }
    }

    #[test]
    fn the_first_state_that_holds() {
        let dirty = Checkout {
            changed: Some(true),
            unrecorded: Some(0),
        };
        let ahead = Checkout {
            changed: Some(true),
            unrecorded: Some(2),
        };
        let unread = Checkout::default();
        let clean = Checkout {
            changed: Some(false),
            unrecorded: Some(0),
        };
        for (state, records, on_stream, checkout, expected) in [
            (State::Active, 0, false, clean, Phase::NotStarted),
            (State::Active, 0, true, clean, Phase::NotStarted),
            (State::Active, 0, false, unread, Phase::Unread),
            (State::Active, 0, false, dirty, Phase::InWork),
            (State::Active, 1, false, unread, Phase::InWork),
            (State::Active, 0, false, ahead, Phase::Unsaved),
            (State::Active, 1, false, ahead, Phase::Unsaved),
            (State::Active, 1, true, ahead, Phase::OnStream),
            (State::Elsewhere, 1, true, unread, Phase::OnStream),
            (State::Elsewhere, 1, false, unread, Phase::Elsewhere),
            (State::Finished, 1, true, unread, Phase::FinishedOnStream),
            (State::Finished, 1, false, ahead, Phase::Finished),
            (State::Created, 0, false, unread, Phase::Planned),
            (State::Landed, 1, true, unread, Phase::Landed),
            (State::Abandoned, 1, true, unread, Phase::Abandoned),
            (State::Unknown, 1, true, unread, Phase::Unreadable),
        ] {
            assert_eq!(phase(state, records, on_stream, checkout), expected);
        }
    }
}
