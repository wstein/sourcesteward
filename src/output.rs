//! Helpers shared by the commands: JSON building and printing.
use serde_json::Value;

/// `Some(x)` -> string, `None` -> JSON null.
pub fn jopt<S: AsRef<str>>(s: Option<S>) -> Value {
    match s {
        Some(s) => Value::String(s.as_ref().to_string()),
        None => Value::Null,
    }
}

/// Empty string -> null, like the prototype's `jsn`.
pub fn jne(s: &str) -> Value {
    if s.is_empty() {
        Value::Null
    } else {
        Value::String(s.to_string())
    }
}

/// Lossy path -> string (paths in the output are display strings).
pub fn p2s(p: &std::path::Path) -> String {
    p.to_string_lossy().into_owned()
}

pub fn short(id: &str) -> &str {
    &id[..id.len().min(12)]
}

/// Version of gix this build is pinned to (checked against `Cargo.toml` by a test).
pub const GIX_VERSION: &str = "0.91.0";

/// `engine` field of every JSON document.
pub fn engine() -> String {
    format!("stw {}", version_text())
}

/// Version of this binary with the build revision, and the pinned gix: `0.7.0-dev+ab12cd34 (gitoxide 0.91.0)`.
pub fn version_text() -> String {
    format!("{} (gitoxide {GIX_VERSION})", crate::version::full())
}

/// One compact JSON document on stdout, newline-terminated.
pub fn print_json(v: &Value) {
    println!(
        "{}",
        serde_json::to_string(v).expect("JSON value serializes")
    );
}

/// Keep long and compound shell commands directly copyable.
pub(crate) fn next_line(command: &str, why: &str) -> String {
    if command.chars().count() > 34 || command.contains(" && ") {
        format!("  {command}\n    {why}")
    } else {
        format!("  {command:<34} {why}")
    }
}
