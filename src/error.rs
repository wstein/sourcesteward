//! Error type shared by all modules. Messages say what failed and, where there is one, what to do next.
use std::fmt;

/// What kind of failure this is; the CLI maps it to an exit code and a hint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Reading or writing a repository (gix, files).
    Repository,
    /// GitHub REST answered with an error status or could not be reached.
    GitHub,
    /// Wrong arguments or workspace (no root, unknown repository name).
    Usage,
}

/// Why a GitHub read failed; `stw status PATH..` shows it as one word.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Class {
    #[default]
    Other,
    /// The `--timeout` of the run passed.
    Timeout,
    Unauthorized,
    Forbidden,
    NotFound,
    RateLimited,
    /// The answer was no JSON or did not have the expected shape.
    Unreadable,
    Unreachable,
}

impl Class {
    pub fn word(self) -> &'static str {
        match self {
            Class::Other => "error",
            Class::Timeout => "timeout",
            Class::Unauthorized => "unauthorized",
            Class::Forbidden => "forbidden",
            Class::NotFound => "not-found",
            Class::RateLimited => "rate-limited",
            Class::Unreadable => "unreadable",
            Class::Unreachable => "unreachable",
        }
    }
}

#[derive(Debug)]
pub struct Error {
    kind: Kind,
    class: Class,
    message: String,
    /// The code and next step of a refusal that has them (`signing-failed`, `refused`).
    refusal: Option<Box<Refusal<(), ()>>>,
    preflight: bool,
}

/// A stable code, what happened and what to do next.
#[derive(Clone, Debug)]
pub struct Refusal<P = (), A = ()> {
    pub(crate) object_writes_unknown: bool,
    pub code: &'static str,
    pub message: String,
    pub next: String,
    pub(crate) exit: u8,
    pub(crate) failed: bool,
    pub(crate) writes: Vec<&'static str>,
    pub(crate) auto_save: Option<A>,
    pub(crate) partial: Option<Box<P>>,
    pub suggestion: Option<String>,
}

impl<P, A> Default for Refusal<P, A> {
    fn default() -> Self {
        Self {
            object_writes_unknown: false,
            code: "failed",
            message: "operation failed".into(),
            next: "stw --help".into(),
            exit: exit::FAILED,
            failed: false,
            writes: Vec::new(),
            auto_save: None,
            partial: None,
            suggestion: None,
        }
    }
}

pub(crate) const OBJECT_WRITES_UNKNOWN: &str = "object-writes-unknown";
pub(crate) const OBJECT_WRITES_UNKNOWN_MESSAGE: &str =
    "git stash create may have written objects; the operation did not complete";

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    pub fn new(kind: Kind, message: impl Into<String>) -> Error {
        Error {
            kind,
            class: Class::Other,
            message: message.into(),
            refusal: None,
            preflight: false,
        }
    }
    pub fn repository(message: impl Into<String>) -> Error {
        Error::new(Kind::Repository, message)
    }
    pub fn github(message: impl Into<String>) -> Error {
        Error::new(Kind::GitHub, message)
    }
    /// A failed GitHub read whose cause is known.
    pub fn github_class(class: Class, message: impl Into<String>) -> Error {
        Error {
            class,
            ..Error::github(message)
        }
    }
    pub fn usage(message: impl Into<String>) -> Error {
        Error::new(Kind::Usage, message)
    }
    /// A valid request refused before the operation starts.
    pub(crate) fn preflight(message: impl Into<String>) -> Error {
        let mut error = Error::repository(message);
        error.preflight = true;
        error
    }
    pub(crate) fn exit_code(&self) -> u8 {
        if self.preflight || self.kind == Kind::Usage {
            exit::USAGE
        } else {
            exit::FAILED
        }
    }
    pub fn kind(&self) -> Kind {
        self.kind
    }
    pub fn class(&self) -> Class {
        self.class
    }
    pub fn refusal(&self) -> Option<&Refusal> {
        self.refusal.as_deref()
    }
    /// The same error, with `note` behind its text.
    pub fn with_note(mut self, note: &str) -> Error {
        self.message = format!("{}; {note}", self.message);
        self
    }
    /// Mark an error from a run that has already started writing.
    pub(crate) fn after_start(mut self) -> Error {
        self.kind = Kind::Repository;
        self.preflight = false;
        self
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl From<crate::commit_write::SignError> for Error {
    fn from(e: crate::commit_write::SignError) -> Error {
        let message = format!("{}: {}; try `{}`", e.code, e.message, e.next);
        let mut error = if e.started {
            Error::repository(message)
        } else {
            Error::preflight(message)
        };
        error.refusal = Some(Box::new(Refusal {
            code: e.code,
            message: e.message,
            next: e.next,
            ..Refusal::default()
        }));
        error
    }
}

/// gix and I/O errors are repository errors. `Error` itself does not implement `std::error::Error`,
/// which keeps this blanket impl coherent.
impl<E: std::error::Error + Send + Sync + 'static> From<E> for Error {
    fn from(e: E) -> Error {
        Error::repository(e.to_string())
    }
}

/// Process exit codes of `stw` (documented in `--help`).
pub mod exit {
    /// Everything that was asked for worked.
    pub const OK: u8 = 0;
    /// A started operation failed, a read failed, or a run returned a partial result.
    pub const FAILED: u8 = 1;
    /// Invalid arguments or a refusal before an operation wrote anything.
    pub const USAGE: u8 = 2;
    /// SIGINT or SIGTERM stopped a command that handles it (`stw change`).
    pub const INTERRUPTED: u8 = 130;
}

#[cfg(test)]
mod code_registry_tests {
    use std::collections::BTreeSet;
    use std::path::Path;

    fn source_files(path: &Path, out: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(path).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                source_files(&path, out);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                out.push(path);
            }
        }
    }

    fn literal_after(text: &str, marker: &str, numeric_first: bool, found: &mut BTreeSet<String>) {
        for (tail, _) in text.match_indices(marker) {
            let mut rest = &text[tail + marker.len()..];
            rest = rest.trim_start();
            if numeric_first && rest.starts_with(|c: char| c.is_ascii_digit()) {
                let Some((_, after)) = rest.split_once(',') else {
                    continue;
                };
                rest = after.trim_start();
            }
            if let Some(after_quote) = rest.strip_prefix('"') {
                if let Some((name, _)) = after_quote.split_once('"') {
                    if !name.is_empty()
                        && name
                            .chars()
                            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
                    {
                        found.insert(name.to_owned());
                    }
                }
            }
        }
    }

    pub(super) fn review_verdict_codes(source: &str) -> BTreeSet<String> {
        let mut codes = BTreeSet::new();
        let initial = source
            .split("let mut result = Assessment {")
            .nth(1)
            .expect("review assessment initializer not found")
            .split("};")
            .next()
            .expect("review assessment initializer is incomplete");
        literal_after(initial, "verdict:", false, &mut codes);
        assert!(!codes.is_empty(), "initial review verdict is missing");
        codes
    }

    #[test]
    fn used_refusal_codes_have_one_documented_entry() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        source_files(&root.join("change"), &mut files);
        files.extend(
            [
                "undo.rs",
                "wake.rs",
                "restack_plan.rs",
                "error.rs",
                "commit_write.rs",
                "cli/files.rs",
                "cli/record.rs",
                "record/commit.rs",
                "record/publish.rs",
                "record/refusals.rs",
                "absorb.rs",
                "absorb_apply.rs",
            ]
            .map(|f| root.join(f)),
        );
        let mut used = BTreeSet::new();
        for path in files {
            let text = std::fs::read_to_string(&path).unwrap();
            for marker in ["Refusal::new(", "Refusal::usage(", "Issue::new(", "refuse("] {
                literal_after(&text, marker, marker == "Issue::new(", &mut used);
            }
            if path.ends_with("undo.rs") {
                for (offset, _) in text.match_indices("refuse(") {
                    let rest = text[offset + "refuse(".len()..].trim_start();
                    if rest.starts_with("if ") {
                        if let Some((condition, _)) = rest.split_once(',') {
                            for code in condition.split('"').skip(1).step_by(2) {
                                if code.chars().all(|c| {
                                    c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'
                                }) {
                                    used.insert(code.to_owned());
                                }
                            }
                        }
                    }
                }
            }
            if path.ends_with("restack.rs") || path.ends_with("wake.rs") {
                for (offset, _) in text.match_indices("problem(") {
                    let rest = &text[offset + "problem(".len()..];
                    if let Some((_, arguments)) = rest.split_once(',') {
                        literal_after(&format!("code:{}", arguments), "code:", false, &mut used);
                    }
                }
            }
            if path.ends_with("message.rs") {
                literal_after(&text, "usage(", false, &mut used);
            }
            if path.ends_with("change/local_review/mod.rs") {
                literal_after(&text, "Self::new(", true, &mut used);
            }
            if path.ends_with("trailer.rs") {
                literal_after(&text, "const HELD_CODE: &str =", false, &mut used);
            }
            if path.ends_with("proof.rs") {
                literal_after(&text, "const SEVERAL_WORK_HEADS: &str =", false, &mut used);
            }
            if path.ends_with("absorb.rs") || path.ends_with("absorb_apply.rs") {
                literal_after(&text, "fail(", false, &mut used);
                literal_after(&text, "code:", false, &mut used);
            }
            literal_after(&text, ".code =", false, &mut used);
            for (offset, _) in text.match_indices("Refusal {") {
                let rest = text[offset + "Refusal {".len()..].trim_start();
                if rest.starts_with("code:") {
                    let field = rest.split_once(',').map_or(rest, |(field, _)| field);
                    literal_after(field, "code:", false, &mut used);
                }
            }
            if path.ends_with("restack_plan.rs") || path.ends_with("commit_write.rs") {
                literal_after(&text, "code:", false, &mut used);
            }
            if path.ends_with("conflict_gate.rs") {
                literal_after(&text, "Some((", false, &mut used);
            }
        }
        // These review refusals receive codes from typed producers instead of literals at the call site.
        let carryover = std::fs::read_to_string(root.join("carryover.rs")).unwrap();
        let reasons = carryover
            .split("impl Reason {")
            .nth(1)
            .unwrap()
            .split("\n}")
            .next()
            .unwrap();
        for line in reasons
            .lines()
            .filter(|line| line.trim_start().starts_with("Reason::"))
        {
            literal_after(line, "=>", false, &mut used);
        }
        let policy = std::fs::read_to_string(root.join("change/local_review/policy.rs")).unwrap();
        let votes = policy
            .split("result.verdict = match vote.value {")
            .nth(1)
            .unwrap()
            .split("};")
            .next()
            .unwrap();
        literal_after(votes, "=>", false, &mut used);
        literal_after(&policy, "result.verdict =", false, &mut used);
        let carry_code = policy
            .split("let code = evidence")
            .nth(1)
            .expect("carry refusal code not found")
            .split("return Err(Issue::new")
            .next()
            .expect("carry refusal code is incomplete");
        literal_after(carry_code, ".map_or(", false, &mut used);
        used.extend(review_verdict_codes(&policy));
        // Unknown is returned as `incomplete` before it can become a refusal code.
        used.remove("unknown");
        let commands =
            std::fs::read_to_string(root.join("change/local_review/commands.rs")).unwrap();
        literal_after(
            &commands,
            "let code = if failures.is_empty() {",
            false,
            &mut used,
        );
        let mut documented = BTreeSet::new();
        for (code, description) in crate::codes::ALL {
            assert!(
                !description.trim().is_empty(),
                "missing description for {code}"
            );
            assert!(
                documented.insert((*code).to_owned()),
                "duplicate code {code}"
            );
        }
        assert_eq!(used, documented);
    }
}

#[cfg(test)]
mod initial_verdict_regression {
    #[test]
    fn initial_review_verdict_is_part_of_the_registry_check() {
        let source = r#"let mut result = Assessment { verdict: "review-probe-initial", ..Assessment::default() };"#;
        let codes = super::code_registry_tests::review_verdict_codes(source);
        assert!(codes.contains("review-probe-initial"), "{codes:?}");
    }
}
