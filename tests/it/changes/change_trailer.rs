use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use super::change::{commit, fixture, gcommit, git, json, start, stw};

fn stage(ws: &Path, file: &str) {
    fs::write(ws.join(file), "content\n").unwrap();
    git(ws, &["add", "-N", "--", file]);
}

#[test]
fn commit_and_prepare_warn_without_changing_the_commit_or_the_landing_range() {
    let fx = fixture();
    let target = git(&fx.path, &["rev-parse", "HEAD"]);
    let (id, ws) = start(&fx.path);
    stage(&ws, "one");
    let plain = stw(&ws, &["commit", "-m", "bad subject"]);
    assert!(plain.status.success(), "{plain:?}");
    assert!(
        String::from_utf8_lossy(&plain.stderr).contains("Conventional Commits"),
        "{plain:?}"
    );
    let first = git(&ws, &["rev-parse", "HEAD"]);
    stage(&ws, "two");
    let missing = json(&ws, &["commit", "-m", "feat(cli)!: show results"], 0);
    let note = missing["notes"].to_string();
    assert!(
        note.contains("User-visible") && note.contains("Changelog: skip"),
        "{missing}"
    );
    let head = git(&ws, &["rev-parse", "HEAD"]);
    let ready = json(
        &fx.path,
        &[
            "prepare",
            &id,
            "--into",
            "refs/heads/main",
            "--expect-head",
            &head,
            "--expect-target",
            &target,
        ],
        0,
    );
    assert_eq!(ready["commits"].as_array().unwrap().len(), 2, "{ready}");
    let notes = ready["notes"].as_array().unwrap();
    assert_eq!(notes.len(), 2, "{ready}");
    assert!(notes[0].as_str().unwrap().contains(&first[..8]), "{ready}");
    assert!(notes[1].as_str().unwrap().contains(&head[..8]), "{ready}");
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), head);
}

#[test]
fn autosquash_subjects_are_quiet_at_commit_but_warn_if_they_reach_prepare() {
    let fx = fixture();
    let target = git(&fx.path, &["rev-parse", "HEAD"]);
    let (id, ws) = start(&fx.path);
    let mut heads = Vec::new();
    for prefix in ["fixup!", "squash!", "amend!"] {
        stage(&ws, prefix);
        let subject = format!("{prefix} feat: show the result");
        let doc = json(&ws, &["commit", "-m", &subject], 0);
        assert!(doc.get("notes").is_none(), "{doc}");
        assert_eq!(git(&ws, &["log", "-1", "--format=%s"]), subject);
        heads.push(git(&ws, &["rev-parse", "HEAD"]));
    }
    let ready = json(
        &fx.path,
        &[
            "prepare",
            &id,
            "--into",
            "refs/heads/main",
            "--expect-head",
            heads.last().unwrap(),
            "--expect-target",
            &target,
        ],
        0,
    );
    let notes = ready["notes"].as_array().unwrap();
    assert_eq!(notes.len(), heads.len(), "{ready}");
    for (note, head) in notes.iter().zip(heads) {
        let line = note.as_str().unwrap();
        assert!(
            line.contains(&head) && line.contains("Conventional Commits"),
            "{ready}"
        );
    }
}

#[test]
fn only_real_changelog_trailers_cover_features_and_fixes() {
    let fx = fixture();
    let (_, ws) = start(&fx.path);
    for (name, message, warn) in [
        (
            "visible",
            "feat: list changes\n\nUser-visible: Lists Changes.",
            false,
        ),
        ("skip", "fix(cli): handle a retry\n\nChangelog: skip", false),
        (
            "skip0",
            "fix(cli): handle a retry\n\nchangelog: skip",
            false,
        ),
        (
            "skip1",
            "fix(cli): handle a retry\n\nChangelog: Skip",
            false,
        ),
        (
            "skip2",
            "fix(cli): handle a retry\n\nCHANGELOG: SKIP",
            false,
        ),
        ("docs", "docs: explain prepare", false),
        ("empty", "fix: show status\n\nUser-visible:", true),
        (
            "body",
            "feat: show status\n\nChangelog: skip\n\nMore detail.",
            true,
        ),
        ("typo", "fix!: handle a retry\n\nChangelog: skipped", true),
    ] {
        stage(&ws, name);
        let doc = json(&ws, &["commit", "-m", message], 0);
        assert_eq!(
            doc["notes"].to_string().contains("User-visible"),
            warn,
            "{doc}"
        );
    }
}

#[test]
fn authored_commits_amend_and_check_a_multi_commit_range() {
    let fx = fixture();
    let base = git(&fx.path, &["rev-parse", "HEAD"]);
    let (id, ws) = start(&fx.path);
    stage(&ws, "one");
    fs::write(ws.join("one"), "unstaged\n").unwrap();
    let first = json(&ws, &["commit", "-m", "one"], 0);
    assert_eq!(git(&ws, &["show", "HEAD:one"]), "unstaged");
    assert_eq!(fs::read_to_string(ws.join("one")).unwrap(), "unstaged\n");
    assert_eq!(
        git(&ws, &["log", "-1", "--format=%B"]),
        format!("one\n\nStw-Id: {id}")
    );
    stage(&ws, "two");
    json(&ws, &["commit", &id, "-m", "two"], 0);
    let amended = json(&ws, &["commit", "--amend", "-m", "two revised"], 0);
    let head = git(&ws, &["rev-parse", "HEAD"]);
    assert_eq!(amended["head"], head);
    assert_eq!(
        git(&ws, &["rev-parse", "HEAD^"]),
        first["head"].as_str().unwrap()
    );
    assert_eq!(
        git(&ws, &["log", "-1", "--format=%B"]),
        format!("two revised\n\nStw-Id: {id}")
    );
    let checked = json(&ws, &["check", "--base", &base], 0);
    assert_eq!(checked["head"], head);
    assert_eq!(checked["commits"], 2);
    assert_eq!(checked["writes"], serde_json::json!([]));
    let text = stw(&ws, &["check", "--base", &base]);
    assert!(text.status.success());
    assert_eq!(String::from_utf8(text.stdout).unwrap(), format!("{head}\n"));

    git(&ws, &["restore", "--", "one"]);
    let upstream = commit(&fx.path, "upstream", "upstream\n", "upstream");
    assert_eq!(
        json(&ws, &["check", "--base", &upstream], 2)["error"]["code"],
        "invalid-review-range"
    );
    git(&ws, &["rebase", "--onto", &upstream, &base]);
    let rebased = git(&ws, &["rev-parse", "HEAD"]);
    assert_ne!(rebased, head);
    assert_eq!(
        json(&ws, &["check", "--base", &upstream], 0)["head"],
        rebased
    );

    let clone = fx.path.join("clone");
    git(
        &fx.path,
        &[
            "clone",
            "--quiet",
            &ws.to_string_lossy(),
            &clone.to_string_lossy(),
        ],
    );
    assert_eq!(
        git(
            &clone,
            &["log", "-2", "--format=%(trailers:key=Stw-Id,valueonly)"]
        ),
        format!("{id}\n\n{id}")
    );
}

#[test]
fn refuses_foreign_worktree_imports_and_noncanonical_trailers() {
    let fx = fixture();
    let base = git(&fx.path, &["rev-parse", "HEAD"]);
    let (id, ws) = start(&fx.path);
    assert_eq!(
        json(&fx.path, &["commit", &id, "-m", "wrong place"], 2)["error"]["code"],
        "change-worktree-required"
    );
    stage(&ws, "one");
    for message in [
        format!("subject\n\nstw-id: {id}"),
        format!("subject\n\nStw-Id: {id}\nStw-Id: {id}"),
        format!("subject\n\nStw-Id: {id}\n\nbody"),
        "subject\n\nStw-Id: NOTTHISID000".into(),
    ] {
        assert_eq!(
            json(&ws, &["commit", "-m", &message], 2)["error"]["code"],
            "invalid-change-trailer"
        );
    }
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), base);
    let imported = gcommit(&ws, "import", "imported", "imported without trailer");
    assert_eq!(
        json(&ws, &["check", "--base", &base], 2)["error"]["code"],
        "invalid-change-trailer"
    );
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), imported);

    let marker = git(
        &ws,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "REVERT_HEAD",
        ],
    );
    fs::write(marker, format!("{base}\n")).unwrap();
    assert_eq!(
        json(&ws, &["commit", "-m", "operation active"], 2)["error"]["code"],
        "operation-in-progress"
    );
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), imported);
}

#[test]
fn runs_commit_msg_hook_and_reports_invalid_new_head_without_resetting() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    let hook = fx.path.join(".git/hooks/commit-msg");
    fs::write(
        &hook,
        format!("#!/bin/sh\ngrep -qx 'Stw-Id: {id}' \"$1\"\n"),
    )
    .unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    stage(&ws, "one");
    let first = json(&ws, &["commit", "-m", "one"], 0);

    fs::write(&hook, "#!/bin/sh\nprintf 'rewritten by hook\\n' > \"$1\"\n").unwrap();
    stage(&ws, "two");
    let invalid = json(&ws, &["commit", "-m", "two"], 1);
    let head = git(&ws, &["rev-parse", "HEAD"]);
    assert_ne!(head, first["head"].as_str().unwrap());
    assert_eq!(invalid["error"]["code"], "invalid-change-trailer");
    assert!(invalid["error"]["message"]
        .as_str()
        .unwrap()
        .contains(&head));
    assert_ne!(invalid["writes"], serde_json::json!([]));
}

#[test]
fn rejects_a_head_that_moves_during_review() {
    use super::change::{fake_git, json_with_path, real_git};

    let fx = fixture();
    let base = git(&fx.path, &["rev-parse", "HEAD"]);
    let (_, ws) = start(&fx.path);
    stage(&ws, "one");
    json(&ws, &["commit", "-m", "one"], 0);
    let shim = fx.path.join("shim");
    fs::create_dir(&shim).unwrap();
    let git_exe = real_git();
    let path = fake_git(
        &shim,
        &format!(
            "case \"$*\" in *interpret-trailers*) '{}' update-ref --no-deref HEAD '{}' || exit 99;; esac",
            git_exe.display(),
            base
        ),
    );
    let report = json_with_path(&ws, &["check", "--base", &base], &path, 2);
    assert_eq!(report["error"]["code"], "worktree-head-moved");
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), base);
}

#[test]
fn uses_git_signing_configuration() {
    use super::change::git_config;
    use std::process::Command;

    let fx = fixture();
    let (_, ws) = start(&fx.path);
    let signing_key = fx.path.join("disposable-signing-key");
    let keygen = Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-f"])
        .arg(&signing_key)
        .output()
        .unwrap();
    assert!(keygen.status.success(), "{keygen:?}");
    git_config(
        &fx,
        &format!(
            "\n[commit]\n\tgpgSign = true\n[gpg]\n\tformat = ssh\n[user]\n\tsigningKey = {}\n",
            signing_key.display()
        ),
    );
    stage(&ws, "one");
    json(&ws, &["commit", "-m", "one"], 0);
    let signed = git(&ws, &["cat-file", "commit", "HEAD"]);
    assert!(signed.contains("gpgsig -----BEGIN SSH SIGNATURE-----"));
}

#[test]
fn amend_adds_a_missing_trailer_to_the_head_and_keeps_other_trailers() {
    let fx = fixture();
    let base = git(&fx.path, &["rev-parse", "HEAD"]);
    let (id, ws) = start(&fx.path);
    gcommit(&ws, "import", "imported", "imported without trailer");
    assert_eq!(
        json(&ws, &["check", "--base", &base], 2)["error"]["code"],
        "invalid-change-trailer"
    );
    let message = "fixed\n\nGoal.\n\nCo-Authored-By: A <a@example.org>\nUser-visible: one sentence";
    let amended = json(&ws, &["commit", "--amend", "-m", message], 0);
    let head = git(&ws, &["rev-parse", "HEAD"]);
    assert_eq!(amended["head"], head);
    assert_eq!(git(&ws, &["rev-parse", "HEAD^"]), base);
    assert_eq!(
        git(&ws, &["log", "-1", "--format=%B"]),
        format!(
            "fixed\n\nGoal.\n\nCo-Authored-By: A <a@example.org>\nUser-visible: one sentence\nStw-Id: {id}"
        )
    );
    assert_eq!(json(&ws, &["check", "--base", &base], 0)["head"], head);

    let again = json(&ws, &["commit", "--amend", "-m", "fixed again"], 0);
    assert_eq!(again["head"], git(&ws, &["rev-parse", "HEAD"]));
    assert_eq!(
        git(&ws, &["log", "-1", "--format=%B"]),
        format!("fixed again\n\nStw-Id: {id}")
    );
    assert_eq!(
        git(
            &ws,
            &["log", "-1", "--format=%(trailers:key=Stw-Id,valueonly)"]
        ),
        id
    );
}

#[test]
fn amend_refuses_a_head_with_a_foreign_trailer_and_leaves_it() {
    let fx = fixture();
    let (_id, ws) = start(&fx.path);
    let foreign = gcommit(
        &ws,
        "import",
        "imported",
        "imported\n\nStw-Id: NOTTHISID000",
    );
    let refused = json(&ws, &["commit", "--amend", "-m", "replaced"], 2);
    assert_eq!(refused["error"]["code"], "invalid-change-trailer");
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), foreign);
}

#[test]
fn amend_refuses_a_head_that_is_the_base_or_not_above_it() {
    let fx = fixture();
    let (_id, ws) = start(&fx.path);
    let base = git(&ws, &["rev-parse", "HEAD"]);
    let refused = json(&ws, &["commit", "--amend", "-m", "rewrites the base"], 2);
    assert_eq!(refused["error"]["code"], "amend-outside-change");
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), base);

    let tree = git(&ws, &["rev-parse", "HEAD^{tree}"]);
    let other = git(&ws, &["commit-tree", &tree, "-m", "unrelated root"]);
    git(&ws, &["checkout", "--quiet", "--detach", &other]);
    let refused = json(&ws, &["commit", "--amend", "-m", "not mine"], 2);
    assert_eq!(refused["error"]["code"], "amend-outside-change");
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), other);
}

#[test]
fn the_commit_msg_hook_stamps_only_an_open_change_and_save_keeps_the_commit() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    let status = |dir: &Path| json(dir, &["hook", "status"], 0);
    let file = fx.path.join(".git/hooks/commit-msg");
    assert_eq!(status(&fx.path)["data"]["items"][0]["state"], "absent");
    assert!(!file.exists());
    json(&ws, &["hook", "install"], 0);
    assert_eq!(status(&fx.path)["data"]["items"][0]["state"], "installed");
    let script = fs::read(&file).unwrap();
    assert_eq!(
        json(&fx.path, &["hook", "install"], 0)["writes"],
        serde_json::json!([])
    );
    assert_eq!(fs::read(&file).unwrap(), script);

    for (i, message) in [
        "Subject",
        "Subject\n\nBody\n\nCo-Authored-By: A <a@example.org>",
        &format!("Subject\n\nStw-Id: {id}"),
    ]
    .into_iter()
    .enumerate()
    {
        stage_for_git(&ws, &format!("file-{i}"));
        git(&ws, &["commit", "-q", "-m", message]);
        let expected = git(&ws, &["rev-parse", "HEAD"]);
        assert_eq!(
            git(
                &ws,
                &["log", "-1", "--format=%(trailers:key=Stw-Id,valueonly)"]
            ),
            id
        );
        json(&ws, &["save", &id], 0);
        assert_eq!(git(&ws, &["rev-parse", "HEAD"]), expected);
    }
    git(&ws, &["commit", "-q", "--amend", "--no-edit"]);
    assert_eq!(
        git(
            &ws,
            &["log", "-1", "--format=%(trailers:key=Stw-Id,valueonly)"]
        ),
        id
    );
    git(
        &fx.path,
        &["commit", "-q", "--allow-empty", "-m", "Outside"],
    );
    assert_eq!(git(&fx.path, &["log", "-1", "--format=%B"]), "Outside");
    json(&fx.path, &["hook", "remove"], 0);
    assert!(!file.exists());
    assert_eq!(status(&ws)["data"]["items"][0]["state"], "absent");
    json(&ws, &["hook", "remove"], 0);
}

#[test]
fn the_commit_msg_hook_preserves_foreign_lines_and_skips_an_empty_message() {
    let fx = fixture();
    let (_, ws) = start(&fx.path);
    json(&fx.path, &["hook", "install"], 0);
    let original = "Subject\n\nStw-Id: X123456789012";
    git(&ws, &["commit", "-q", "--allow-empty", "-m", original]);
    assert_eq!(git(&ws, &["log", "-1", "--format=%B"]), original);
    let message = ws.join("a message");
    fs::write(&message, "# comment\n").unwrap();
    let out = std::process::Command::new(fx.path.join(".git/hooks/commit-msg"))
        .current_dir(&ws)
        .arg(&message)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(fs::read_to_string(message).unwrap(), "# comment\n");
}

#[test]
fn the_commit_msg_hook_chains_only_by_consent_and_restores_the_original() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    let file = fx.path.join(".git/hooks/commit-msg");
    let original =
        "#!/bin/sh\ngrep -q '^reject' \"$1\" && exit 42\nprintf '\\nChecked: yes\\n' >> \"$1\"\n";
    fs::write(&file, original).unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(
        json(&fx.path, &["hook", "status"], 0)["data"]["items"][0]["state"],
        "foreign"
    );
    assert_eq!(
        json(&fx.path, &["hook", "install"], 2)["error"]["code"],
        "foreign-hook"
    );
    assert_eq!(fs::read_to_string(&file).unwrap(), original);
    json(&fx.path, &["hook", "install", "--chain"], 0);
    assert_eq!(
        json(&fx.path, &["hook", "status"], 0)["data"]["items"][0]["state"],
        "chained"
    );
    git(&ws, &["commit", "-q", "--allow-empty", "-m", "Subject"]);
    let shown = git(&ws, &["log", "-1", "--format=%B"]);
    assert!(
        shown.contains("Checked: yes") && shown.contains(&format!("Stw-Id: {id}")),
        "{shown}"
    );
    let message = ws.join("message");
    fs::write(&message, "reject\n").unwrap();
    let out = std::process::Command::new(&file)
        .current_dir(&ws)
        .arg(message)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(42));
    json(&ws, &["hook", "remove"], 0);
    assert_eq!(fs::read_to_string(&file).unwrap(), original);
}

#[test]
fn the_commit_msg_hook_leaves_a_symlink_and_an_edited_installation_alone() {
    let fx = fixture();
    let file = fx.path.join(".git/hooks/commit-msg");
    let other = fx.path.join("other");
    fs::write(&other, "keep").unwrap();
    std::os::unix::fs::symlink(&other, &file).unwrap();
    json(&fx.path, &["hook", "install", "--chain"], 2);
    json(&fx.path, &["hook", "remove"], 2);
    assert!(file.is_symlink());
    assert_eq!(fs::read_to_string(other).unwrap(), "keep");
    fs::remove_file(&file).unwrap();
    json(&fx.path, &["hook", "install"], 0);
    fs::write(&file, "edited").unwrap();
    json(&fx.path, &["hook", "remove"], 2);
    assert_eq!(fs::read_to_string(&file).unwrap(), "edited");
}

#[test]
fn the_commit_msg_hook_checks_the_marker_the_live_record_and_detached_head() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    json(&fx.path, &["hook", "install"], 0);
    let admin = std::path::PathBuf::from(git(&ws, &["rev-parse", "--absolute-git-dir"]));
    let marker = admin.join("stw-change-marker");
    let original = fs::read_to_string(&marker).unwrap();
    let no_line = || {
        git(&ws, &["commit", "-q", "--allow-empty", "-m", "Unmarked"]);
        assert_eq!(git(&ws, &["log", "-1", "--format=%B"]), "Unmarked");
    };
    fs::write(&marker, original.replace(&id, "X123456789012")).unwrap();
    no_line();
    fs::write(&marker, original.replace(&id, "../../bad")).unwrap();
    no_line();
    fs::write(&marker, original.replace("stw-change\n", "other\n")).unwrap();
    no_line();
    fs::write(&marker, original).unwrap();
    git(&ws, &["checkout", "-qb", "elsewhere"]);
    no_line();
}

#[test]
fn the_commit_msg_hook_refuses_a_reserved_backup_and_a_linked_directory() {
    let fx = fixture();
    let dir = fx.path.join(".git/hooks");
    let backup = dir.join("commit-msg.stw-original");
    fs::write(&backup, "keep").unwrap();
    json(&fx.path, &["hook", "install"], 2);
    assert_eq!(fs::read_to_string(&backup).unwrap(), "keep");
    let elsewhere = fx.path.join("other hooks");
    fs::rename(&dir, &elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &dir).unwrap();
    fs::remove_file(backup).unwrap();
    assert_eq!(
        json(&fx.path, &["hook", "status"], 0)["data"]["items"][0]["state"],
        "blocked"
    );
    json(&fx.path, &["hook", "install"], 2);
    assert!(!elsewhere.join("commit-msg").exists());
}

/// Git opens an editor for a verbose commit and ignores the diff below its
/// scissors line. Keep that real boundary in the fixture, including the diff.
fn verbose_commit(ws: &Path, subject: &str) -> std::process::Output {
    std::process::Command::new("git")
        .current_dir(ws)
        .env("SUBJECT", subject)
        .env(
            "GIT_EDITOR",
            r#"sh -c 'printf "%s\n\n" "$SUBJECT" > "$1.tmp" && sed -n "/^# ----------/,$ p" "$1" >> "$1.tmp" && mv "$1.tmp" "$1"' editor"#,
        )
        .args(["commit", "-vq"])
        .output()
        .unwrap()
}

#[test]
fn the_commit_msg_hook_never_turns_an_aborted_verbose_edit_into_a_commit() {
    let fx = fixture();
    let (_, ws) = start(&fx.path);
    json(&fx.path, &["hook", "install"], 0);
    stage_for_git(&ws, "new");
    let previous = git(&ws, &["rev-parse", "HEAD"]);
    let out = verbose_commit(&ws, "");
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let message = git(&ws, &["rev-parse", "--git-path", "COMMIT_EDITMSG"]);
    let message = fs::read_to_string(ws.join(message)).unwrap();
    assert!(message.contains("diff --git"), "{message}");
    assert!(!message.contains("Stw-Id:"), "{message}");
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), previous);
}

#[test]
fn the_commit_msg_hook_does_not_read_an_id_from_a_verbose_diff() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    json(&fx.path, &["hook", "install"], 0);
    fs::write(ws.join("f"), "old\nStw-Id: x\nlast\n").unwrap();
    git(&ws, &["add", "f"]);
    git(&ws, &["commit", "-qm", "Below"]);
    fs::write(ws.join("f"), "new\nStw-Id: x\nlast\n").unwrap();
    git(&ws, &["add", "f"]);
    let out = verbose_commit(&ws, "Subject");
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        git(&ws, &["log", "-1", "--format=%B"]),
        format!("Subject\n\nStw-Id: {id}")
    );
}

#[test]
fn the_commit_msg_hook_respects_configured_cleanup_for_issue_subjects() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    json(&fx.path, &["hook", "install"], 0);
    stage_for_git(&ws, "new");
    let before = git(&ws, &["rev-parse", "HEAD"]);
    let stripped = std::process::Command::new("git")
        .current_dir(&ws)
        .args(["-c", "commit.cleanup=strip", "commit", "-m", "#12 fix"])
        .output()
        .unwrap();
    assert_eq!(stripped.status.code(), Some(1), "{stripped:?}");
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), before);
    for cleanup in ["whitespace", "scissors", "verbatim"] {
        stage_for_git(&ws, cleanup);
        let kept = std::process::Command::new("git")
            .current_dir(&ws)
            .env("GIT_EDITOR", r##"sh -c 'echo "#99 x" > "$1"' editor"##)
            .args(["-c", &format!("commit.cleanup={cleanup}"), "commit"])
            .output()
            .unwrap();
        assert!(kept.status.success(), "{cleanup}: {kept:?}");
        assert_eq!(
            git(&ws, &["log", "-1", "--format=%B"]),
            format!("#99 x\n\nStw-Id: {id}"),
            "{cleanup}"
        );
    }
}

#[test]
fn the_commit_msg_hook_keeps_an_issue_number_as_a_subject_and_the_divider_as_text() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    json(&fx.path, &["hook", "install"], 0);
    for subject in ["#12 fix", "Subject\n\nBody\n\n---\n\nLater"] {
        git(&ws, &["commit", "-q", "--allow-empty", "-m", subject]);
        let head = git(&ws, &["rev-parse", "HEAD"]);
        assert_eq!(
            git(&ws, &["log", "-1", "--format=%B"]),
            format!("{subject}\n\nStw-Id: {id}")
        );
        json(&ws, &["save", &id], 0);
        assert_eq!(git(&ws, &["rev-parse", "HEAD"]), head);
    }
}

#[test]
fn the_commit_msg_hook_keeps_autosquash_subjects_unchanged() {
    let fx = fixture();
    let (_, ws) = start(&fx.path);
    json(&fx.path, &["hook", "install"], 0);
    for subject in ["fixup! Old", "squash! Old", "amend! Old"] {
        git(&ws, &["commit", "-q", "--allow-empty", "-m", subject]);
        assert_eq!(git(&ws, &["log", "-1", "--format=%B"]), subject);
    }
}

#[test]
fn the_commit_msg_hook_skips_other_operations_in_the_linked_worktree() {
    let fx = fixture();
    let (_, ws) = start(&fx.path);
    json(&fx.path, &["hook", "install"], 0);
    let admin = std::path::PathBuf::from(git(&ws, &["rev-parse", "--absolute-git-dir"]));
    let msg = ws.join("a message");
    fs::write(&msg, "Unchanged\n").unwrap();
    for marker in [
        "MERGE_HEAD",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "sequencer",
        "rebase-merge",
        "rebase-apply",
    ] {
        let path = admin.join(marker);
        fs::write(&path, "active\n").unwrap();
        let out = std::process::Command::new(fx.path.join(".git/hooks/commit-msg"))
            .current_dir(&ws)
            .arg(&msg)
            .output()
            .unwrap();
        assert!(out.status.success(), "{marker}: {out:?}");
        assert_eq!(fs::read_to_string(&msg).unwrap(), "Unchanged\n", "{marker}");
        fs::remove_file(path).unwrap();
    }
}

#[test]
fn the_commit_msg_hook_refuses_a_real_custom_path_without_touching_either_directory() {
    let fx = fixture();
    let bin = crate::common::tempdir();
    let own = fx.path.join("custom hooks");
    fs::create_dir(&own).unwrap();
    let custom = own.join("commit-msg");
    fs::write(&custom, "keep").unwrap();
    // Git passes -c to its subcommand. No config file is written or changed.
    std::os::unix::fs::symlink(
        env!("CARGO_BIN_EXE_stw"),
        bin.path().join("git-test-stw-hook"),
    )
    .unwrap();
    let mut paths = vec![bin.path().to_path_buf()];
    paths.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
    let path = std::env::join_paths(paths).unwrap();
    for action in ["status", "install", "remove"] {
        let out = std::process::Command::new("git")
            .current_dir(&fx.path)
            .env("PATH", &path)
            .arg("-c")
            .arg(format!("core.hooksPath={}", own.display()))
            .args(["test-stw-hook", "change", "hook", action, "--json"])
            .output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(if action == "status" { 0 } else { 2 }),
            "{out:?}"
        );
        let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(doc["writes"], serde_json::json!([]));
        let note = if action == "status" {
            assert_eq!(doc["data"]["items"][0]["state"], "blocked", "{doc}");
            assert_eq!(
                doc["data"]["items"][0]["hooks_path"],
                own.to_str().unwrap(),
                "{doc}"
            );
            &doc["data"]["items"][0]["reason"]
        } else {
            assert_eq!(doc["error"]["code"], "hook-blocked", "{doc}");
            &doc["error"]["message"]
        };
        let note = note.as_str().unwrap();
        assert!(
            note.contains("src/change/commit-msg.sh") && note.contains(own.to_str().unwrap()),
            "{note}"
        );
        assert!(!fx.path.join(".git/hooks/commit-msg").exists());
        assert_eq!(fs::read_to_string(&custom).unwrap(), "keep");
    }
}

#[test]
fn the_commit_msg_hook_refuses_a_missing_original() {
    blocked_original(true);
}

#[test]
fn the_commit_msg_hook_refuses_a_disabled_original() {
    blocked_original(false);
}

fn blocked_original(missing: bool) {
    let fx = fixture();
    let dir = fx.path.join(".git/hooks");
    let file = dir.join("commit-msg");
    let backup = dir.join("commit-msg.stw-original");
    fs::write(&file, "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
    json(&fx.path, &["hook", "install", "--chain"], 0);
    let installed = fs::read(&file).unwrap();
    if missing {
        fs::remove_file(&backup).unwrap();
    } else {
        fs::set_permissions(&backup, fs::Permissions::from_mode(0o644)).unwrap();
    }
    let status = json(&fx.path, &["hook", "status"], 0);
    assert_eq!(status["data"]["items"][0]["state"], "blocked", "{status}");
    let out = std::process::Command::new(&file)
        .current_dir(&fx.path)
        .arg("message")
        .output()
        .unwrap();
    assert!(!out.status.success(), "{out:?}");
    for action in ["install", "remove"] {
        json(&fx.path, &["hook", action], 2);
        assert_eq!(fs::read(&file).unwrap(), installed);
    }
}

#[test]
fn the_commit_msg_hook_does_not_enable_a_disabled_existing_hook() {
    let fx = fixture();
    let file = fx.path.join(".git/hooks/commit-msg");
    fs::write(&file, "#!/bin/sh\nexit 42\n").unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(
        json(&fx.path, &["hook", "status"], 0)["data"]["items"][0]["state"],
        "blocked"
    );
    for args in [
        &["hook", "install"][..],
        &["hook", "install", "--chain"],
        &["hook", "remove"],
    ] {
        json(&fx.path, args, 2);
        assert_eq!(fs::read_to_string(&file).unwrap(), "#!/bin/sh\nexit 42\n");
    }
    assert_eq!(fs::metadata(file).unwrap().permissions().mode() & 0o111, 0);
}

#[test]
fn the_commit_msg_hook_warns_without_blocking_a_direct_git_commit() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    json(&fx.path, &["hook", "install"], 0);
    for (name, message, expected) in [
        ("bad", "bad subject", "Conventional Commits"),
        ("missing", "fix(cli)!: show the result", "User-visible"),
        ("valid", "feat: show status\n\nChangelog: skip", ""),
        ("valid0", "feat: show status\n\nchangelog: skip", ""),
        ("valid1", "feat: show status\n\nChangelog: Skip", ""),
        ("valid2", "feat: show status\n\nCHANGELOG: SKIP", ""),
        (
            "visible",
            "fix: show status\n\nUser-visible: Shows status.",
            "",
        ),
        ("other", "test: cover status", ""),
    ] {
        stage_for_git(&ws, name);
        let output = std::process::Command::new("git")
            .current_dir(&ws)
            .args(["commit", "-qm", message])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(
            stderr.matches("warning:").count(),
            usize::from(!expected.is_empty()),
            "{stderr}"
        );
        assert!(stderr.contains(expected), "{stderr}");
        assert!(git(&ws, &["log", "-1", "--format=%B"]).contains(&format!("Stw-Id: {id}")));
    }
}

#[test]
fn the_commit_msg_hook_upgrades_and_removes_known_versions_without_rechaining() {
    for old in [
        include_str!("../../../src/change/commit-msg-v1.txt"),
        include_str!("../../../src/change/commit-msg-v2.txt"),
    ] {
        upgrade_hook(old);
    }
}

fn upgrade_hook(old: &str) {
    // Recreate the earlier wrapper independently of the current generator.
    let wrapper = old.replacen(
        "set -eu",
        r#"set -eu
previous="$0.stw-original"
if [ ! -f "$previous" ] || [ -L "$previous" ] || [ ! -x "$previous" ]; then
    echo "commit-msg: check the original hook at $previous" >&2
    exit 1
fi
"$previous" "$@""#,
        1,
    );
    for chain in [false, true] {
        for upgrade in [false, true] {
            let fx = fixture();
            let dir = fx.path.join(".git/hooks");
            let file = dir.join("commit-msg");
            let previous = dir.join("commit-msg.stw-original");
            let original = "#!/bin/sh\nexit 42\n";
            let prior = if chain { wrapper.as_str() } else { old };
            let write = |path: &Path, text: &str| {
                fs::write(path, text).unwrap();
                fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
            };
            write(&file, prior);
            if chain {
                write(&previous, original);
            }
            assert_eq!(
                json(&fx.path, &["hook", "status"], 0)["data"]["items"][0]["state"],
                "outdated"
            );
            if upgrade {
                let report = json(&fx.path, &["hook", "install", "--chain"], 0);
                assert_eq!(
                    report["data"]["items"][0]["state"],
                    if chain { "chained" } else { "installed" }
                );
                assert_ne!(fs::read_to_string(&file).unwrap(), prior);
                assert_eq!(previous.exists(), chain);
                if chain {
                    assert_eq!(fs::read_to_string(&previous).unwrap(), original);
                }
            }
            json(&fx.path, &["hook", "remove"], 0);
            assert!(!previous.exists());
            if chain {
                assert_eq!(fs::read_to_string(&file).unwrap(), original);
            } else {
                assert!(!file.exists());
            }
        }
    }
}

#[test]
fn the_commit_msg_hook_rejects_an_edited_v1_even_with_the_original_header() {
    let fx = fixture();
    let dir = fx.path.join(".git/hooks");
    let file = dir.join("commit-msg");
    let edited = "#!/bin/sh\n# stw change hook v1\nexit 42\n";
    fs::write(&file, edited).unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(
        json(&fx.path, &["hook", "status"], 0)["data"]["items"][0]["state"],
        "blocked"
    );
    json(&fx.path, &["hook", "install", "--chain"], 2);
    json(&fx.path, &["hook", "remove"], 2);
    assert_eq!(fs::read_to_string(&file).unwrap(), edited);
    assert!(!dir.join("commit-msg.stw-original").exists());
}

fn stage_for_git(ws: &Path, file: &str) {
    stage(ws, file);
    git(ws, &["add", "--", file]);
}
