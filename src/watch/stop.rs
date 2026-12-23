//! What `stw watch --stream` and `--until-event` say on stderr when they end: why, what a next run still sees, and the
//! command that starts them again. Stdout stays the event stream alone.
use std::ffi::OsString;
use std::io::Write;
use std::time::Duration;

/// Why a stream ended without an error.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    /// SIGINT or SIGTERM; `signals::watch_signal_name` says which.
    Signal,
    MaxIdle,
    Timeout,
    /// An event of `--until-event` was printed.
    Until,
}

impl Stop {
    fn text(self) -> &'static str {
        match self {
            Stop::Signal => crate::signals::watch_signal_name(),
            Stop::MaxIdle => "--max-idle without an event",
            Stop::Timeout => "--timeout reached",
            Stop::Until => "the event of --until-event",
        }
    }
}

/// What a next run of the GitHub watch reports: it compares with the saved state.
pub const MISSED_GITHUB: &str =
    "the next run compares with the saved state and reports what differs then; steps in between are not replayed";
/// What a next run of `--changes` reports: it goes on from the saved cursors.
pub const MISSED_CHANGES: &str =
    "the next run goes on from the saved state and reports new review actions and messages; \
     a Change that starts and closes in between is not reported";

/// `4m12s`, `12s`, `1h0m3s`.
fn elapsed_text(elapsed: Duration) -> String {
    let secs = elapsed.as_secs();
    let (hours, minutes, seconds) = (secs / 3600, secs / 60 % 60, secs % 60);
    if hours > 0 {
        format!("{hours}h{minutes}m{seconds}s")
    } else if minutes > 0 {
        format!("{minutes}m{seconds}s")
    } else {
        format!("{seconds}s")
    }
}

/// One argument as a POSIX shell, bash or zsh reads it back. Control and invisible characters need `$'..'`.
fn quote(arg: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "-_./:=,@%+".contains(c);
    if !arg.is_empty() && !arg.starts_with('=') && arg.chars().all(plain) {
        return arg.to_string();
    }
    let hidden = |c: char| c.is_control() || crate::github::reads::is_invisible(c);
    if !arg.chars().any(hidden) {
        return format!("'{}'", arg.replace('\'', r"'\''"));
    }
    let mut out = String::from("$'");
    for c in arg.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\'' => out.push_str("\\'"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            c if c.is_ascii_control() => out.push_str(&format!("\\x{:02x}", c as u32)),
            c if hidden(c) => out.push_str(&format!("\\U{:08x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('\'');
    out
}

/// The command line that starts the watch again. `--baseline` is left out: it would skip what happened meanwhile.
pub fn restart_command(args: impl IntoIterator<Item = OsString>) -> String {
    args.into_iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .filter(|arg| arg != "--baseline")
        .map(|arg| quote(&arg))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Write the three lines. A reader of stderr that has gone is no error.
pub fn report(
    out: &mut dyn Write,
    why: Stop,
    elapsed: Duration,
    events: u64,
    missed: &str,
    restart: &str,
) {
    let plural = if events == 1 { "" } else { "s" };
    let _ = write!(
        out,
        "stopped: {} after {}, {events} event{plural}\nmissed:  {missed}\nrestart: {restart}\n",
        why.text(),
        elapsed_text(elapsed),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_restart_command_is_read_back_by_the_shell_as_typed() {
        let args = [
            "stw",
            "watch",
            "--state-dir",
            "/tmp/a b",
            "--template-string",
            "merged=it's {pr}",
            "=x",
            "",
            "--baseline",
            "a\nb\u{202e}",
        ];
        assert_eq!(
            restart_command(args.map(OsString::from)),
            r"stw watch --state-dir '/tmp/a b' --template-string 'merged=it'\''s {pr}' '=x' '' $'a\nb\U0000202e'"
        );
    }

    #[test]
    fn the_report_names_reason_time_and_count() {
        let mut out = Vec::new();
        report(
            &mut out,
            Stop::MaxIdle,
            Duration::from_secs(252),
            1,
            "m",
            "stw watch",
        );
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "stopped: --max-idle without an event after 4m12s, 1 event\nmissed:  m\nrestart: stw watch\n"
        );
        assert_eq!(elapsed_text(Duration::from_secs(3603)), "1h0m3s");
    }
}
