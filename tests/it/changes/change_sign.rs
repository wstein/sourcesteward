//! stw signs the commits it writes where Git is set to sign (`commit.gpgsign`): here the stamp of `save` and the copy
//! `undo` of a saved stand makes. Every key is made here, in a temp dir.
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::Value;

use super::change::{fixture, git, git_config, reference, start};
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
            .env("HOME", self.home.path())
            .env("XDG_CONFIG_HOME", self.home.path())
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
        let doc = self.save(1);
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
        let message = s.refused("signing-failed");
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
    assert_eq!(s.state(), before);
    fs::write(s.home.path().join(".gitconfig"), "").unwrap();
    undo(0);
    let back = reference(&s.fx, &s.id, "head");
    assert_ne!(back, two);
    assert!(s.object(&back).contains("-----BEGIN SSH SIGNATURE-----"));
}
