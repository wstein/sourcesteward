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
}

/// A stable code, what happened and what to do next.
#[derive(Clone, Debug)]
pub struct Refusal<P = (), A = ()> {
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

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    pub fn new(kind: Kind, message: impl Into<String>) -> Error {
        Error {
            kind,
            class: Class::Other,
            message: message.into(),
            refusal: None,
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
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl From<crate::commit_write::SignError> for Error {
    fn from(e: crate::commit_write::SignError) -> Error {
        let mut error = Error::repository(format!("{}: {}; try `{}`", e.code, e.message, e.next));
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
    /// The command ran, but at least one repository could not be read or a `sync` run failed on one.
    pub const FAILED: u8 = 1;
    /// Usage error or unusable workspace; nothing was done.
    pub const USAGE: u8 = 2;
    /// SIGINT or SIGTERM stopped a command that handles it (`stw change`).
    pub const INTERRUPTED: u8 = 130;
}
