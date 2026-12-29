//! The one place that writes a commit stw makes itself, signed where Git is set to sign (`commit.gpgsign`).
//!
//! stw builds the object and only the signer runs, with Git's own setting: `gpg.format`, `user.signingkey`, the programs
//! and `gpg.ssh.defaultKeyCommand`. Every other header, the author, the committer and the dates stay as built. A commit
//! is signed before any ref, index or file is written, so a failure changes nothing but loose objects. A program named in
//! the repository's own config is never started. Records under `refs/stw/`, checkpoints and previews are not written here
//! and stay unsigned.
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use gix::bstr::{BString, ByteSlice};
use gix::objs::WriteTo;
use gix::ObjectId;

use crate::git_runner::GitError;

/// The signature header of a SHA-1 repository.
const HEADER: &str = "gpgsig";

#[derive(Debug)]
pub(crate) struct SignError {
    pub code: &'static str,
    pub started: bool,
    pub message: String,
    pub next: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Format {
    OpenPgp,
    X509,
    Ssh,
}

impl Format {
    /// The kind of block its signer writes.
    fn block(self) -> &'static str {
        match self {
            Format::OpenPgp => "PGP SIGNATURE",
            Format::X509 => "SIGNED MESSAGE",
            Format::Ssh => "SSH SIGNATURE",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Format::OpenPgp => "openpgp",
            Format::X509 => "x509",
            Format::Ssh => "ssh",
        }
    }
}

struct Setup {
    format: Format,
    program: OsString,
    key: Option<String>,
    key_command: Option<String>,
    dir: PathBuf,
}

/// The kind of signature `value` is: one armored block of a known kind from its first to its last line, with content
/// and nothing around it (one final newline aside). `None` for anything else.
pub(crate) fn signature_block(value: &[u8]) -> Option<&'static str> {
    let value = value.strip_suffix(b"\n").unwrap_or(value);
    let lines: Vec<&[u8]> = value.split(|byte| *byte == b'\n').collect();
    let marker = |line: &[u8]| line.starts_with(b"-----BEGIN ") || line.starts_with(b"-----END ");
    let [first, body @ .., last] = lines.as_slice() else {
        return None;
    };
    if body.iter().all(|line| line.is_empty()) || body.iter().any(|line| marker(line)) {
        return None;
    }
    ["SSH SIGNATURE", "PGP SIGNATURE", "SIGNED MESSAGE"]
        .into_iter()
        .find(|kind| {
            *first == format!("-----BEGIN {kind}-----").as_bytes()
                && *last == format!("-----END {kind}-----").as_bytes()
        })
}

/// Whether Git says that it wrote no commit, whatever the reason.
pub(crate) fn git_wrote_no_commit(said: &str) -> bool {
    ["failed to write commit object", "user.signingkey"]
        .iter()
        .any(|w| said.contains(w))
}

/// Whether Git's own words say that it could not sign a commit: every failure of the signer ends a commit with the
/// first of these, a missing ssh key with the second. A store that cannot be written is something else; only Git's
/// whole phrases say that, the signer prints what it likes.
pub(crate) fn git_could_not_sign(said: &str) -> bool {
    let says = |words: &[&str]| words.iter().any(|w| said.contains(w));
    !says(&[
        "insufficient permission for adding an object to repository database",
        "unable to write loose object file",
        "error: unable to create temporary file",
    ]) && git_wrote_no_commit(said)
}

/// The signing setting of one repository, read once per operation.
pub(crate) struct Signer(Option<Setup>);

fn failed(message: impl Into<String>, next: &str) -> SignError {
    SignError {
        code: "signing-failed",
        started: true,
        message: message.into(),
        next: next.to_string(),
    }
}

fn preflight(message: impl Into<String>, next: &str) -> SignError {
    let mut error = failed(message, next);
    error.started = false;
    error
}

/// The last value of `section.<sub>.key` for any of the subsections `subs`, and whether the repository itself (its local
/// or worktree config, also through an include) names it anywhere.
fn lookup(
    repo: &gix::Repository,
    section: &str,
    subs: &[Option<&str>],
    key: &str,
) -> (Option<String>, bool) {
    let snapshot = repo.config_snapshot();
    let (mut value, mut own) = (None, false);
    for found in snapshot.plumbing().sections() {
        let header = found.header();
        let sub = header.subsection_name().map(|s| s.to_string());
        if !header.name().to_string().eq_ignore_ascii_case(section)
            || !subs.contains(&sub.as_deref())
        {
            continue;
        }
        if let Some(text) = found.body().value(key) {
            value = Some(text.to_str_lossy().into_owned());
            own |= matches!(
                found.meta().source,
                gix::config::Source::Local | gix::config::Source::Worktree
            );
        }
    }
    (value, own)
}

/// `~/` as Git reads a path setting.
fn expand(path: &str) -> OsString {
    match (path.strip_prefix("~/"), std::env::var_os("HOME")) {
        (Some(rest), Some(home)) => Path::new(&home).join(rest).into_os_string(),
        _ => path.into(),
    }
}

/// The words of a command line setting: blanks separate, quotes and backslashes keep them.
fn words(line: &str) -> Vec<String> {
    let (mut out, mut word, mut quote, mut started) = (Vec::new(), String::new(), None, false);
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match (c, quote) {
            ('\\', None | Some('"')) => {
                word.extend(chars.next());
                started = true;
            }
            ('"' | '\'', None) => (quote, started) = (Some(c), true),
            (c, Some(open)) if c == open => quote = None,
            (c, None) if c.is_whitespace() => {
                if started {
                    out.push(std::mem::take(&mut word));
                    started = false;
                }
            }
            (c, _) => {
                word.push(c);
                started = true;
            }
        }
    }
    if started {
        out.push(word);
    }
    out
}

/// A signing setting in the environment is refused: gix reads `GIT_CONFIG_COUNT`, and the Git that stw starts is given
/// neither that variable nor `GIT_CONFIG_PARAMETERS`, so one command would sign otherwise than another, or a commit
/// would stay unsigned without a word.
fn refuse_environment_settings() -> Result<(), SignError> {
    let count = std::env::var("GIT_CONFIG_COUNT")
        .ok()
        .and_then(|count| count.trim().parse::<usize>().ok())
        .unwrap_or(0);
    let counted = (0..count)
        .map_while(|index| std::env::var_os(format!("GIT_CONFIG_KEY_{index}")))
        .map(|key| ("GIT_CONFIG_COUNT", key.to_string_lossy().into_owned()));
    let parameters = std::env::var_os("GIT_CONFIG_PARAMETERS")
        .map(|all| crate::oplog::hooks::parameter_words(&all.to_string_lossy()))
        .unwrap_or_default()
        .into_iter()
        .map(|word| {
            let key = word.split_once('=').map_or(word.as_str(), |(key, _)| key);
            ("GIT_CONFIG_PARAMETERS", key.to_string())
        });
    match counted.chain(parameters).find(|(_, key)| signing_key(key)) {
        None => Ok(()),
        Some((variable, key)) => Err(SignError {
            code: "refused",
            started: false,
            message: format!(
                "the signing setting {key} comes from {variable}, which stw does not pass on to Git; write it into \
                 your Git config, or into a file named by GIT_CONFIG_GLOBAL; nothing was changed"
            ),
            next: "git config --show-origin --get-regexp '^(commit\\.gpgsign|user\\.signingkey|gpg\\.)'".into(),
        }),
    }
}

/// `commit.gpgsign`, `user.signingkey`, `gpg.format`, `gpg.program` and `gpg.<format>.*`.
fn signing_key(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    matches!(
        key.as_str(),
        "commit.gpgsign" | "user.signingkey" | "gpg.format" | "gpg.program"
    ) || (key.starts_with("gpg.") && key.matches('.').count() > 1)
}

impl Signer {
    /// The setting of `repo` (a worktree, so that its own config and `includeIf` count).
    pub(crate) fn load(repo: &gix::Repository) -> Result<Signer, SignError> {
        refuse_environment_settings()?;
        let on = repo
            .config_snapshot()
            .try_boolean("commit.gpgsign")
            .map_err(|_| {
                preflight(
                    "commit.gpgsign is no boolean; nothing was changed",
                    "git config --show-origin --get commit.gpgsign",
                )
            })?
            .unwrap_or(false);
        if !on {
            return Ok(Signer(None));
        }
        let format = match lookup(repo, "gpg", &[None], "format").0.as_deref() {
            None | Some("openpgp") => Format::OpenPgp,
            Some("x509") => Format::X509,
            Some("ssh") => Format::Ssh,
            Some(other) => {
                return Err(preflight(
                    format!(
                        "gpg.format {other:?} is not openpgp, x509 or ssh; nothing was changed"
                    ),
                    "git config --show-origin --get gpg.format",
                ))
            }
        };
        let subs: &[Option<&str>] = match format {
            // `gpg.program` is the older name of `gpg.openpgp.program`
            Format::OpenPgp => &[None, Some("openpgp")],
            Format::X509 => &[Some("x509")],
            Format::Ssh => &[Some("ssh")],
        };
        // of every format: Git may come to another one than stw
        let own_program = [None, Some("openpgp"), Some("x509"), Some("ssh")]
            .iter()
            .any(|sub| lookup(repo, "gpg", &[*sub], "program").1);
        let (key_command, own_command) = lookup(repo, "gpg", &[Some("ssh")], "defaultKeyCommand");
        if own_program || own_command {
            return Err(SignError {
                code: "refused",
                started: false,
                message: "the repository's own config names a signing program (gpg.program, gpg.<format>.program or \
                          gpg.ssh.defaultKeyCommand); stw starts only one of your global or system config; nothing was \
                          changed"
                    .into(),
                next: "git config --local --get-regexp '^gpg\\.'".into(),
            });
        }
        let program = lookup(repo, "gpg", subs, "program").0;
        let key_command = key_command.filter(|_| matches!(format, Format::Ssh));
        let fallback = match format {
            Format::OpenPgp => "gpg",
            Format::X509 => "gpgsm",
            Format::Ssh => "ssh-keygen",
        };
        Ok(Signer(Some(Setup {
            format,
            program: program.map_or_else(|| fallback.into(), |p| expand(&p)),
            key: lookup(repo, "user", &[None], "signingkey")
                .0
                .filter(|key| !key.is_empty()),
            key_command,
            dir: repo.workdir().unwrap_or_else(|| repo.git_dir()).to_owned(),
        })))
    }

    /// Whether commits are signed.
    pub(crate) fn on(&self) -> bool {
        self.0.is_some()
    }

    /// What to try after a signature that was not made.
    pub(crate) fn next(&self) -> &'static str {
        self.0.as_ref().map_or("git fsck", |setup| setup.next())
    }

    /// Sign the commits one run has just written. `written` are exactly these, parents before children and each once
    /// (the caller's duty, nothing checks it: a child before its parent would keep the unsigned one): each is written
    /// again with its parents translated and a signature, and the result maps every old id to the new one. A commit the
    /// run only took over must not be named, it would be rewritten for a signature alone (D-20261223-134). Without
    /// signing the map is empty and nothing is read or written. No ref is touched; `repo` has to read the objects (the
    /// sandbox of a replay, before it is persisted).
    ///
    /// Where to call it: after the preview and every comparison of replayed ids with each other or with a plan, which
    /// name unsigned commits; before conflict records, notes, the journal and any ref move, which name the final ids.
    /// One exception: a check against heads recorded earlier has to see the sealed id.
    pub(crate) fn seal(
        &self,
        repo: &gix::Repository,
        written: &[ObjectId],
    ) -> Result<BTreeMap<ObjectId, ObjectId>, SignError> {
        let mut sealed = BTreeMap::new();
        if self.0.is_none() {
            return Ok(sealed);
        }
        let broken = |e: String| failed(format!("reading a commit to sign: {e}"), "git fsck");
        for &old in written {
            let found = repo.find_commit(old).map_err(|e| broken(e.to_string()))?;
            let decoded = found.decode().map_err(|e| broken(e.to_string()))?;
            let mut commit: gix::objs::Commit =
                decoded.try_into().map_err(|e| broken(format!("{e}")))?;
            for parent in commit.parents.iter_mut() {
                if let Some(&new) = sealed.get(parent) {
                    *parent = new;
                }
            }
            sealed.insert(old, self.write(repo, commit)?);
        }
        Ok(sealed)
    }

    /// Write `commit` into `store`, signed where signing is on. Signature headers it came with are dropped.
    pub(crate) fn write(
        &self,
        store: &gix::Repository,
        mut commit: gix::objs::Commit,
    ) -> Result<ObjectId, SignError> {
        let broken = |e: String| failed(format!("writing a commit: {e}"), "git fsck");
        commit
            .extra_headers
            .retain(|(name, _)| name != HEADER && name != "gpgsig-sha256");
        if let Some(setup) = &self.0 {
            let mut payload = Vec::new();
            commit
                .write_to(&mut payload)
                .map_err(|e| broken(e.to_string()))?;
            let signature = setup.sign(&payload, &commit)?;
            commit.extra_headers.push((HEADER.into(), signature));
        }
        store
            .write_object(&commit)
            .map(|id| id.detach())
            .map_err(|e| broken(e.to_string()))
    }
}

impl Setup {
    fn run(
        &self,
        program: &OsString,
        args: &[OsString],
        input: Option<&[u8]>,
    ) -> Result<(bool, Vec<u8>, String), SignError> {
        let shown = Path::new(program).display().to_string();
        let (status, stdout, stderr) = crate::git_runner::shared()
            .run_signer(&self.dir, program, args, input)
            .map_err(|e| {
                // the texts of the runner name git: say what the signer did
                let why = match e {
                    GitError::NotFound => "the program was not found".to_string(),
                    GitError::Timeout { secs } => {
                        format!("it did not finish within {secs} seconds")
                    }
                    GitError::OutputLimit { stream, limit } => {
                        format!("it wrote more than {limit} bytes to {stream}")
                    }
                    GitError::Spawn(why) => format!("it could not be started: {why}"),
                    GitError::IncompleteOutput { .. } => {
                        "its output was not read to its end".to_string()
                    }
                    other => other.to_string(),
                };
                self.error(&shown, &why)
            })?;
        Ok((
            status.success(),
            stdout,
            String::from_utf8_lossy(&stderr).into_owned(),
        ))
    }

    fn next(&self) -> &'static str {
        match self.format {
            Format::Ssh => "ssh-add",
            _ => "gpg-connect-agent /bye",
        }
    }

    fn error(&self, program: &str, why: &str) -> SignError {
        let next = self.next();
        let lines: Vec<&str> = why
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with("[GNUPG:]"))
            .take(4)
            .collect();
        // the signer's own text reaches the terminal of the user: no control characters
        let plain = |text: &str| text.chars().filter(|c| !c.is_control()).collect::<String>();
        let program = plain(program);
        failed(
            format!(
                "the commit could not be signed ({} with {program}): {}; nothing was changed. A passphrase is asked \
                 only at a terminal; without one the agent must hold the key",
                self.format.name(),
                plain(&crate::git_runner::redact(&lines.join("; "), &[])),
            ),
            next,
        )
    }

    fn sign(&self, payload: &[u8], commit: &gix::objs::Commit) -> Result<BString, SignError> {
        let mut signature = match self.format {
            Format::Ssh => self.sign_ssh(payload)?,
            Format::OpenPgp | Format::X509 => {
                let key = self.key.clone().unwrap_or_else(|| {
                    format!("{} <{}>", commit.committer.name, commit.committer.email)
                });
                let args = ["--status-fd=2", "-bsau", &key].map(OsString::from);
                let (ok, stdout, stderr) = self.run(&self.program, &args, Some(payload))?;
                // as Git: the status line says that a signature was made
                if !ok
                    || !stderr
                        .lines()
                        .any(|l| l.starts_with("[GNUPG:] SIG_CREATED "))
                {
                    return Err(
                        self.error(&Path::new(&self.program).display().to_string(), &stderr)
                    );
                }
                stdout
            }
        };
        signature = signature.replace("\r\n", "\n");
        // a program that says it succeeded and wrote something else must not end up in a commit
        if signature_block(&signature) != Some(self.format.block()) {
            return Err(self.error(
                &Path::new(&self.program).display().to_string(),
                &format!("it wrote no {}", self.format.block().to_lowercase()),
            ));
        }
        Ok(signature.into())
    }

    /// The key as `ssh-keygen -f` takes it, and whether it is a public key whose private half the agent holds.
    fn ssh_key(&self, scratch: &Path) -> Result<(OsString, bool), SignError> {
        let program = Path::new(&self.program).display().to_string();
        let key = match &self.key {
            Some(key) => key.clone(),
            None => {
                let command = self.key_command.as_deref().map(words).unwrap_or_default();
                let Some((first, rest)) = command.split_first() else {
                    return Err(self.error(
                        &program,
                        "either user.signingkey or gpg.ssh.defaultKeyCommand needs to be configured",
                    ));
                };
                let args: Vec<OsString> = rest.iter().map(OsString::from).collect();
                let (ok, stdout, stderr) = self.run(&expand(first), &args, None)?;
                let line = String::from_utf8_lossy(&stdout);
                let line = line.lines().next().unwrap_or_default();
                if !ok || !(line.starts_with("key::") || line.starts_with("ssh-")) {
                    return Err(self.error(
                        first,
                        &format!("gpg.ssh.defaultKeyCommand printed no key: {stderr}"),
                    ));
                }
                line.to_string()
            }
        };
        let literal = key
            .strip_prefix("key::")
            .or_else(|| key.starts_with("ssh-").then_some(key.as_str()));
        let Some(public) = literal else {
            return Ok((expand(&key), false));
        };
        let file = scratch.join("key.pub");
        std::fs::write(&file, format!("{public}\n"))
            .map_err(|e| self.error(&program, &e.to_string()))?;
        Ok((file.into_os_string(), true))
    }

    fn sign_ssh(&self, payload: &[u8]) -> Result<Vec<u8>, SignError> {
        let program = Path::new(&self.program).display().to_string();
        let io = |e: std::io::Error| self.error(&program, &e.to_string());
        let scratch = tempfile::tempdir().map_err(io)?;
        let (key, agent) = self.ssh_key(scratch.path())?;
        let buffer = scratch.path().join("commit");
        std::fs::write(&buffer, payload).map_err(io)?;
        let mut args: Vec<OsString> = ["-Y", "sign", "-n", "git", "-f"].map(OsString::from).into();
        args.push(key);
        if agent {
            args.push("-U".into());
        }
        args.push(buffer.clone().into_os_string());
        let (ok, _, stderr) = self.run(&self.program, &args, None)?;
        if !ok {
            return Err(self.error(&program, &stderr));
        }
        std::fs::read(buffer.with_extension("sig")).map_err(io)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_command_setting_splits_like_a_command_line() {
        assert_eq!(
            super::words(r#"ssh-add  -L "a b" 'c\d' e\ f ''"#),
            ["ssh-add", "-L", "a b", r"c\d", "e f", ""]
        );
    }
}
