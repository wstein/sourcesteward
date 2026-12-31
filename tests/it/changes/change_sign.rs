//! stw signs the commits it writes where Git is set to sign (`commit.gpgsign`): here the stamp of `save` and the copy
//! `undo` of a saved stand makes. Every key is made here, in a temp dir.
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::Value;

use super::change::{fixture, git, git_config, reference, start};
use super::change_resolve::solve;
use crate::common::Fx;

struct Signing {
    fx: Fx,
    id: String,
    ws: PathBuf,
    /// HOME of the signing runs: the "global" Git config of a test.
    home: tempfile::TempDir,
}

fn run_ok(program: &str, args: &[&str], env: &[(&str, &Path)]) {
    let mut command = Command::new(program);
    command.args(args).stdin(Stdio::null());
    for (name, value) in env {
        command.env(name, value);
    }
    let out = command.output().unwrap();
    assert!(out.status.success(), "{program} {args:?}: {out:?}");
}

fn ssh_key(path: &Path, kind: &str, passphrase: &str) {
    let path = path.to_str().unwrap();
    run_ok(
        "ssh-keygen",
        &["-q", "-t", kind, "-N", passphrase, "-C", "test", "-f", path],
        &[],
    );
}

fn ssh_signing(key: &Path) -> String {
    format!(
        "[commit]\n\tgpgsign = true\n[gpg]\n\tformat = ssh\n[user]\n\tsigningkey = {}\n",
        key.display()
    )
}

/// A change with one commit made by `git commit`: no trailer, so `save` writes it again.
fn signing() -> Signing {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    fs::write(ws.join("b"), "b\n").unwrap();
    git(&ws, &["add", "-A"]);
    git(&ws, &["commit", "-qm", "one"]);
    let home = crate::common::tempdir();
    fs::write(home.path().join(".gitconfig"), "").unwrap();
    Signing { fx, id, ws, home }
}

impl Signing {
    fn ssh(&self, kind: &str) {
        let key = self.home.path().join(format!("key-{kind}"));
        ssh_key(&key, kind, "");
        self.config(&ssh_signing(&key));
    }

    fn config(&self, text: &str) {
        git_config(&self.fx, text);
    }

    fn global(&self, text: &str) {
        fs::OpenOptions::new()
            .append(true)
            .open(self.home.path().join(".gitconfig"))
            .unwrap()
            .write_all(text.as_bytes())
            .unwrap();
    }

    fn command(&self, dir: &Path) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_stw"));
        command
            .current_dir(dir)
            .stdin(Stdio::null())
            .env("STW_ACTOR", "human")
            .env("HOME", self.home.path())
            .env("XDG_CONFIG_HOME", self.home.path())
            .env("GIT_CONFIG_GLOBAL", self.home.path().join(".gitconfig"))
            .env("GNUPGHOME", self.home.path().join("gnupg"))
            .env_remove("SSH_AUTH_SOCK")
            // never a prompt, whatever terminal the tests run at
            .env("SSH_ASKPASS", "/bin/false")
            .env("SSH_ASKPASS_REQUIRE", "force");
        command
    }

    fn save(&self, exit: i32) -> Value {
        let out = self
            .command(&self.fx.path)
            .args(["change", "save", &self.id, "--json"])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(exit), "{out:?}");
        serde_json::from_slice(&out.stdout).unwrap()
    }

    fn head(&self) -> String {
        git(&self.ws, &["rev-parse", "HEAD"])
    }

    fn object(&self, rev: &str) -> String {
        git(&self.ws, &["cat-file", "commit", rev])
    }

    /// Everything a failed signature must leave: the worktree head, the index, the files and the refs.
    fn state(&self) -> String {
        [
            self.head(),
            git(&self.ws, &["ls-files", "--stage"]),
            git(&self.ws, &["status", "--porcelain"]),
            git(
                &self.fx.path,
                &[
                    "for-each-ref",
                    "refs/stw/changes",
                    "refs/stw/backup",
                    "refs/heads",
                ],
            ),
        ]
        .join("\n")
    }

    /// `save` refuses with `code` and changes nothing.
    fn refused(&self, code: &str) -> String {
        let before = self.state();
        let doc = self.save(if code == "signing-failed" { 1 } else { 2 });
        assert_eq!(doc["error"]["code"], code, "{doc}");
        assert_eq!(self.state(), before);
        doc["error"]["message"].as_str().unwrap().to_string()
    }

    /// The commit Git itself signs from the same tree, parent, message and dates as `head`.
    fn as_git_signs_it(&self, head: &str) -> String {
        let field = |format: &str| {
            git(
                &self.ws,
                &["log", "-1", &format!("--format={format}"), head],
            )
        };
        let message = self.home.path().join("message");
        let object = self.object(head);
        let body = object.split_once("\n\n").unwrap().1;
        fs::write(&message, format!("{body}\n")).unwrap();
        let out = Command::new("git")
            .current_dir(&self.ws)
            // the identity of the fixture, and the dates of the commit to reproduce
            .env("GIT_AUTHOR_NAME", "T")
            .env("GIT_AUTHOR_EMAIL", "t@example.com")
            .env("GIT_COMMITTER_NAME", "T")
            .env("GIT_COMMITTER_EMAIL", "t@example.com")
            .env("GIT_AUTHOR_DATE", field("%ad"))
            .env("GIT_COMMITTER_DATE", field("%cd"))
            .args(["commit-tree", "-S", &field("%T"), "-p", &field("%P"), "-F"])
            .arg(&message)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    }
}

#[test]
fn a_stamped_commit_is_the_one_git_would_sign() {
    // ed25519 and rsa signatures are deterministic: the same object gives the same id
    for kind in ["ed25519", "rsa"] {
        let s = signing();
        s.ssh(kind);
        let before = s.head();
        let doc = s.save(0);
        assert_ne!(s.head(), before, "{doc}");
        assert!(s
            .object("HEAD")
            .contains("\ngpgsig -----BEGIN SSH SIGNATURE-----\n"));
        assert_eq!(
            s.as_git_signs_it(&s.head()),
            s.head(),
            "{kind}: {}",
            s.object("HEAD")
        );
    }
}

#[test]
fn without_commit_gpgsign_nothing_is_signed() {
    let s = signing();
    s.ssh("ed25519");
    s.config("[commit]\n\tgpgsign = false\n");
    // a program that would fail is never started
    s.global("[gpg \"ssh\"]\n\tprogram = /bin/false\n");
    s.save(0);
    assert!(!s.object("HEAD").contains("gpgsig"));
}

#[test]
fn a_signature_that_fails_changes_nothing() {
    for (global, config, says) in [
        ("", "[user]\n\tsigningkey = /nowhere/key\n", "ssh-keygen"),
        ("[gpg \"ssh\"]\n\tprogram = /bin/false\n", "", "/bin/false"),
        (
            "[gpg \"ssh\"]\n\tprogram = stw-no-such-signer\n",
            "",
            "not found",
        ),
        ("", "[gpg]\n\tformat = pkcs\n", "gpg.format"),
    ] {
        let s = signing();
        s.ssh("ed25519");
        s.global(global);
        s.config(config);
        let message = if says == "gpg.format" {
            let before = s.state();
            let doc = s.save(2);
            assert_eq!(doc["error"]["code"], "signing-failed", "{doc}");
            assert_eq!(s.state(), before);
            doc["error"]["message"].as_str().unwrap().to_string()
        } else {
            s.refused("signing-failed")
        };
        assert!(
            message.contains(says) && message.contains("nothing was changed"),
            "{message}"
        );
    }
}

#[test]
fn a_locked_key_without_a_terminal_or_agent_stops_at_once() {
    let s = signing();
    let key = s.home.path().join("locked");
    ssh_key(&key, "ed25519", "a passphrase");
    s.config(&ssh_signing(&key));
    let message = s.refused("signing-failed");
    assert!(message.contains("agent"), "{message}");
}

#[test]
fn a_signing_program_of_the_repository_is_never_started() {
    for key in [
        "[gpg]\n\tprogram",
        "[gpg \"ssh\"]\n\tprogram",
        "[gpg \"ssh\"]\n\tdefaultKeyCommand",
    ] {
        for through_include in [false, true] {
            let s = signing();
            s.ssh("ed25519");
            let mark = s.home.path().join("started");
            let program = s.home.path().join("program");
            fs::write(&program, format!("#!/bin/sh\ntouch '{}'\n", mark.display())).unwrap();
            fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
            if key == "[gpg]\n\tprogram" {
                s.config("[gpg]\n\tformat = openpgp\n");
            }
            let text = format!("{key} = {}\n", program.display());
            if through_include {
                let file = s.home.path().join("included");
                fs::write(&file, text).unwrap();
                s.config(&format!("[include]\n\tpath = {}\n", file.display()));
            } else {
                s.config(&text);
            }
            s.refused("refused");
            assert!(!mark.exists(), "{key} {through_include}");
        }
    }
}

impl Signing {
    /// A program of the "global" config that runs `body` (sh).
    fn program(&self, body: &str) -> PathBuf {
        let program = self.home.path().join("signer");
        fs::write(&program, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        program
    }

    /// Signing is on in `format` and its program runs `body`.
    fn faked(&self, format: &str, body: &str) {
        let program = self.program(body);
        self.config(&format!(
            "[commit]\n\tgpgsign = true\n[gpg]\n\tformat = {format}\n"
        ));
        if format == "ssh" {
            self.config("[user]\n\tsigningkey = /nowhere/key\n");
        }
        self.global(&format!(
            "[gpg \"{format}\"]\n\tprogram = {}\n",
            program.display()
        ));
    }
}

/// A gpg that says it signed.
const PGP: &str =
    "printf -- '-----BEGIN PGP SIGNATURE-----\\n\\nx\\n-----END PGP SIGNATURE-----\\n'";
const CREATED: &str = "echo '[GNUPG:] SIG_CREATED D' >&2";

#[test]
fn a_signer_gets_what_it_needs_to_ask_at_a_terminal() {
    let s = signing();
    let seen = s.home.path().join("env");
    s.faked("ssh", &format!("env > '{}'\nexit 1", seen.display()));
    let names = [
        "TERM",
        "TERMINFO",
        "GPG_TTY",
        "LANG",
        "LANGUAGE",
        "LC_ALL",
        "LC_CTYPE",
        "LC_MESSAGES",
        "DISPLAY",
        "WAYLAND_DISPLAY",
        "XAUTHORITY",
        "DBUS_SESSION_BUS_ADDRESS",
        "XDG_RUNTIME_DIR",
        "PINENTRY_USER_DATA",
        "SSH_ASKPASS",
        "SSH_AUTH_SOCK",
        "GNUPGHOME",
    ];
    let mut command = s.command(&s.fx.path);
    for name in names {
        command.env(name, "stw-marker");
    }
    command.env("STW_NOT_PASSED", "stw-marker");
    let out = command.args(["change", "save", &s.id]).output().unwrap();
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let seen = fs::read_to_string(seen).unwrap();
    for name in names {
        assert!(
            seen.lines().any(|l| l == format!("{name}=stw-marker")),
            "{name}: {seen}"
        );
    }
    assert!(!seen.contains("STW_NOT_PASSED"), "{seen}");
}

#[test]
fn a_program_that_reports_success_without_a_signature_is_refused() {
    for (format, body) in [
        (
            "ssh",
            "for a; do last=$a; done; : > \"$last.sig\"".to_string(),
        ),
        (
            "ssh",
            "for a; do last=$a; done; echo nonsense > \"$last.sig\"".to_string(),
        ),
        ("openpgp", CREATED.to_string()),
        ("openpgp", format!("{CREATED}\necho nonsense")),
        // a block, but gpg's status line says nothing was made
        ("openpgp", PGP.to_string()),
        ("x509", format!("{CREATED}\n{PGP}")),
    ] {
        let s = signing();
        s.faked(format, &body);
        s.refused("signing-failed");
    }
}

#[test]
fn what_the_signer_says_reaches_the_report_without_control_characters() {
    let s = signing();
    s.faked("ssh", "printf 'bad \\033[31mkey\\007\\r\\n' >&2\nexit 1");
    let message = s.refused("signing-failed");
    assert!(message.contains("bad [31mkey"), "{message:?}");
    assert!(!message.chars().any(char::is_control), "{message:?}");
}

#[test]
fn openpgp_without_a_signing_key_names_the_committer() {
    let s = signing();
    let seen = s.home.path().join("args");
    s.faked(
        "openpgp",
        &format!(
            "printf '%s\\n' \"$@\" > '{}'\n{CREATED}\n{PGP}",
            seen.display()
        ),
    );
    // the author of the commit stays T <t@example.com>
    s.config("[user]\n\temail = c@example.com\n");
    s.save(0);
    assert_eq!(
        fs::read_to_string(seen).unwrap(),
        "--status-fd=2\n-bsau\nT <c@example.com>\n"
    );
}

#[test]
fn a_signing_program_in_the_config_of_one_worktree_is_never_started() {
    let s = signing();
    s.ssh("ed25519");
    let mark = s.home.path().join("started");
    let program = s.program(&format!("touch '{}'", mark.display()));
    git(&s.fx.path, &["config", "extensions.worktreeConfig", "true"]);
    let program = program.display().to_string();
    git(
        &s.ws,
        &["config", "--worktree", "gpg.ssh.program", &program],
    );
    s.refused("refused");
    assert!(!mark.exists());
}

#[test]
fn a_commit_with_an_encoding_header_is_signed_as_git_signs_it() {
    let s = signing();
    s.config("[i18n]\n\tcommitEncoding = ISO-8859-1\n");
    git(&s.ws, &["commit", "-q", "--amend", "-m", "one, encoded"]);
    s.ssh("ed25519");
    s.save(0);
    let object = s.object("HEAD");
    assert!(
        object.contains("\nencoding ISO-8859-1\ngpgsig -----BEGIN SSH SIGNATURE-----\n"),
        "{object}"
    );
    assert_eq!(s.as_git_signs_it(&s.head()), s.head(), "{object}");
}

/// An agent of this test only, stopped when dropped.
struct Agent(std::process::Child, PathBuf);

impl Drop for Agent {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn agent(home: &Path) -> Agent {
    let socket = home.join("agent.sock");
    let child = Command::new("ssh-agent")
        .args(["-D", "-a"])
        .arg(&socket)
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let agent = Agent(child, socket);
    for _ in 0..500 {
        if agent.1.exists() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    agent
}

#[test]
fn a_key_named_by_its_public_half_is_signed_by_the_agent() {
    for from_command in [false, true] {
        let s = signing();
        let key = s.home.path().join("held");
        ssh_key(&key, "ed25519", "");
        let agent = agent(s.home.path());
        run_ok(
            "ssh-add",
            &["-q", key.to_str().unwrap()],
            &[("SSH_AUTH_SOCK", &agent.1)],
        );
        let public = fs::read_to_string(key.with_extension("pub")).unwrap();
        s.config("[commit]\n\tgpgsign = true\n[gpg]\n\tformat = ssh\n");
        if from_command {
            s.global("[gpg \"ssh\"]\n\tdefaultKeyCommand = ssh-add -L\n");
        } else {
            s.config(&format!(
                "[user]\n\tsigningkey = \"key::{}\"\n",
                public.trim()
            ));
        }
        // only the agent holds the private half
        fs::remove_file(&key).unwrap();
        let out = s
            .command(&s.fx.path)
            .env("SSH_AUTH_SOCK", &agent.1)
            .args(["change", "save", &s.id])
            .output()
            .unwrap();
        assert!(out.status.success(), "{from_command}: {out:?}");
        assert!(s.object("HEAD").contains("-----BEGIN SSH SIGNATURE-----"));
    }
}

/// Is `program` installed? A test that cannot run says so on the real stderr, past the capture of the test runner.
fn installed(program: &str) -> bool {
    let found = std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .any(|d| d.join(program).is_file());
    if !found {
        let _ = writeln!(
            std::io::stderr(),
            "SKIPPED (not run): {program} is not installed"
        );
    }
    found
}

/// The throwaway GnuPG home of a test; its daemons are stopped when dropped.
struct GnupgHome(PathBuf);

impl GnupgHome {
    fn new(home: &Path) -> GnupgHome {
        let dir = home.join("gnupg");
        fs::create_dir(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        GnupgHome(dir)
    }
}

impl Drop for GnupgHome {
    fn drop(&mut self) {
        let _ = Command::new("gpgconf")
            .arg("--homedir")
            .arg(&self.0)
            .args(["--kill", "all"])
            .output();
    }
}

fn verified(s: &Signing, gnupg: &GnupgHome) {
    let ws = s.ws.to_str().unwrap();
    run_ok(
        "git",
        &["-C", ws, "verify-commit", "HEAD"],
        &[("GNUPGHOME", &gnupg.0)],
    );
}

#[test]
fn openpgp_signs_with_the_key_of_the_committer() {
    if !installed("gpg") {
        return;
    }
    let s = signing();
    let gnupg = GnupgHome::new(s.home.path());
    let new_key = [
        "--batch",
        "--passphrase",
        "",
        "--quick-gen-key",
        "T <t@example.com>",
        "ed25519",
        "sign",
        "never",
    ];
    run_ok("gpg", &new_key, &[("GNUPGHOME", &gnupg.0)]);
    s.config("[commit]\n\tgpgsign = true\n");
    s.save(0);
    assert!(s
        .object("HEAD")
        .contains("\ngpgsig -----BEGIN PGP SIGNATURE-----\n"));
    verified(&s, &gnupg);
}

#[test]
fn x509_signs_through_gpgsm() {
    if !installed("gpgsm") {
        return;
    }
    let s = signing();
    let gnupg = GnupgHome::new(s.home.path());
    let env: &[(&str, &Path)] = &[("GNUPGHOME", &gnupg.0)];
    // a self-signed certificate without passphrase, trusted by this home only
    let parameters = s.home.path().join("parameters");
    fs::write(
        &parameters,
        "%no-protection\nKey-Type: RSA\nKey-Length: 2048\nKey-Usage: sign\nSerial: random\nName-DN: CN=T\n\
         Name-Email: t@example.com\nNot-After: 2099-01-01\n",
    )
    .unwrap();
    let certificate = s.home.path().join("certificate.pem");
    let (out, params) = (certificate.to_str().unwrap(), parameters.to_str().unwrap());
    // loopback with an empty passphrase: no pinentry
    let new = [
        "--batch",
        "--pinentry-mode",
        "loopback",
        "--passphrase",
        "",
        "--armor",
        "--output",
        out,
        "--gen-key",
        params,
    ];
    run_ok("gpgsm", &new, env);
    run_ok("gpgsm", &["--batch", "--import", out], env);
    let listed = Command::new("gpgsm")
        .args(["--batch", "--with-colons", "--list-keys"])
        .env("GNUPGHOME", &gnupg.0)
        .output()
        .unwrap();
    let fingerprint = String::from_utf8_lossy(&listed.stdout)
        .lines()
        .find_map(|l| {
            l.strip_prefix("fpr:").map(|rest| {
                rest.split(':')
                    .find(|field| !field.is_empty())
                    .unwrap_or_default()
                    .to_string()
            })
        })
        .expect("a certificate");
    fs::write(
        gnupg.0.join("trustlist.txt"),
        format!("{fingerprint} S relax\n"),
    )
    .unwrap();
    fs::write(gnupg.0.join("gpgsm.conf"), "disable-crl-checks\n").unwrap();
    // gpgsm finds no certificate by "name <email>": name it, as with Git
    s.config(&format!("[commit]\n\tgpgsign = true\n[gpg]\n\tformat = x509\n[user]\n\tsigningkey = 0x{fingerprint}\n"));
    s.save(0);
    assert!(s
        .object("HEAD")
        .contains("\ngpgsig -----BEGIN SIGNED MESSAGE-----\n"));
    verified(&s, &gnupg);
}

#[test]
fn the_copy_undo_makes_of_a_saved_stand_is_signed() {
    let s = signing();
    s.ssh("ed25519");
    s.save(0);
    fs::write(s.ws.join("c"), "c\n").unwrap();
    git(&s.ws, &["add", "-A"]);
    git(&s.ws, &["commit", "-qm", "two"]);
    s.save(0);
    let two = reference(&s.fx, &s.id, "head");
    let undo = |exit: i32| {
        let out = s.command(&s.ws).args(["undo", "--json"]).output().unwrap();
        assert_eq!(out.status.code(), Some(exit), "{out:?}");
        serde_json::from_slice::<Value>(&out.stdout).unwrap()
    };
    // a signature that fails: the stand stays as it is
    s.global("[gpg \"ssh\"]\n\tprogram = /bin/false\n");
    let before = s.state();
    let doc = undo(1);
    assert_eq!(doc["error"]["code"], "signing-failed", "{doc}");
    assert_eq!(doc["outcome"], "failed", "{doc}");
    assert_eq!(s.state(), before);
    fs::write(s.home.path().join(".gitconfig"), "").unwrap();
    undo(0);
    let back = reference(&s.fx, &s.id, "head");
    assert_ne!(back, two);
    assert!(s.object(&back).contains("-----BEGIN SSH SIGNATURE-----"));
}

// The commands that write commits again: each signs what it wrote, after its preview, and a signature that fails
// part of the way moves nothing.

impl Signing {
    fn stw(&self, dir: &Path, args: &[&str], exit: i32) -> (Value, String) {
        let out = self.command(dir).args(args).output().unwrap();
        assert_eq!(out.status.code(), Some(exit), "{args:?} {out:?}");
        let doc = serde_json::from_slice(&out.stdout).unwrap_or(Value::Null);
        (
            doc,
            format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            ),
        )
    }

    /// Signing is on, and the signer works `good` times and then fails.
    fn signing_that_stops_after(&self, good: u32) {
        self.ssh("ed25519");
        let count = self.home.path().join("count");
        let program = self.program(&format!(
            "n=$(cat '{0}' 2>/dev/null || echo 0); echo $((n + 1)) > '{0}'\n\
             [ \"$n\" -lt {good} ] || {{ echo refused-by-the-test >&2; exit 1; }}\nexec ssh-keygen \"$@\"",
            count.display()
        ));
        self.global(&format!(
            "[gpg \"ssh\"]\n\tprogram = {}\n",
            program.display()
        ));
    }

    /// Each of the newest `count` commits of `rev` is signed as Git would sign it; the one below them is not.
    fn signed_as_git_does(&self, rev: &str, count: usize) {
        for n in 0..count {
            let at = git(&self.ws, &["rev-parse", &format!("{rev}~{n}")]);
            let object = self.object(&at);
            assert!(
                object.contains("\ngpgsig -----BEGIN SSH SIGNATURE-----\n"),
                "{n}: {object}"
            );
            assert_eq!(self.as_git_signs_it(&at), at, "{n}: {object}");
        }
        let below = self.object(&format!("{rev}~{count}"));
        assert!(!below.contains("\ngpgsig "), "{below}");
    }

    fn commit_file(&self, dir: &Path, name: &str, text: &str) {
        fs::write(dir.join(name), text).unwrap();
        git(dir, &["add", name]);
        git(dir, &["commit", "-qm", name]);
    }

    /// Refs, head, index and files of `dir`.
    fn whole(&self, dir: &Path) -> String {
        [
            git(dir, &["rev-parse", "HEAD"]),
            git(dir, &["ls-files", "--stage"]),
            git(dir, &["status", "--porcelain"]),
            git(dir, &["for-each-ref"]),
        ]
        .join("\n")
    }
}

/// A saved, unsigned change of three commits, and a staged fix of a line of the first.
fn to_absorb() -> Signing {
    let s = signing();
    s.commit_file(&s.ws, "f", "one\n");
    s.commit_file(&s.ws, "g", "two\n");
    s.save(0);
    fs::write(s.ws.join("b"), "b fixed\n").unwrap();
    git(&s.ws, &["add", "b"]);
    s
}

#[test]
fn absorb_signs_every_commit_it_writes_again_and_the_plan_stays_the_same() {
    let s = to_absorb();
    let plan = |s: &Signing| {
        s.stw(&s.ws, &["change", "absorb", "--plan", "--json"], 0).0["plan_sum"].clone()
    };
    let unsigned = plan(&s);
    s.ssh("ed25519");
    let sum = plan(&s);
    assert_eq!(sum, unsigned);
    let before = s.head();
    s.stw(
        &s.ws,
        &[
            "change",
            "absorb",
            "--apply",
            "--plan-sum",
            sum.as_str().unwrap(),
        ],
        0,
    );
    s.signed_as_git_does("HEAD", 3);
    s.stw(&s.ws, &["undo"], 0);
    assert_eq!(s.head(), before);
}

#[test]
fn absorb_moves_nothing_when_the_second_signature_fails() {
    let s = to_absorb();
    s.signing_that_stops_after(1);
    let sum = s.stw(&s.ws, &["change", "absorb", "--plan", "--json"], 0).0["plan_sum"].clone();
    let before = s.whole(&s.ws);
    let (_, said) = s.stw(
        &s.ws,
        &[
            "change",
            "absorb",
            "--apply",
            "--plan-sum",
            sum.as_str().unwrap(),
        ],
        1,
    );
    assert!(said.contains("refused-by-the-test"), "{said}");
    assert_eq!(s.whole(&s.ws), before);
}

/// The arguments of the reword of the first of three saved commits, and its plan sum.
fn to_reword(s: &Signing) -> (String, Vec<String>) {
    let first = git(&s.ws, &["rev-parse", "HEAD~2"]);
    let args: Vec<String> = [
        "change",
        "rewrite",
        "reword",
        &first,
        "-m",
        "new words",
        "--json",
    ]
    .map(String::from)
    .to_vec();
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let sum = s.stw(&s.ws, &refs, 0).0["plan_sum"]
        .as_str()
        .unwrap()
        .to_string();
    (sum, args)
}

#[test]
fn reword_signs_every_commit_it_writes_again_and_the_plan_stays_the_same() {
    let s = signing();
    s.commit_file(&s.ws, "f", "one\n");
    s.commit_file(&s.ws, "g", "two\n");
    s.save(0);
    let unsigned = to_reword(&s).0;
    s.ssh("ed25519");
    let (sum, mut args) = to_reword(&s);
    assert_eq!(sum, unsigned);
    // undo may answer with a copy of the old stand (signed, another id): the same content and words
    let words = |s: &Signing| git(&s.ws, &["log", "--format=%T %B", "-3"]);
    let before = words(&s);
    args.extend(["--apply".into(), "--plan-sum".into(), sum]);
    s.stw(
        &s.ws,
        &args.iter().map(String::as_str).collect::<Vec<_>>(),
        0,
    );
    s.signed_as_git_does("HEAD", 3);
    s.stw(&s.ws, &["undo"], 0);
    assert_eq!(words(&s), before);
}

#[test]
fn reword_moves_nothing_when_the_second_signature_fails() {
    let s = signing();
    s.commit_file(&s.ws, "f", "one\n");
    s.commit_file(&s.ws, "g", "two\n");
    s.save(0);
    s.signing_that_stops_after(1);
    let (sum, mut args) = to_reword(&s);
    args.extend(["--apply".into(), "--plan-sum".into(), sum]);
    let before = s.whole(&s.ws);
    let (_, said) = s.stw(
        &s.ws,
        &args.iter().map(String::as_str).collect::<Vec<_>>(),
        1,
    );
    assert!(said.contains("refused-by-the-test"), "{said}");
    assert_eq!(s.whole(&s.ws), before);
}

/// A branch `topic` of two commits and a main that went on.
fn to_restack() -> Signing {
    let s = signing();
    git(&s.fx.path, &["checkout", "-qb", "topic"]);
    s.commit_file(&s.fx.path, "t1", "1\n");
    s.commit_file(&s.fx.path, "t2", "2\n");
    git(&s.fx.path, &["checkout", "-q", "main"]);
    s.commit_file(&s.fx.path, "up", "u\n");
    s
}

#[test]
fn restack_signs_the_commits_it_prepares() {
    let s = to_restack();
    s.ssh("ed25519");
    let plan = s.home.path().join("plan");
    let plan = plan.to_str().unwrap();
    let (_, said) = s.stw(
        &s.fx.path,
        &[
            "restack", "prepare", "topic", "--onto", "main", "--out", plan,
        ],
        0,
    );
    s.stw(&s.fx.path, &["restack", "apply", plan, "--yes"], 0);
    s.signed_as_git_does("topic", 2);
    // the plan names the signed commits, those that the branch gets
    for rev in ["topic~1", "topic"] {
        let id = git(&s.fx.path, &["rev-parse", rev]);
        assert!(said.contains(&format!(" {id} ")), "{rev} {id}: {said}");
    }
}

#[test]
fn restack_does_not_sign_the_base_a_dropped_commit_falls_back_to() {
    let s = to_restack();
    // the change of the first commit of `topic` is on main already
    s.commit_file(&s.fx.path, "t1", "1\n");
    let main = git(&s.fx.path, &["rev-parse", "main"]);
    s.ssh("ed25519");
    let plan = s.home.path().join("plan");
    let plan = plan.to_str().unwrap();
    s.stw(
        &s.fx.path,
        &[
            "restack", "prepare", "topic", "--onto", "main", "--out", plan,
        ],
        0,
    );
    s.stw(&s.fx.path, &["restack", "apply", plan, "--yes"], 0);
    assert_eq!(git(&s.fx.path, &["rev-parse", "topic~1"]), main);
    s.signed_as_git_does("topic", 1);
}

#[test]
fn restack_writes_no_plan_when_the_second_signature_fails() {
    let s = to_restack();
    s.signing_that_stops_after(1);
    let plan = s.home.path().join("plan");
    let before = s.whole(&s.fx.path);
    let (_, said) = s.stw(
        &s.fx.path,
        &[
            "restack",
            "prepare",
            "topic",
            "--onto",
            "main",
            "--out",
            plan.to_str().unwrap(),
        ],
        1,
    );
    assert!(said.contains("refused-by-the-test"), "{said}");
    assert!(!plan.exists());
    assert_eq!(s.whole(&s.fx.path), before);
}

#[test]
fn a_commit_of_selected_paths_is_signed_or_not_made() {
    for good in [1, 0] {
        let s = signing();
        s.commit_file(&s.fx.path, "b", "b\n");
        fs::write(s.fx.path.join("b"), "selected\n").unwrap();
        s.signing_that_stops_after(good);
        let plan = s.home.path().join("plan.json");
        let (doc, _) = s.stw(
            &s.fx.path,
            &[
                "worktree",
                "commit-plan",
                "--source",
                "worktree",
                "b",
                "--json",
            ],
            0,
        );
        fs::write(&plan, doc.to_string()).unwrap();
        let before = s.whole(&s.fx.path);
        let args = [
            "worktree",
            "commit-apply",
            plan.to_str().unwrap(),
            "--message",
            "selected\n",
        ];
        let args = [&args[..], &["--json"]].concat();
        let (doc, said) = s.stw(&s.fx.path, &args, 1 - good as i32);
        if good == 1 {
            s.signed_as_git_does("main", 1);
        } else {
            assert_eq!(doc["error"]["code"], "signing-failed", "{said}");
            assert!(said.contains("refused-by-the-test"), "{said}");
            assert_eq!(s.whole(&s.fx.path), before);
        }
    }
}

#[test]
fn a_commit_of_selected_hunks_is_signed_or_not_made() {
    for good in [1, 0] {
        let s = signing();
        s.commit_file(&s.fx.path, "b", "b\n");
        fs::write(s.fx.path.join("b"), "selected\n").unwrap();
        s.signing_that_stops_after(good);
        let plan = s.home.path().join("plan.json");
        let list = [
            "worktree",
            "commit-plan",
            "--list-hunks",
            "--source",
            "worktree",
            "--json",
        ];
        let hunk = s.stw(&s.fx.path, &list, 0).0["hunks"][0]["id"]
            .as_str()
            .unwrap()
            .to_string();
        let args = [
            "worktree",
            "commit-plan",
            "--hunk",
            &hunk,
            "--source",
            "worktree",
            "--json",
        ];
        let (doc, _) = s.stw(&s.fx.path, &args, 0);
        fs::write(&plan, doc.to_string()).unwrap();
        let sum = doc["plan_sum"].as_str().unwrap().to_string();
        let before = s.whole(&s.fx.path);
        let file = plan.to_str().unwrap();
        let args = [
            "worktree",
            "commit-apply",
            file,
            "--message",
            "selected",
            "--plan-sum",
            &sum,
        ];
        let (_, said) = s.stw(&s.fx.path, &args, 1 - good as i32);
        if good == 1 {
            s.signed_as_git_does("main", 1);
        } else {
            assert!(said.contains("refused-by-the-test"), "{said}");
            assert_eq!(s.whole(&s.fx.path), before);
        }
    }
}

/// `absorb` and `rewrite reword` sign what they write; a branch on those commits leaves them the change's own.
#[test]
fn signed_commits_of_absorb_and_reword_stay_the_changes_under_a_branch() {
    for rewrite in ["absorb", "reword"] {
        let s = signing();
        s.ssh("ed25519");
        for name in ["c", "d"] {
            fs::write(s.ws.join(name), format!("{name}\n")).unwrap();
            git(&s.ws, &["add", name]);
            git(&s.ws, &["commit", "-qm", name]);
        }
        let run = |args: &[&str]| -> Value {
            let out = s
                .command(&s.ws)
                .arg("change")
                .args(args)
                .arg("--json")
                .output()
                .unwrap();
            assert_eq!(out.status.code(), Some(0), "{rewrite} {args:?}: {out:?}");
            serde_json::from_slice(&out.stdout).unwrap()
        };
        let below = git(&s.ws, &["rev-parse", "HEAD~1"]);
        if rewrite == "absorb" {
            fs::write(s.ws.join("c"), "fixed\n").unwrap();
            git(&s.ws, &["add", "c"]);
            let plan = run(&["absorb"]);
            let sum = plan["plan_sum"]
                .as_str()
                .unwrap_or_else(|| panic!("{plan}"));
            run(&["absorb", "--apply", "--plan-sum", sum]);
        } else {
            s.save(0);
            let below = git(&s.ws, &["rev-parse", "HEAD~1"]);
            let plan = run(&["rewrite", "reword", &below, "-m", "c again"]);
            let sum = plan["plan_sum"]
                .as_str()
                .unwrap_or_else(|| panic!("{plan}"));
            run(&[
                "rewrite",
                "reword",
                &below,
                "-m",
                "c again",
                "--apply",
                "--plan-sum",
                sum,
            ]);
        }
        let written = git(&s.ws, &["rev-parse", "HEAD~1"]);
        assert_ne!(written, below, "{rewrite}");
        assert!(s.object(&written).contains("gpgsig"), "{rewrite}");
        git(&s.ws, &["branch", "-f", &format!("backup-{rewrite}")]);
        // a commit without the line on top: the save has to write above the bookmarked commits
        fs::write(s.ws.join("e"), "e\n").unwrap();
        git(&s.ws, &["add", "e"]);
        git(&s.ws, &["commit", "-qm", "e"]);
        s.save(0);
        assert_eq!(
            git(&s.ws, &["rev-list", "--count", "main..HEAD"]),
            "4",
            "{rewrite}"
        );
        for rev in ["HEAD", "HEAD~1", "HEAD~2", "HEAD~3"] {
            assert!(
                s.object(rev).contains("gpgsig"),
                "{rewrite} {rev}: {}",
                s.object(rev)
            );
        }
    }
}

/// `change commit` in the worktree, with an intent-to-add file; `--amend` where `amend`.
fn commit_with(s: &Signing, amend: bool, exit: i32, env: &[(&str, &Path)]) -> (Value, String) {
    fs::write(s.ws.join("c"), format!("{amend}\n")).unwrap();
    git(&s.ws, &["add", "-N", "c"]);
    let mut command = s.command(&s.ws);
    command.args(["change", "commit", "-m", "work", "--json"]);
    if amend {
        command.arg("--amend");
    }
    for (name, value) in env {
        command.env(name, value);
    }
    let out = command.output().unwrap();
    assert_eq!(out.status.code(), Some(exit), "{out:?}");
    (
        serde_json::from_slice(&out.stdout).unwrap_or(Value::Null),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn change_commit_is_signed_with_the_setting_stw_reads() {
    let s = signing();
    s.ssh("ed25519");
    commit_with(&s, false, 0, &[]);
    s.signed_as_git_does("HEAD", 1);
    commit_with(&s, true, 0, &[]);
    s.signed_as_git_does("HEAD", 1);
}

/// `git commit` gets no `GIT_CONFIG_GLOBAL`: what stw read is what Git signs with.
#[test]
fn change_commit_signs_with_a_global_config_that_git_is_not_given() {
    let s = signing();
    let key = s.home.path().join("key");
    ssh_key(&key, "ed25519", "");
    let other = s.home.path().join("other-config");
    fs::write(&other, ssh_signing(&key)).unwrap();
    commit_with(&s, false, 0, &[("GIT_CONFIG_GLOBAL", &other)]);
    assert!(s
        .object("HEAD")
        .contains("\ngpgsig -----BEGIN SSH SIGNATURE-----\n"));
}

#[test]
fn the_signer_of_change_commit_gets_the_variables_a_signer_gets() {
    let s = signing();
    s.ssh("ed25519");
    let seen = s.home.path().join("seen");
    let program = s.program(&format!(
        "echo \"$GNUPGHOME $GPG_TTY\" > '{}'\nexec ssh-keygen \"$@\"",
        seen.display()
    ));
    s.global(&format!(
        "[gpg \"ssh\"]\n\tprogram = {}\n",
        program.display()
    ));
    commit_with(&s, false, 0, &[("GPG_TTY", Path::new("/dev/probe"))]);
    assert_eq!(
        fs::read_to_string(&seen).unwrap(),
        format!("{} /dev/probe\n", s.home.path().join("gnupg").display())
    );
}

#[test]
fn change_commit_leaves_everything_as_it_was_when_the_signer_fails() {
    for amend in [false, true] {
        let s = signing();
        s.commit_file(&s.ws, "f", "one\n");
        s.save(0);
        s.signing_that_stops_after(0);
        fs::write(s.ws.join("c"), format!("{amend}\n")).unwrap();
        git(&s.ws, &["add", "-N", "c"]);
        let before = s.state();
        let (doc, said) = commit_with(&s, amend, 1, &[]);
        assert_eq!(doc["error"]["code"], "signing-failed", "{doc} {said}");
        assert_eq!(s.state(), before, "{amend}");
        // one start: a second one would ask for the passphrase or the touch again
        let count = fs::read_to_string(s.home.path().join("count")).unwrap();
        assert_eq!(count.trim(), "1", "{amend}");
    }
}

#[test]
fn change_commit_starts_no_signing_program_of_the_repository() {
    for key in ["[gpg]\n\tprogram", "[gpg \"ssh\"]\n\tdefaultKeyCommand"] {
        for amend in [false, true] {
            let s = signing();
            s.commit_file(&s.ws, "f", "one\n");
            s.save(0);
            s.ssh("ed25519");
            if key == "[gpg]\n\tprogram" {
                s.config("[gpg]\n\tformat = openpgp\n");
            }
            let mark = s.home.path().join("started");
            let program = s.program(&format!("touch '{}'", mark.display()));
            s.config(&format!("{key} = {}\n", program.display()));
            fs::write(s.ws.join("c"), format!("{amend}\n")).unwrap();
            git(&s.ws, &["add", "-N", "c"]);
            let before = s.state();
            let (doc, said) = commit_with(&s, amend, 2, &[]);
            assert_eq!(doc["error"]["code"], "refused", "{doc} {said}");
            assert_eq!(s.state(), before, "{key} {amend}");
            assert!(!mark.exists(), "{key} {amend}");
        }
    }
}

/// Off in the config stw reads, on in the one Git would read on its own: Git is told not to sign, so no program starts.
#[test]
fn change_commit_without_signing_starts_no_program_whatever_git_would_read() {
    let s = signing();
    let key = s.home.path().join("key");
    ssh_key(&key, "ed25519", "");
    s.global(&ssh_signing(&key));
    let other = s.home.path().join("other-config");
    fs::write(&other, "").unwrap();
    let mark = s.home.path().join("started");
    let program = s.program(&format!("touch '{}'\nexit 1", mark.display()));
    s.config(&format!(
        "[gpg \"ssh\"]\n\tprogram = {}\n",
        program.display()
    ));
    commit_with(&s, false, 0, &[("GIT_CONFIG_GLOBAL", &other)]);
    assert!(!mark.exists());
    assert!(!s.object("HEAD").contains("\ngpgsig "));
}

/// What stw decides for this commit does not reach the commits a hook makes elsewhere.
#[test]
fn change_commit_leaves_the_signing_of_hooks_alone() {
    let s = signing();
    s.ssh("ed25519");
    let other = s.home.path().join("elsewhere");
    fs::create_dir(&other).unwrap();
    git(&other, &["init", "-q"]);
    for (key, value) in [
        ("user.name", "T"),
        ("user.email", "t@example.com"),
        ("commit.gpgsign", "false"),
    ] {
        git(&other, &["config", key, value]);
    }
    let hook = s.fx.path.join(".git/hooks/post-commit");
    fs::write(
        &hook,
        format!(
            "#!/bin/sh\nunset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE\ngit -C '{}' commit -q --allow-empty -m hook\n",
            other.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    commit_with(&s, false, 0, &[]);
    assert!(s.object("HEAD").contains("\ngpgsig "));
    let made = git(&other, &["cat-file", "commit", "HEAD"]);
    assert!(!made.contains("\ngpgsig "), "{made}");
}

#[test]
fn change_commit_does_not_mistake_a_hook_refusal_for_a_signing_failure() {
    let s = signing();
    s.ssh("ed25519");
    let hook = s.fx.path.join(".git/hooks/pre-commit");
    fs::write(
        &hook,
        "#!/bin/sh\necho 'fatal: failed to write commit object' >&2\nexit 1\n",
    )
    .unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(s.ws.join("c"), "c\n").unwrap();
    git(&s.ws, &["add", "-N", "c"]);
    let before = s.state();
    let out = s
        .command(&s.ws)
        .args(["change", "commit", "-m", "work", "--json"])
        .output()
        .unwrap();
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["error"]["code"], "failed", "{doc}");
    assert!(doc["error"]["message"]
        .as_str()
        .unwrap()
        .contains("failed to write commit object"));
    assert_eq!(s.state(), before);
}

#[test]
fn change_commit_names_a_missing_ssh_key_as_a_signing_failure() {
    let s = signing();
    s.config("[commit]\n\tgpgsign = true\n[gpg]\n\tformat = ssh\n");
    fs::write(s.ws.join("c"), "c\n").unwrap();
    git(&s.ws, &["add", "-N", "c"]);
    let before = s.state();
    let out = s
        .command(&s.ws)
        .args(["change", "commit", "-m", "work", "--json"])
        .output()
        .unwrap();
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["error"]["code"], "signing-failed", "{doc}");
    assert_eq!(s.state(), before);
}

#[test]
fn change_commit_does_not_blame_the_signer_for_an_object_store_it_cannot_write() {
    let s = signing();
    s.ssh("ed25519");
    fs::write(s.ws.join("c"), "c\n").unwrap();
    git(&s.ws, &["add", "-N", "c"]);
    git(&s.ws, &["write-tree"]);
    let objects = s.fx.path.join(".git/objects");
    let mut dirs = vec![objects.clone()];
    dirs.extend(
        fs::read_dir(&objects)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.is_dir()),
    );
    let mode = |mode| {
        for dir in &dirs {
            fs::set_permissions(dir, fs::Permissions::from_mode(mode)).unwrap();
        }
    };
    mode(0o500);
    let out = s
        .command(&s.ws)
        .args(["change", "commit", "-m", "work", "--json"])
        .output()
        .unwrap();
    mode(0o755);
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["error"]["code"], "failed", "{doc}");
}

/// A saved, unsigned change of two commits.
fn two_saved() -> Signing {
    let s = signing();
    s.commit_file(&s.ws, "f", "one\n");
    s.save(0);
    s
}

/// `change rewrite reword` of the two commits, then `change commit`, each with `env`: the error document of a refusal,
/// or `None` where the command wrote its commit.
fn commit_and_reword(s: &Signing, env: &[(&str, &str)]) -> [Option<Value>; 2] {
    let run = |args: &[&str]| {
        let mut command = s.command(&s.ws);
        command.env_remove("GIT_CONFIG_NOSYSTEM");
        command.env("GIT_CONFIG_SYSTEM", "/dev/null");
        command.envs(env.iter().copied());
        let out = command.args(args).arg("--json").output().unwrap();
        let doc: Value = serde_json::from_slice(&out.stdout).unwrap_or(Value::Null);
        match out.status.code() {
            Some(0) => Ok(doc),
            Some(2) => Err(doc),
            _ => panic!("{args:?}: {out:?}"),
        }
    };
    // reword first: it wants a saved head
    let first = git(&s.ws, &["rev-parse", "HEAD~1"]);
    let args = vec!["change", "rewrite", "reword", &first, "-m", "new words"];
    let before = s.whole(&s.ws);
    let reworded = run(&args).and_then(|doc| {
        let sum = doc["plan_sum"].as_str().unwrap();
        let mut apply = args.clone();
        apply.extend(["--apply", "--plan-sum", sum]);
        run(&apply)
    });
    if reworded.is_err() {
        assert_eq!(s.whole(&s.ws), before);
    }
    fs::write(s.ws.join("c"), "c\n").unwrap();
    git(&s.ws, &["add", "-N", "c"]);
    let before = s.whole(&s.ws);
    let committed = run(&["change", "commit", "-m", "work"]);
    if committed.is_err() {
        assert_eq!(s.whole(&s.ws), before);
    }
    [committed.err(), reworded.err()]
}

fn assert_refused(outcomes: &[Option<Value>; 2], words: &[&str]) {
    for outcome in outcomes {
        let doc = outcome.as_ref().expect("the command wrote its commit");
        assert_eq!(doc["error"]["code"], "refused", "{doc}");
        let message = doc["error"]["message"].as_str().unwrap();
        for word in words {
            assert!(message.contains(word), "{word}: {message}");
        }
    }
}

/// The start of the signature of `rev`, which holds the public key that made it.
fn signed_by(s: &Signing, rev: &str) -> String {
    let object = s.object(rev);
    let mut lines = object
        .lines()
        .skip_while(|line| !line.ends_with("-----BEGIN SSH SIGNATURE-----"));
    assert!(lines.next().is_some(), "unsigned: {object}");
    lines.next().unwrap().to_string()
}

#[test]
fn a_signing_setting_in_the_environment_is_refused_by_change_commit_and_reword() {
    for (key, value) in [
        ("commit.gpgsign", "true"),
        ("commit.gpgsign", "false"),
        ("user.signingkey", "/nowhere/key"),
        ("gpg.format", "ssh"),
        ("gpg.program", "/bin/false"),
        ("gpg.openpgp.program", "/bin/false"),
        ("GPG.SSH.defaultKeyCommand", "/bin/false"),
    ] {
        for variable in ["GIT_CONFIG_COUNT", "GIT_CONFIG_PARAMETERS"] {
            let s = two_saved();
            let parameters = format!("'core.quotePath=false' '{key}'='{value}'");
            let env = match variable {
                "GIT_CONFIG_COUNT" => vec![
                    ("GIT_CONFIG_COUNT", "2"),
                    ("GIT_CONFIG_KEY_0", "core.quotePath"),
                    ("GIT_CONFIG_VALUE_0", "false"),
                    ("GIT_CONFIG_KEY_1", key),
                    ("GIT_CONFIG_VALUE_1", value),
                ],
                _ => vec![("GIT_CONFIG_PARAMETERS", parameters.as_str())],
            };
            assert_refused(
                &commit_and_reword(&s, &env),
                &[key, variable, "GIT_CONFIG_GLOBAL"],
            );
        }
    }
    // other settings in the environment are no business of the signer
    let s = two_saved();
    s.ssh("ed25519");
    let outcomes = commit_and_reword(
        &s,
        &[
            ("GIT_CONFIG_COUNT", "1"),
            ("GIT_CONFIG_KEY_0", "gpg.minTrustLevel"),
            ("GIT_CONFIG_VALUE_0", "fully"),
            ("GIT_CONFIG_PARAMETERS", "'core.quotePath=false'"),
        ],
    );
    assert_eq!(outcomes, [None, None]);
}

/// The two ways a variable made Git sign otherwise than stw had checked.
#[test]
fn a_variable_cannot_make_git_sign_otherwise_than_stw_checked() {
    for (key, value) in [("gpg.format", "ssh"), ("user.signingkey", "/nowhere/key")] {
        let s = two_saved();
        let mark = s.home.path().join("started");
        let program = s.program(&format!("touch '{}'\nexit 1", mark.display()));
        s.global("[commit]\n\tgpgsign = true\n");
        if key == "gpg.format" {
            s.config(&format!("[gpg]\n\tprogram = {}\n", program.display()));
        }
        let env = [
            ("GIT_CONFIG_COUNT", "1"),
            ("GIT_CONFIG_KEY_0", key),
            ("GIT_CONFIG_VALUE_0", value),
        ];
        assert_refused(&commit_and_reword(&s, &env), &[key]);
        assert!(!mark.exists());
    }
}

#[test]
fn a_signing_program_of_any_format_from_the_repository_is_refused() {
    for section in ["gpg", "gpg \"openpgp\"", "gpg \"x509\"", "gpg \"ssh\""] {
        let s = two_saved();
        let mark = s.home.path().join("started");
        let program = s.program(&format!("touch '{}'\nexit 1", mark.display()));
        let key = s.home.path().join("key");
        ssh_key(&key, "ed25519", "");
        s.global(&ssh_signing(&key));
        s.config(&format!("[{section}]\n\tprogram = {}\n", program.display()));
        assert_refused(&commit_and_reword(&s, &[]), &["signing program"]);
        assert!(!mark.exists());
    }
}

/// Key, format and program from the repository, the global and the system config: `change commit` and reword do the
/// same.
#[test]
fn change_commit_and_reword_take_each_signing_setting_from_the_same_places() {
    for origin in ["repository", "global", "system"] {
        for what in ["user.signingkey", "gpg.format", "gpg.ssh.program"] {
            let s = two_saved();
            let case = format!("{what} from {origin}");
            let key = s.home.path().join("key");
            ssh_key(&key, "ed25519", "");
            let mark = s.home.path().join("started");
            let program = s.program(&format!(
                "touch '{}'\nexec ssh-keygen \"$@\"",
                mark.display()
            ));
            let mut rest = String::from("[commit]\n\tgpgsign = true\n");
            let mut moved = String::new();
            for (name, text) in [
                (
                    "user.signingkey",
                    format!("[user]\n\tsigningkey = {}\n", key.display()),
                ),
                ("gpg.format", "[gpg]\n\tformat = ssh\n".to_string()),
                (
                    "gpg.ssh.program",
                    format!("[gpg \"ssh\"]\n\tprogram = {}\n", program.display()),
                ),
            ] {
                if name == what {
                    moved = text;
                } else if name != "gpg.ssh.program" {
                    rest.push_str(&text);
                }
            }
            s.global(&rest);
            let system = s.home.path().join("system-config");
            fs::write(&system, "").unwrap();
            let mut env = Vec::new();
            match origin {
                "repository" => s.config(&moved),
                "global" => s.global(&moved),
                _ => {
                    fs::write(&system, &moved).unwrap();
                    env.push(("GIT_CONFIG_SYSTEM", system.to_str().unwrap()));
                }
            }
            let outcomes = commit_and_reword(&s, &env);
            if origin == "repository" && what == "gpg.ssh.program" {
                assert_refused(&outcomes, &["signing program"]);
                assert!(!mark.exists(), "{case}");
                continue;
            }
            assert_eq!(outcomes, [None, None], "{case}");
            // the commit of `change commit` and the one reword wrote below it
            assert_eq!(signed_by(&s, "HEAD"), signed_by(&s, "HEAD~1"), "{case}");
            assert_eq!(mark.exists(), what == "gpg.ssh.program", "{case}");
        }
    }
}

/// A saved change of two commits and a `main` that has moved by one commit, which changes `file`.
fn behind_main(file: &str) -> Signing {
    let s = two_saved();
    s.commit_file(&s.fx.path, file, "main\n");
    s
}

impl Signing {
    /// `stw change <args>` in the repository: the exit status and the JSON document.
    fn change(&self, args: &[&str], env: &[(&str, &str)]) -> (i32, Value) {
        let mut command = self.command(&self.fx.path);
        command.envs(env.iter().copied());
        let out = command
            .arg("change")
            .args(args)
            .arg("--json")
            .output()
            .unwrap();
        (
            out.status.code().unwrap(),
            serde_json::from_slice(&out.stdout).unwrap_or(Value::Null),
        )
    }

    /// `change <verb>` of this change; `prepare` also takes the target and the two heads it expects.
    fn replay(&self, verb: &str, env: &[(&str, &str)]) -> (i32, Value) {
        if verb != "prepare" {
            return self.change(&[verb, &self.id], env);
        }
        let head = self.head();
        let target = git(&self.fx.path, &["rev-parse", "main"]);
        let args = [
            verb,
            &self.id,
            "--into",
            "refs/heads/main",
            "--expect-head",
            &head,
            "--expect-target",
            &target,
        ];
        self.change(&args, env)
    }

    /// Everything a refused rebase or landing must leave: the worktree and every ref of the branches and the store.
    fn landing_state(&self) -> String {
        [
            self.state(),
            git(&self.fx.path, &["rev-parse", "main"]),
            git(&self.ws, &["for-each-ref", "refs/stw/conflicts"]),
        ]
        .join("\n")
    }
}

#[test]
fn rebase_prepare_and_land_sign_the_commits_they_replay() {
    for verb in ["rebase", "prepare", "land"] {
        let mut s = behind_main("m");
        s.ssh("ed25519");
        let moved = git(&s.fx.path, &["rev-parse", "main"]);
        let (code, doc) = s.replay(verb, &[]);
        assert_eq!(code, 0, "{verb}: {doc}");
        if verb == "land" {
            // the worktree of a landed change is gone: main holds its commits
            s.ws = s.fx.path.clone();
        }
        s.signed_as_git_does("HEAD", 2);
        assert_eq!(git(&s.ws, &["rev-parse", "HEAD~2"]), moved, "{verb}");
    }
}

#[test]
fn a_signature_that_fails_in_a_replay_moves_nothing() {
    for verb in ["rebase", "prepare", "land"] {
        for good in [0, 1] {
            let s = behind_main("m");
            s.signing_that_stops_after(good);
            let before = s.landing_state();
            let (code, doc) = s.replay(verb, &[]);
            assert_eq!(code, 1, "{verb}: {doc}");
            assert_eq!(doc["error"]["code"], "signing-failed", "{verb}: {doc}");
            assert_eq!(s.landing_state(), before, "{verb} after {good}");
        }
    }
}

#[test]
fn a_replay_refuses_a_signing_setting_of_the_environment() {
    for verb in ["rebase", "prepare", "land"] {
        let s = behind_main("m");
        let before = s.landing_state();
        let (code, doc) = s.replay(
            verb,
            &[
                ("GIT_CONFIG_COUNT", "1"),
                ("GIT_CONFIG_KEY_0", "commit.gpgsign"),
                ("GIT_CONFIG_VALUE_0", "true"),
            ],
        );
        assert_eq!(code, 2, "{verb}: {doc}");
        assert_eq!(doc["error"]["code"], "refused", "{verb}: {doc}");
        assert_eq!(s.landing_state(), before, "{verb}");
    }
}

/// The record of a conflict names the signed commit, not the one that was replayed.
#[test]
fn a_conflict_of_a_signed_rebase_is_recorded_for_the_signed_commit() {
    let s = behind_main("f");
    s.ssh("ed25519");
    let (code, doc) = s.change(&["rebase", &s.id], &[]);
    assert_eq!(code, 0, "{doc}");
    assert_eq!(doc["conflicted"], true, "{doc}");
    assert_eq!(doc["head"], s.head().as_str(), "{doc}");
    let commits = doc["commits"].as_array().unwrap();
    assert_eq!(commits[1]["new"], s.head().as_str(), "{doc}");
    s.signed_as_git_does("HEAD", 2);
    let (code, doc) = s.change(&["resolve", &s.id], &[]);
    assert_eq!(code, 0, "{doc}");
}

/// A commit made in the worktree while the signer waits is not dropped by the move to the replayed commits.
#[test]
fn a_commit_made_while_a_replay_is_signed_stops_the_move() {
    for verb in ["rebase", "prepare", "land"] {
        let s = behind_main("m");
        s.ssh("ed25519");
        let mark = s.home.path().join("committed");
        let program = s.program(&format!(
            "[ -e '{0}' ] || {{ touch '{0}'; env -u GIT_DIR -u GIT_INDEX_FILE git -C '{1}' -c user.name=T \
             -c user.email=t@example.com commit -q --no-gpg-sign --allow-empty -m meanwhile; }}\n\
             exec ssh-keygen \"$@\"",
            mark.display(),
            s.ws.display()
        ));
        s.global(&format!(
            "[gpg \"ssh\"]\n\tprogram = {}\n",
            program.display()
        ));
        let main = git(&s.fx.path, &["rev-parse", "main"]);
        let saved = git(&s.fx.path, &["for-each-ref", "refs/stw/changes"]);
        let (code, doc) = s.replay(verb, &[]);
        assert_eq!(code, 1, "{verb}: {doc}");
        assert_eq!(doc["error"]["code"], "worktree-head-moved", "{verb}: {doc}");
        assert_eq!(git(&s.ws, &["log", "-1", "--format=%s"]), "meanwhile");
        assert_eq!(git(&s.fx.path, &["rev-parse", "main"]), main, "{verb}");
        assert_eq!(
            git(&s.fx.path, &["for-each-ref", "refs/stw/changes"]),
            saved,
            "{verb}"
        );
    }
}

/// The parent that a conflict record names is the signed commit too.
#[test]
fn a_conflict_record_of_a_signed_rebase_names_the_signed_parent() {
    let s = behind_main("f");
    s.ssh("ed25519");
    let (code, doc) = s.change(&["rebase", &s.id], &[]);
    assert_eq!(code, 0, "{doc}");
    let blob = format!("refs/stw/data/conflicts/{}:000001.json", s.id);
    let record: Value = serde_json::from_str(&git(&s.fx.path, &["show", &blob])).unwrap();
    assert_eq!(record["commit"], s.head().as_str(), "{record}");
    let parent = git(&s.ws, &["rev-parse", "HEAD~1"]);
    assert_eq!(record["parent"], parent.as_str(), "{record}");
    assert!(s.object(&parent).contains("\ngpgsig "));
}

/// Three saved commits that all conflict with `main`, rebased with signing on: the first
/// conflict is open.
fn resolving() -> Signing {
    let s = two_saved();
    s.commit_file(&s.ws, "g", "g\n");
    s.save(0);
    s.commit_file(&s.fx.path, "b", "main\n");
    s.commit_file(&s.fx.path, "f", "main\n");
    s.commit_file(&s.fx.path, "g", "main\n");
    s.ssh("ed25519");
    for args in [["rebase", &s.id], ["resolve", &s.id]] {
        let (code, doc) = s.change(&args, &[]);
        assert_eq!(code, 0, "{args:?}: {doc}");
    }
    s
}

#[test]
fn a_resolve_signs_the_commits_it_writes() {
    let s = resolving();
    let main = git(&s.fx.path, &["rev-parse", "main"]);
    for (file, next) in [("b", Some("f")), ("f", Some("g")), ("g", None)] {
        solve(&s.ws, file, "both\n");
        let (code, doc) = s.change(&["resolve", &s.id, "--done"], &[]);
        assert_eq!(code, 0, "{file}: {doc}");
        // the records name the signed commits, or the next conflict would not be found
        assert_eq!(
            doc["data"]["items"][0]["changes"][0]["next_conflict"]["files"][0].as_str(),
            next,
            "{file}: {doc}"
        );
        let store = format!("refs/stw/data/conflicts/{}", s.id);
        for blob in git(&s.fx.path, &["ls-tree", "--name-only", &store]).lines() {
            let text = git(&s.fx.path, &["show", &format!("{store}:{blob}")]);
            let record: Value = serde_json::from_str(&text).unwrap();
            for name in ["commit", "parent"] {
                let id = record[name].as_str().unwrap();
                assert!(
                    id == main || s.object(id).contains("\ngpgsig "),
                    "{file}: {name} of {record}"
                );
            }
        }
        if next.is_some() {
            let (code, doc) = s.change(&["resolve", &s.id], &[]);
            assert_eq!(code, 0, "{file}: {doc}");
        }
    }
    let commits = git(&s.ws, &["rev-list", "main..HEAD"]);
    assert_eq!(commits.lines().count(), 3, "{commits}");
    for commit in commits.lines() {
        assert!(s.object(commit).contains("\ngpgsig "), "{commit}");
    }
    let head = format!("refs/stw/changes/{}/head", s.id);
    assert_eq!(git(&s.fx.path, &["rev-parse", &head]), s.head());
}

#[test]
fn a_signature_that_fails_leaves_the_resolve_open() {
    let s = resolving();
    solve(&s.ws, "b", "both\n");
    s.global("[gpg \"ssh\"]\n\tprogram = /bin/false\n");
    let records = || git(&s.fx.path, &["for-each-ref", "refs/stw"]);
    let before = (s.state(), records());
    let (code, doc) = s.change(&["resolve", &s.id, "--done"], &[]);
    assert_eq!(code, 1, "{doc}");
    assert_eq!(doc["error"]["code"], "signing-failed", "{doc}");
    assert_eq!((s.state(), records()), before);
    s.global("[gpg \"ssh\"]\n\tprogram = ssh-keygen\n");
    let (code, doc) = s.change(&["resolve", &s.id, "--done"], &[]);
    assert_eq!(code, 0, "{doc}");
}

#[test]
fn a_commit_made_while_a_resolve_is_signed_stops_it() {
    let s = resolving();
    solve(&s.ws, "b", "both\n");
    let mark = s.home.path().join("committed");
    let program = s.program(&format!(
        "[ -e '{0}' ] || {{ touch '{0}'; env -u GIT_DIR -u GIT_INDEX_FILE git -C '{1}' -c user.name=T \
         -c user.email=t@example.com commit -q --no-gpg-sign --allow-empty -m meanwhile; }}\n\
         exec ssh-keygen \"$@\"",
        mark.display(),
        s.ws.display()
    ));
    s.global(&format!(
        "[gpg \"ssh\"]\n\tprogram = {}\n",
        program.display()
    ));
    let saved = git(&s.fx.path, &["for-each-ref", "refs/stw"]);
    let (code, doc) = s.change(&["resolve", &s.id, "--done"], &[]);
    assert_eq!(code, 1, "{doc}");
    assert_eq!(doc["error"]["code"], "worktree-head-moved", "{doc}");
    assert_eq!(git(&s.ws, &["log", "-1", "--format=%s"]), "meanwhile");
    assert_eq!(git(&s.fx.path, &["for-each-ref", "refs/stw"]), saved);
}

#[test]
fn review_auto_save_reports_signing_failure() {
    let s = signing();
    s.ssh("ed25519");
    s.global("[gpg \"ssh\"]\n\tprogram = /bin/false\n");
    let out = s
        .command(&s.fx.path)
        .args(["review", "start", &s.id, "--json", "--changelog-skip"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{out:?}");
}

#[test]
fn undo_refuses_invalid_signer_before_start() {
    let s = signing();
    s.save(0);
    fs::write(s.ws.join("c"), "c\n").unwrap();
    git(&s.ws, &["add", "-A"]);
    git(&s.ws, &["commit", "-qm", "two"]);
    s.save(0);
    let initial = s.state();
    s.global("[commit]\n gpgsign = true\n[gpg]\n format = invalid\n");
    let out = s.command(&s.ws).args(["undo", "--json"]).output().unwrap();
    assert_eq!(initial, s.state());
    assert_eq!(out.status.code(), Some(2), "{out:?}");
}
