//! `stw sync` and the agent-rules checkout: the state line, and the fast-forward update with its conditions.
use crate::common::FixtureCommand as _;
use crate::common::*;
use stw::sync::rules::{agent_rules, render_human, to_json, RulesOpts};

struct R {
    fx: Fx,
    old: gix::ObjectId,
    c2: gix::ObjectId,
}

/// main at c0 (checked out); origin/main at c2 (two owner commits: rules/global.md; skills/ and install.sh).
fn setup() -> R {
    let fx = Fx::new();
    let c0 = fx.commit(
        None,
        &[
            ("README.md", Some("readme\n")),
            ("install.sh", Some("echo old\n")),
        ],
        "c0",
    );
    let c1 = fx.commit(
        Some(c0),
        &[("rules/global.md", Some("rules\n"))],
        "rules: add global",
    );
    let c2 = fx.commit(
        Some(c1),
        &[
            ("skills/agent-workflow/SKILL.md", Some("skill\n")),
            ("install.sh", Some("touch EXECUTED\n")),
        ],
        "skills: add workflow",
    );
    fx.branch("main", c0);
    fx.set_head("main");
    fx.remote("main", c2);
    fx.origin_head("main");
    fx.track("main");
    fx.checkout_head();
    R { fx, old: c0, c2 }
}

fn opts() -> RulesOpts {
    RulesOpts {
        path: None,
        update: true,
        apply: true,
        offline: true,
        owners: vec![],
        committers: vec![],
    }
}

fn at(r: &R) -> RulesOpts {
    RulesOpts {
        path: Some(r.fx.path.clone()),
        ..opts()
    }
}

fn show(r: &R) -> stw::sync::rules::RulesRec {
    agent_rules(
        r.fx.path.parent().unwrap(),
        None,
        &RulesOpts {
            update: false,
            ..at(r)
        },
    )
}

fn untouched(r: &R) {
    assert_eq!(r.fx.tip("main"), r.old, "ref must not move");
    assert_eq!(r.fx.read("install.sh").as_deref(), Some("echo old\n"));
    assert!(!r.fx.exists("rules"));
}

#[test]
fn no_checkout_is_not_found_and_an_update_is_refused() {
    let fx = Fx::new();
    let dir = tempfile::tempdir_in(fx.path.parent().unwrap()).unwrap();
    let rec = agent_rules(
        dir.path(),
        None,
        &RulesOpts {
            update: false,
            ..opts()
        },
    );
    assert_eq!(render_human(&rec), "agent-rules: not found\n");
    let rec = agent_rules(dir.path(), None, &opts());
    assert_eq!(rec.action, "refused");
    let want = dir.path().join(".agents");
    assert!(
        rec.reason.contains(&want.display().to_string()),
        "{}",
        rec.reason
    );
    let given = dir.path().join("elsewhere");
    let rec = agent_rules(
        dir.path(),
        None,
        &RulesOpts {
            path: Some(given.clone()),
            ..opts()
        },
    );
    assert!(
        rec.reason.contains(&given.display().to_string()),
        "{}",
        rec.reason
    );
    assert!(!rec.reason.contains(".agents"), "{}", rec.reason);
    assert!(
        std::fs::read_dir(dir.path()).unwrap().next().is_none(),
        "nothing created"
    );
}

#[test]
fn the_default_place_is_the_agents_submodule_dir_in_the_workspace() {
    let r = setup();
    let root = r.fx.path.parent().unwrap().to_path_buf();
    std::fs::rename(&r.fx.path, root.join(".agents")).unwrap();
    let rec = agent_rules(
        &root,
        None,
        &RulesOpts {
            update: false,
            ..opts()
        },
    );
    assert_eq!(rec.state, "behind");
    // a checkout elsewhere in the workspace is not guessed
    std::fs::rename(root.join(".agents"), root.join("other")).unwrap();
    assert_eq!(
        agent_rules(
            &root,
            None,
            &RulesOpts {
                update: false,
                ..opts()
            }
        )
        .state,
        "not-found"
    );
}

#[test]
fn display_says_behind_with_count_and_as_of_last_fetch_and_changes_nothing() {
    let r = setup();
    let rec = show(&r);
    assert_eq!(rec.state, "behind");
    assert_eq!(
        render_human(&rec),
        "agent-rules: behind 2 commits of origin/main (as of last fetch)\n"
    );
    untouched(&r);
    assert_eq!(to_json(&rec)["behind"], 2);
}

#[test]
fn display_states_current_diverged_dirty_not_default_and_ahead() {
    let r = setup();
    r.fx.branch("main", r.c2);
    r.fx.checkout_head();
    assert_eq!(
        render_human(&show(&r)),
        "agent-rules: current (as of last fetch)\n"
    );

    let local = r.fx.commit(Some(r.c2), &[("x", Some("x\n"))], "local");
    r.fx.branch("main", local);
    r.fx.checkout_head();
    assert!(render_human(&show(&r))
        .starts_with("agent-rules: ahead 1 commit of origin/main (local only)"));

    let other = r.fx.commit(Some(r.old), &[("y", Some("y\n"))], "other");
    r.fx.branch("main", other);
    r.fx.checkout_head();
    assert!(render_human(&show(&r)).starts_with("agent-rules: diverged"));

    r.fx.branch("main", r.old);
    r.fx.checkout_head();
    r.fx.write("README.md", "edited\n");
    assert!(render_human(&show(&r)).starts_with("agent-rules: dirty"));

    let r = setup();
    r.fx.branch("topic", r.old);
    r.fx.set_head("topic");
    assert!(render_human(&show(&r)).starts_with("agent-rules: not on default branch"));
}

#[test]
fn update_fast_forwards_and_lists_commits_files_and_the_new_sessions_note() {
    let r = setup();
    let rec = agent_rules(r.fx.path.parent().unwrap(), None, &at(&r));
    assert_eq!(rec.action, "updated", "{}", rec.reason);
    assert_eq!(r.fx.tip("main"), r.c2);
    assert_eq!(r.fx.read("rules/global.md").as_deref(), Some("rules\n"));
    assert_eq!(rec.commits.len(), 2);
    assert_eq!(rec.commits[0].subject, "skills: add workflow");
    assert_eq!(
        rec.flagged,
        [
            "install.sh",
            "rules/global.md",
            "skills/agent-workflow/SKILL.md"
        ]
    );
    let text = render_human(&rec);
    assert!(text.contains("! skills/agent-workflow/SKILL.md"), "{text}");
    assert!(
        text.contains("applies to NEW sessions; running agents keep their loaded rules"),
        "{text}"
    );
    assert!(
        !text.contains("next:") && !text.contains("\n    run "),
        "stw prints no commands: {text}"
    );
}

#[test]
fn update_never_runs_install_sh_and_writes_nothing_outside_the_checkout() {
    let r = setup();
    let parent = r.fx.path.parent().unwrap().to_path_buf();
    let before: Vec<_> = std::fs::read_dir(&parent)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    let rec = agent_rules(&parent, None, &at(&r));
    assert_eq!(rec.action, "updated");
    assert_eq!(
        r.fx.read("install.sh").as_deref(),
        Some("touch EXECUTED\n"),
        "file updated, not run"
    );
    assert!(!r.fx.exists("EXECUTED") && !parent.join("EXECUTED").exists());
    let after: Vec<_> = std::fs::read_dir(&parent)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(before, after);
}

#[test]
fn dry_run_shows_the_result_and_changes_nothing() {
    let r = setup();
    let rec = agent_rules(
        r.fx.path.parent().unwrap(),
        None,
        &RulesOpts {
            apply: false,
            offline: true,
            ..at(&r)
        },
    );
    assert_eq!(rec.action, "would-update");
    assert_eq!(
        rec.fetch, "skipped-offline",
        "an offline dry run never fetches"
    );
    assert_eq!(rec.commits.len(), 2);
    assert_eq!(rec.head.as_deref(), Some(r.old.to_string().as_str()));
    let text = render_human(&rec);
    assert!(text.contains("behind 2 commits of origin/main"), "{text}");
    assert!(text.contains("rules commit "), "{text}");
    assert!(
        text.contains("dry run (--plan): would fast-forward; nothing was fetched or written"),
        "{text}"
    );
    untouched(&r);
}

fn refused(r: &R, needle: &str) {
    let rec = agent_rules(r.fx.path.parent().unwrap(), None, &at(r));
    assert_eq!(rec.action, "refused");
    assert!(rec.reason.contains(needle), "{}", rec.reason);
    assert!(render_human(&rec).contains("refused, nothing changed"));
}

#[test]
fn update_is_refused_for_a_dirty_tree() {
    let r = setup();
    r.fx.write("README.md", "edited\n");
    refused(&r, "changed file");
    assert!(!r.fx.exists("rules"));
    assert_eq!(r.fx.tip("main"), r.old);
}

#[test]
fn update_is_refused_off_the_default_branch() {
    let r = setup();
    r.fx.branch("topic", r.old);
    r.fx.set_head("topic");
    refused(&r, "not the default branch");
    assert_eq!(r.fx.tip("topic"), r.old);
}

#[test]
fn update_is_refused_when_diverged() {
    let r = setup();
    let local = r.fx.commit(Some(r.old), &[("y", Some("y\n"))], "local");
    r.fx.branch("main", local);
    r.fx.checkout_head();
    refused(&r, "not a fast-forward");
    assert_eq!(r.fx.tip("main"), local);
}

fn with_foreign(author: (&str, &str), committer: (&str, &str)) -> R {
    let mut r = setup();
    let c3 = r.fx.commit_by(
        Some(r.c2),
        &[("guards/x", Some("x\n"))],
        "guards: x",
        author,
        committer,
    );
    r.fx.remote("main", c3);
    r.c2 = c3;
    r
}

fn who(name: &str, email: &str) -> stw::lint_pr::Identity {
    stw::lint_pr::Identity {
        name: name.into(),
        email: email.into(),
    }
}

#[test]
fn foreign_authors_are_listed_once_as_information_when_the_owner_flags_admit_them() {
    let r = with_foreign(
        ("Eve", "eve@example.org"),
        ("Web Flow", "noreply@github.com"),
    );
    let rec = agent_rules(
        r.fx.path.parent().unwrap(),
        None,
        &RulesOpts {
            owners: vec![who("T", "t@example.com"), who("Eve", "eve@example.org")],
            committers: vec![who("Web Flow", "noreply@github.com")],
            ..at(&r)
        },
    );
    assert_eq!(rec.action, "updated", "{}", rec.reason);
    assert_eq!(r.fx.tip("main"), r.c2);
    assert_eq!(
        rec.foreign,
        ["Eve <eve@example.org>", "Web Flow <noreply@github.com>"]
    );
    let text = render_human(&rec);
    assert_eq!(text.matches("info: new commits by").count(), 1, "{text}");
    assert!(
        text.contains("Eve <eve@example.org>, Web Flow <noreply@github.com>"),
        "{text}"
    );
    // own commits only: no note
    let r = setup();
    let rec = agent_rules(r.fx.path.parent().unwrap(), None, &at(&r));
    assert!(rec.foreign.is_empty() && !render_human(&rec).contains("info:"));
    // the configured identity decides what is foreign
    let r = with_foreign(("Eve", "eve@example.org"), ("Eve", "eve@example.org"));
    r.fx.set_identity("Eve", "eve@example.org");
    let both = RulesOpts {
        owners: vec![who("T", "t@example.com"), who("Eve", "eve@example.org")],
        ..at(&r)
    };
    let rec = agent_rules(r.fx.path.parent().unwrap(), None, &both);
    assert_eq!(rec.action, "updated", "{}", rec.reason);
    assert_eq!(rec.foreign, ["T <t@example.com>"]);
}

fn detach(r: &R, id: gix::ObjectId) {
    std::fs::write(r.fx.path.join(".git/HEAD"), format!("{id}\n")).unwrap();
    r.fx.checkout_head();
}

/// Make the fixture look like a submodule: the git directory moved away, `.git` a file pointing to it.
fn make_submodule(r: &R) {
    let modules = r.fx.path.parent().unwrap().join("modules/agents");
    std::fs::create_dir_all(modules.parent().unwrap()).unwrap();
    std::fs::rename(r.fx.path.join(".git"), &modules).unwrap();
    std::fs::write(r.fx.path.join(".git"), "gitdir: ../modules/agents\n").unwrap();
}

#[test]
fn a_detached_submodule_checkout_fast_forwards_without_committing_the_superproject() {
    let r = setup();
    detach(&r, r.old);
    make_submodule(&r);
    let root = r.fx.path.parent().unwrap().to_path_buf();
    let rec = agent_rules(&root, None, &at(&r));
    assert!(rec.detached && rec.submodule);
    assert_eq!(rec.action, "updated", "{}", rec.reason);
    let repo = gix::open(&r.fx.path).unwrap();
    assert_eq!(repo.head_id().unwrap().detach(), r.c2);
    assert!(repo.head_name().unwrap().is_none(), "still detached");
    assert_eq!(r.fx.read("rules/global.md").as_deref(), Some("rules\n"));
    let text = render_human(&rec);
    assert!(text.contains("(detached HEAD)"), "{text}");
    assert!(
        text.contains("repo has a new commit, recorded as modified in the workspace"),
        "{text}"
    );
    assert!(!text.contains("next:"), "{text}");
}

#[test]
fn a_detached_checkout_that_is_current_changes_nothing() {
    let r = setup();
    detach(&r, r.c2);
    let rec = agent_rules(r.fx.path.parent().unwrap(), None, &at(&r));
    assert_eq!(rec.state, "current");
    assert_eq!(rec.action, "none", "{}", rec.reason);
    assert!(!render_human(&rec).contains("refused"));
}

#[test]
fn a_detached_checkout_with_diverged_commits_or_changes_is_refused() {
    let r = setup();
    let local = r.fx.commit(Some(r.old), &[("y", Some("y\n"))], "local");
    detach(&r, local);
    refused(&r, "diverged");
    let r = setup();
    detach(&r, r.old);
    r.fx.write("README.md", "edited\n");
    refused(&r, "changed file");
    assert!(!r.fx.exists("rules"));
    assert_eq!(r.fx.read("README.md").as_deref(), Some("edited\n"));
}

fn stw(args: &[&str]) -> std::process::Output {
    std::process::Command::new(env!("CARGO_BIN_EXE_stw"))
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn cli_json_carries_agent_rules_and_a_refusal_exits_1() {
    let r = setup();
    let root = r.fx.path.parent().unwrap().to_path_buf();
    std::fs::rename(&r.fx.path, root.join(".agents")).unwrap();
    gix::init(&root).unwrap();
    let rs = root.to_str().unwrap();
    let o = stw(&["sync", "--plan", "--root", rs, "--offline", "--json"]);
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["agent_rules"]["state"], "behind");
    assert_eq!(o.status.code(), Some(0), "{v}");
    // with --plan --offline: reports, fetches and changes nothing
    let o = stw(&[
        "sync",
        "--plan",
        "--offline",
        "--root",
        rs,
        "--rules",
        "--owner-identity",
        "T <t@example.com>",
    ]);
    assert_eq!(o.status.code(), Some(0));
    let text = String::from_utf8_lossy(&o.stdout).into_owned();
    assert!(text.contains("dry run (--plan)"), "{text}");
    assert!(!root.join(".agents/rules").exists());
    // a refusal exits 1
    std::fs::write(root.join(".agents/README.md"), "edited\n").unwrap();
    let o = stw(&[
        "sync",
        "--root",
        rs,
        "--offline",
        "--rules",
        "--owner-identity",
        "T <t@example.com>",
    ]);
    assert_eq!(o.status.code(), Some(1));
    let text = String::from_utf8_lossy(&o.stdout).into_owned();
    let text = text[text.find("agent-rules:").unwrap()..].to_string();
    assert!(text.contains("refused, nothing changed"), "{text}");
    assert!(!text.contains("next:"), "{text}");
    std::fs::write(root.join(".agents/README.md"), "readme\n").unwrap();
    // updated
    let o = stw(&[
        "sync",
        "--root",
        rs,
        "--offline",
        "--rules",
        "--owner-identity",
        "T <t@example.com>",
    ]);
    assert_eq!(
        o.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&o.stdout)
    );
    assert!(root.join(".agents/rules/global.md").exists());
    // status takes the same --rules-path
    let other = root.join(".agents");
    let o = stw(&[
        "status",
        "--root",
        rs,
        "--offline",
        "--json",
        "--rules-path",
        other.to_str().unwrap(),
    ]);
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["data"]["agent_rules"]["state"], "current", "{v}");
    // --dry-run is the same as --plan
    let o = stw(&["sync", "--root", rs, "--offline", "--dry-run", "--rules"]);
    assert_eq!(o.status.code(), Some(0));
}

#[test]
fn ahead_only_is_a_no_op_for_a_branch_and_for_a_detached_head() {
    for detached in [false, true] {
        let r = setup();
        let local = r.fx.commit(Some(r.c2), &[("y", Some("y\n"))], "local");
        r.fx.branch("main", local);
        if detached {
            detach(&r, local);
        } else {
            r.fx.checkout_head();
        }
        let rec = agent_rules(r.fx.path.parent().unwrap(), None, &at(&r));
        assert_eq!(rec.action, "none", "detached={detached}: {}", rec.reason);
        let text = render_human(&rec);
        assert!(
            text.contains("ahead of origin/main by 1 commit, nothing to fast-forward"),
            "{text}"
        );
        assert!(!text.contains("refused"));
    }
}

#[test]
fn the_cause_of_an_unknown_default_branch_is_named() {
    // no remote origin at all
    let r = setup();
    let cfg = r.fx.path.join(".git/config");
    let text = std::fs::read_to_string(&cfg).unwrap();
    let cut = text.find("[remote \"origin\"]").unwrap();
    let end = text[cut..].find("[user]").unwrap() + cut;
    std::fs::write(&cfg, format!("{}{}", &text[..cut], &text[end..])).unwrap();
    std::fs::remove_dir_all(r.fx.path.join(".git/refs/remotes")).unwrap();
    let o = RulesOpts {
        offline: false,
        ..at(&r)
    };
    let rec = agent_rules(r.fx.path.parent().unwrap(), None, &o);
    assert_eq!(rec.action, "refused");
    assert!(rec.reason.contains("no remote origin"), "{}", rec.reason);
    assert!(!rec.reason.contains("fetch first"));
    // origin without any default branch
    let fx = Fx::new();
    let c0 = fx.commit(None, &[("a", Some("a\n"))], "c0");
    fx.branch("main", c0);
    fx.set_head("main");
    fx.checkout_head();
    let rec = agent_rules(
        fx.path.parent().unwrap(),
        None,
        &RulesOpts {
            path: Some(fx.path.clone()),
            ..opts()
        },
    );
    assert_eq!(rec.action, "refused");
    assert!(
        rec.reason.contains("origin has no default branch"),
        "{}",
        rec.reason
    );
}

#[test]
fn origin_head_on_another_branch_decides_the_default() {
    let r = setup();
    r.fx.remote("trunk", r.c2);
    r.fx.origin_head("trunk");
    refused(&r, "not the default branch (origin/trunk)");
    r.fx.branch("trunk", r.old);
    r.fx.set_head("trunk");
    let rec = agent_rules(r.fx.path.parent().unwrap(), None, &at(&r));
    assert_eq!(rec.action, "updated", "{}", rec.reason);
    assert_eq!(r.fx.tip("trunk"), r.c2);
    assert_eq!(r.fx.tip("main"), r.old);
}

#[test]
fn a_linked_worktree_is_not_a_submodule() {
    let r = setup();
    r.fx.branch("wt", r.old);
    let wt = real_worktree(&r.fx, "x", "wt");
    assert!(wt.join(".git").is_file());
    let rec = agent_rules(
        r.fx.path.parent().unwrap(),
        None,
        &RulesOpts {
            path: Some(wt),
            ..opts()
        },
    );
    assert!(!rec.submodule);
    // a real submodule layout is one
    let r = setup();
    detach(&r, r.old);
    make_submodule(&r);
    let rec = agent_rules(r.fx.path.parent().unwrap(), None, &at(&r));
    assert!(rec.submodule);
}

/// Checkout at c0 on branch main (upstream origin/main), whose origin is a local repository with a newer commit.
fn with_local_origin() -> (Fx, Fx, gix::ObjectId) {
    let files = [
        ("README.md", Some("readme\n")),
        ("install.sh", Some("echo old\n")),
    ];
    let origin = Fx::new();
    let o0 = origin.commit(None, &files, "c0");
    let o1 = origin.commit(
        Some(o0),
        &[("rules/global.md", Some("rules\n"))],
        "rules: add global",
    );
    origin.branch("main", o1);
    origin.set_head("main");
    let fx = Fx::new();
    let c0 = fx.commit(None, &files, "c0");
    assert_eq!(c0, o0, "fixtures build the same first commit");
    fx.branch("main", c0);
    fx.set_head("main");
    fx.remote("main", c0);
    fx.origin_head("main");
    fx.track("main");
    fx.checkout_head();
    fx.set_origin_url(origin.path.to_str().unwrap());
    (fx, origin, o1)
}

#[test]
fn apply_fetches_a_local_origin_when_online() {
    let (fx, _origin, o1) = with_local_origin();
    let rec = agent_rules(
        fx.path.parent().unwrap(),
        None,
        &RulesOpts {
            path: Some(fx.path.clone()),
            update: true,
            apply: true,
            ..Default::default()
        },
    );
    assert_eq!(rec.fetch, "ok", "{}", rec.reason);
    assert_eq!(rec.action, "updated", "{}", rec.reason);
    assert_eq!(fx.tip("main"), o1);
    assert_eq!(fx.read("rules/global.md").as_deref(), Some("rules\n"));
}

#[test]
fn the_rules_submodule_is_only_touched_by_rules_apply() {
    let (fx, _origin, o1) = with_local_origin();
    let root = fx.path.parent().unwrap().to_path_buf();
    let sub = root.join(".agents");
    std::fs::rename(&fx.path, &sub).unwrap();
    gix::init(&root).unwrap();
    std::fs::write(
        root.join(".gitmodules"),
        "[submodule \".agents\"]\n\tpath = .agents\n\turl = https://github.com/wstein/dotagents\n",
    )
    .unwrap();
    let rs = root.to_str().unwrap();
    let run = |args: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_stw"))
            .env("HOME", "/nonexistent")
            .env("STW_KEYCHAIN_SERVICE", "stw-test-no-such-service")
            .env_remove("GH_CONFIG_DIR")
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("GITHUB_TOKEN")
            .env_remove("GH_TOKEN")
            .args(args)
            .output()
            .unwrap()
    };
    let tip = || gix::open(&sub).unwrap().head_id().unwrap().detach();
    let old = tip();
    // (1) plain sync leaves it alone: not listed, not fetched, not moved
    let o = run(&["sync", "--root", rs]);
    let text = String::from_utf8_lossy(&o.stdout).into_owned();
    assert!(!text.contains(".agents"), "{text}");
    assert_eq!(tip(), old, "{text}");
    assert!(!sub.join("rules").exists());
    let o = run(&["status", "--root", rs, "--offline"]);
    assert!(!String::from_utf8_lossy(&o.stdout).contains("  .agents"));
    // (2) --rules updates it once, with the preview
    let o = run(&[
        "sync",
        "--rules",
        "--root",
        rs,
        "--owner-identity",
        "T <t@example.com>",
    ]);
    let text = String::from_utf8_lossy(&o.stdout).into_owned();
    assert_eq!(o.status.code(), Some(0), "{text}");
    assert_eq!(tip(), o1);
    assert_eq!(text.matches("rules: add global").count(), 1, "{text}");
    assert!(text.contains("! rules/global.md"), "{text}");
    assert!(text.contains("applies to NEW sessions"), "{text}");
    // (3) the superproject was not written: no commit
    assert!(gix::open(&root).unwrap().head_id().is_err());
}

#[test]
fn plan_and_dry_run_with_rules_fetch_the_tracking_ref_and_move_nothing_online() {
    let (fx, origin, o1) = with_local_origin();
    // origin is two commits ahead of the checkout
    let o2 = origin.commit(Some(o1), &[("more.md", Some("more\n"))], "rules: more");
    origin.branch("main", o2);
    let root = fx.path.parent().unwrap().to_path_buf();
    std::fs::rename(&fx.path, root.join(".agents")).unwrap();
    gix::init(&root).unwrap();
    let rs = root.to_str().unwrap();
    let sub = root.join(".agents");
    let c0 = gix::open(&sub).unwrap().head_id().unwrap().detach();
    let run = |args: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_stw"))
            .env("HOME", "/nonexistent")
            .env("STW_KEYCHAIN_SERVICE", "stw-test-no-such-service")
            .env_remove("GH_CONFIG_DIR")
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("GITHUB_TOKEN")
            .env_remove("GH_TOKEN")
            .args(args)
            .output()
            .unwrap()
    };
    for flags in [
        &["--dry-run"][..],
        &["--plan"][..],
        &["--plan", "--dry-run"][..],
    ] {
        let mut args = vec![
            "sync",
            "--rules",
            "--root",
            rs,
            "--owner-identity",
            "T <t@example.com>",
        ];
        args.extend_from_slice(flags);
        let text = String::from_utf8_lossy(&run(&args).stdout).into_owned();
        assert!(text.contains("dry run (--plan)"), "{flags:?}: {text}");
        args.push("--json");
        let o = run(&args);
        let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
        // like Go, the plan of --rules fetches origin: it knows the two new commits without an earlier fetch
        assert_eq!(v["agent_rules"]["fetch"], "ok", "{flags:?}: {v}");
        assert_eq!(v["agent_rules"]["action"], "would-update", "{flags:?}: {v}");
        assert_eq!(gix::open(&sub).unwrap().head_id().unwrap(), c0, "{flags:?}");
        assert!(!sub.join("rules").exists(), "{flags:?}");
    }
    let fetched = gix::open(&sub)
        .unwrap()
        .find_reference("refs/remotes/origin/main")
        .unwrap()
        .id()
        .detach();
    assert_eq!(fetched, o2, "the plan fetched the tracking ref");
    // without the flag the same checkout is fetched and moved to origin's tip
    let o = run(&[
        "sync",
        "--rules",
        "--root",
        rs,
        "--owner-identity",
        "T <t@example.com>",
        "--json",
    ]);
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["agent_rules"]["fetch"], "ok", "{v}");
    assert_eq!(gix::open(&sub).unwrap().head_id().unwrap(), o2);
}

// ---- identity mismatches are diagnostics; --owner-identity and --allowed-committer do not refuse

#[test]
fn a_foreign_author_is_listed_and_does_not_refuse_the_update() {
    let r = with_foreign(("Eve", "eve@example.org"), ("T", "t@example.com"));
    let run = agent_rules(r.fx.path.parent().unwrap(), None, &at(&r));
    assert_eq!(run.action, "updated", "{}", run.reason);
    assert_eq!(r.fx.tip("main"), r.c2);
    assert!(
        run.foreign.iter().any(|s| s == "Eve <eve@example.org>"),
        "{:?}",
        run.foreign
    );
    assert!(!run.reason.contains("author"), "{}", run.reason);
    let r = with_foreign(("Eve", "eve@example.org"), ("T", "t@example.com"));
    let plan = agent_rules(
        r.fx.path.parent().unwrap(),
        None,
        &RulesOpts {
            apply: false,
            ..at(&r)
        },
    );
    assert_eq!(plan.action, "would-update", "{}", plan.reason);
    assert_ne!(r.fx.tip("main"), r.c2, "a plan writes nothing");
    let text = render_human(&plan);
    assert!(
        text.contains("info: new commits by Eve <eve@example.org>"),
        "{text}"
    );
}

#[test]
fn a_foreign_committer_is_listed_and_does_not_refuse_the_update() {
    let r = with_foreign(("T", "t@example.com"), ("Web Flow", "noreply@github.com"));
    let run = agent_rules(r.fx.path.parent().unwrap(), None, &at(&r));
    assert_eq!(run.action, "updated", "{}", run.reason);
    assert_eq!(r.fx.tip("main"), r.c2);
    assert!(
        run.foreign
            .iter()
            .any(|s| s == "Web Flow <noreply@github.com>"),
        "{:?}",
        run.foreign
    );
}

#[test]
fn a_github_noreply_committer_fast_forwards_without_an_allowlist() {
    let committer = ("Werner Stein", "wstein@users.noreply.github.com");
    let r = with_foreign(("Werner Stein", "openai@wstein.de"), committer);
    let plan = agent_rules(
        r.fx.path.parent().unwrap(),
        None,
        &RulesOpts {
            apply: false,
            ..at(&r)
        },
    );
    assert_eq!(plan.action, "would-update", "{}", plan.reason);
    assert_ne!(r.fx.tip("main"), r.c2, "a plan writes nothing");
    assert!(
        plan.foreign
            .iter()
            .any(|s| s == "Werner Stein <wstein@users.noreply.github.com>"),
        "{:?}",
        plan.foreign
    );
    let r = with_foreign(("Werner Stein", "openai@wstein.de"), committer);
    let run = agent_rules(r.fx.path.parent().unwrap(), None, &at(&r));
    assert_eq!(run.action, "updated", "{}", run.reason);
    assert_eq!(r.fx.tip("main"), r.c2);
}

#[test]
fn an_allowed_committer_updates_even_when_the_author_differs() {
    let r = with_foreign(
        ("Eve", "eve@example.org"),
        ("Web Flow", "noreply@github.com"),
    );
    let ok = agent_rules(
        r.fx.path.parent().unwrap(),
        None,
        &RulesOpts {
            committers: vec![who("Web Flow", "noreply@github.com")],
            ..at(&r)
        },
    );
    assert_eq!(ok.action, "updated", "{}", ok.reason);
    assert!(
        ok.foreign.iter().any(|s| s == "Eve <eve@example.org>"),
        "{:?}",
        ok.foreign
    );
}

#[test]
fn owner_identity_and_allowed_committer_do_not_refuse() {
    let r = setup();
    let rec = agent_rules(
        r.fx.path.parent().unwrap(),
        None,
        &RulesOpts {
            owners: vec![who("Eve", "eve@example.org")],
            committers: vec![who("Web Flow", "noreply@github.com")],
            ..at(&r)
        },
    );
    assert_eq!(rec.action, "updated", "{}", rec.reason);
    assert_eq!(r.fx.tip("main"), r.c2);
}

#[test]
fn without_any_owner_identity_the_update_still_proceeds() {
    let r = setup();
    r.fx.strip_identity();
    let root = r.fx.path.parent().unwrap().to_path_buf();
    std::fs::rename(&r.fx.path, root.join(".agents")).unwrap();
    gix::init(&root).unwrap();
    let home = root.join("home");
    std::fs::create_dir(&home).unwrap();
    let o = std::process::Command::new(env!("CARGO_BIN_EXE_stw"))
        .fixture_env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env("HOME", &home)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .current_dir(&root)
        .args(["sync", "--offline", "--rules", "--root"])
        .arg(&root)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&o.stdout).into_owned();
    assert_eq!(o.status.code(), Some(0), "{text}");
    assert!(!text.contains("no owner identity"), "{text}");
    assert!(!text.contains("refused"), "{text}");
    assert!(root.join(".agents/rules/global.md").is_file(), "{text}");
}

fn plan_opts(fx: &Fx, offline: bool) -> RulesOpts {
    RulesOpts {
        path: Some(fx.path.clone()),
        update: true,
        apply: false,
        offline,
        ..Default::default()
    }
}

fn tracking_tip(fx: &Fx) -> gix::ObjectId {
    gix::open(&fx.path)
        .unwrap()
        .find_reference("refs/remotes/origin/main")
        .unwrap()
        .id()
        .detach()
}

#[test]
fn the_rules_plan_fetches_a_local_origin_like_go_and_writes_only_the_tracking_ref() {
    let (fx, _origin, o1) = with_local_origin();
    let head = gix::open(&fx.path).unwrap().head_id().unwrap().detach();
    let rec = agent_rules(fx.path.parent().unwrap(), None, &plan_opts(&fx, false));
    assert_eq!(rec.fetch, "ok", "{}", rec.reason);
    assert_eq!(rec.action, "would-update", "{}", rec.reason);
    assert_eq!(rec.commits.len(), 1);
    assert_eq!(tracking_tip(&fx), o1);
    assert_eq!(
        gix::open(&fx.path).unwrap().head_id().unwrap().detach(),
        head
    );
    assert!(
        !fx.path.join("rules").exists(),
        "the working tree did not move"
    );
    let text = render_human(&rec);
    assert!(
        text.contains(
            "dry run (--plan): would fast-forward; only the remote-tracking refs were fetched"
        ),
        "{text}"
    );
}

#[test]
fn the_offline_rules_plan_fetches_nothing() {
    let (fx, _origin, o1) = with_local_origin();
    let rec = agent_rules(fx.path.parent().unwrap(), None, &plan_opts(&fx, true));
    assert_eq!(rec.fetch, "skipped-offline");
    assert_ne!(tracking_tip(&fx), o1);
}

#[test]
fn a_plan_without_rules_does_not_fetch_the_rules_checkout() {
    let (fx, _origin, o1) = with_local_origin();
    let mut o = plan_opts(&fx, false);
    o.update = false;
    let rec = agent_rules(fx.path.parent().unwrap(), None, &o);
    assert_eq!(rec.fetch, "not-run");
    assert_ne!(tracking_tip(&fx), o1);
}

#[test]
fn the_rules_plan_refuses_when_origin_cannot_be_fetched() {
    let (fx, _origin, _o1) = with_local_origin();
    let before = tracking_tip(&fx);
    fx.set_origin_url(
        fx.path
            .parent()
            .unwrap()
            .join("no-such-origin")
            .to_str()
            .unwrap(),
    );
    let rec = agent_rules(fx.path.parent().unwrap(), None, &plan_opts(&fx, false));
    assert_eq!(rec.fetch, "failed", "{}", rec.reason);
    assert_eq!(rec.action, "refused");
    assert!(rec.reason.contains("fetch failed"), "{}", rec.reason);
    assert_eq!(tracking_tip(&fx), before);
}

#[test]
fn the_rules_plan_refuses_a_refspec_that_writes_outside_the_namespace() {
    use std::io::Write;
    let (fx, _origin, o1) = with_local_origin();
    std::fs::OpenOptions::new()
        .append(true)
        .open(fx.path.join(".git/config"))
        .unwrap()
        .write_all(b"[remote \"origin\"]\n\tfetch = +refs/tags/*:refs/tags/*\n")
        .unwrap();
    let rec = agent_rules(fx.path.parent().unwrap(), None, &plan_opts(&fx, false));
    assert_eq!(rec.action, "refused", "{}", rec.reason);
    assert!(rec.reason.contains("refs/tags/*"), "{}", rec.reason);
    assert_ne!(tracking_tip(&fx), o1, "nothing was fetched");
}

/// Every file below `dir` (the `.git` directory included) with its bytes.
fn bytes_below(dir: &std::path::Path) -> std::collections::BTreeMap<String, Vec<u8>> {
    fn walk(
        base: &std::path::Path,
        dir: &std::path::Path,
        out: &mut std::collections::BTreeMap<String, Vec<u8>>,
    ) {
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            let rel = p.strip_prefix(base).unwrap().display().to_string();
            if p.is_dir() {
                out.insert(format!("{rel}/"), Vec::new());
                walk(base, &p, out);
            } else {
                out.insert(rel, std::fs::read(&p).unwrap());
            }
        }
    }
    let mut out = std::collections::BTreeMap::new();
    walk(dir, dir, &mut out);
    out
}

fn add_origin_refspec(fx: &Fx, spec: &str) {
    use std::io::Write;
    std::fs::OpenOptions::new()
        .append(true)
        .open(fx.path.join(".git/config"))
        .unwrap()
        .write_all(format!("[remote \"origin\"]\n\tfetch = {spec}\n").as_bytes())
        .unwrap();
}

fn run_opts(fx: &Fx, offline: bool) -> RulesOpts {
    RulesOpts {
        apply: true,
        ..plan_opts(fx, offline)
    }
}

// Go `rulesFetch` checks the refspecs (`checkRefspecs`) before it fetches, in a run as in a plan: a refspec that
// writes outside refs/remotes/origin/ means no fetch. Rust refuses the run like the plan (deviation 15 (a)).
#[test]
fn the_rules_run_refuses_a_refspec_that_writes_outside_the_namespace_and_writes_nothing() {
    for spec in [
        "+refs/tags/*:refs/tags/*",
        "+refs/heads/*:refs/heads/*",
        "+refs/heads/*:refs/remotes/origin-mirror/*",
    ] {
        let (fx, _origin, o1) = with_local_origin();
        add_origin_refspec(&fx, spec);
        let before = bytes_below(&fx.path);
        let rec = agent_rules(fx.path.parent().unwrap(), None, &run_opts(&fx, false));
        assert_eq!(rec.action, "refused", "{spec}: {}", rec.reason);
        assert_eq!(rec.fetch, "failed", "{spec}");
        assert!(!rec.updated, "{spec}");
        let shown = spec.trim_start_matches('+');
        assert!(
            rec.reason.contains(&format!("\"{shown}\"")),
            "{spec}: {}",
            rec.reason
        );
        assert!(
            rec.reason.contains("writes outside refs/remotes/origin/*"),
            "{spec}: {}",
            rec.reason
        );
        assert!(
            rec.reason
                .contains("sync --rules must not write a local ref; nothing was fetched"),
            "{spec}: {}",
            rec.reason
        );
        assert_ne!(tracking_tip(&fx), o1, "{spec}: nothing was fetched");
        assert_eq!(bytes_below(&fx.path), before, "{spec}: nothing was written");
    }
}

#[test]
fn the_rules_run_checks_the_refspec_only_when_it_fetches() {
    let (fx, _origin, o1) = with_local_origin();
    add_origin_refspec(&fx, "+refs/tags/*:refs/tags/*");
    let rec = agent_rules(fx.path.parent().unwrap(), None, &run_opts(&fx, true));
    assert_eq!(rec.fetch, "skipped-offline");
    assert!(!rec.reason.contains("refs/tags/*"), "{}", rec.reason);
    assert_ne!(tracking_tip(&fx), o1);
}

#[test]
fn a_refused_refspec_is_escaped_once_and_truncation_is_visible() {
    let (fx, _origin, _) = with_local_origin();
    let hostile = format!("refs/heads/topic\u{202e}:refs/heads/{}", "x".repeat(220));
    add_origin_refspec(&fx, &hostile);
    let rec = agent_rules(fx.path.parent().unwrap(), None, &run_opts(&fx, false));
    assert_eq!(rec.action, "refused", "{}", rec.reason);
    let text = render_human(&rec);
    for rendered in [&rec.reason, &text] {
        assert!(
            rendered.contains("\"refs/heads/topic\\u{202e}:refs/heads/"),
            "{rendered}"
        );
        assert!(rendered.contains("…\" of origin"), "{rendered}");
        assert!(!rendered.contains('\u{202e}'), "{rendered:?}");
    }
}

#[test]
fn rules_refusal_escapes_a_hostile_branch_and_checkout_path() {
    let (fx, _origin, _) = with_local_origin();
    let branch = "topic\u{202e}end";
    fx.branch(branch, fx.tip("main"));
    fx.set_head(branch);
    let rec = agent_rules(fx.path.parent().unwrap(), None, &run_opts(&fx, true));
    let text = render_human(&rec);
    assert!(text.contains("topic\\u{202e}end is checked out"), "{text}");
    assert!(!text.contains('\u{202e}'), "{text:?}");
    let json = to_json(&rec);
    assert_eq!(json["branch"], branch);
    assert_eq!(json["reason"], rec.reason);
    assert!(text.contains(json["reason"].as_str().unwrap()), "{text}");
    let missing = fx.path.join("missing\u{1b}[31m");
    let rec = agent_rules(
        fx.path.parent().unwrap(),
        None,
        &RulesOpts {
            path: Some(missing),
            ..run_opts(&fx, true)
        },
    );
    let text = render_human(&rec);
    assert!(text.contains("missing\\u{1b}[31m"), "{text}");
    assert!(!text.contains('\u{1b}'), "{text:?}");
    let json = to_json(&rec);
    assert_eq!(json["reason"], rec.reason);
    assert!(text.contains(json["reason"].as_str().unwrap()), "{text}");
}

fn verify_rules_fetch_tag_choice(apply: bool) {
    let (fx, _origin, _) = with_local_origin();
    let tag = fx.tip("main");
    fx.set_ref("refs/tags/localtag", tag);
    use std::io::Write;
    let mut cfg = std::fs::OpenOptions::new()
        .append(true)
        .open(fx.path.join(".git/config"))
        .unwrap();
    cfg.write_all(b"[fetch]\n\tprune = true\n\tpruneTags = true\n")
        .unwrap();
    let rec = agent_rules(
        fx.path.parent().unwrap(),
        None,
        &RulesOpts {
            apply,
            ..plan_opts(&fx, false)
        },
    );
    assert_eq!(rec.fetch, "ok", "{rec:?}");
    assert_eq!(
        fx.repo().find_reference("refs/tags/localtag").is_ok(),
        !apply,
        "apply={apply}: {rec:?}"
    );
}

#[test]
fn rules_plan_preserves_tags_even_with_prune_tags_configuration() {
    verify_rules_fetch_tag_choice(false);
}

#[test]
fn rules_run_follows_prune_tags_configuration() {
    verify_rules_fetch_tag_choice(true);
}

#[test]
fn a_rules_plan_ignores_an_unreadable_nested_submodule() {
    let j = crate::synchronization::sync_journal::setup();
    j.w.git(&j.ws, &["fetch", "-q", "origin"]);
    std::fs::write(j.sub.join(".git"), "gitdir: /nonexistent/stw/submodule\n").unwrap();
    let rec = agent_rules(
        &j.w.base,
        None,
        &RulesOpts {
            path: Some(j.ws.clone()),
            update: true,
            apply: false,
            offline: true,
            ..Default::default()
        },
    );
    assert_eq!(rec.action, "would-update", "{rec:?}");
    assert_eq!(rec.dirty, 0, "{rec:?}");
    assert_eq!(j.tip(&j.ws), j.ws_old);
}

#[test]
fn the_rules_preview_escapes_remote_names_paths_and_commit_text() {
    use stw::sync::rules::{NewCommit, RulesRec};
    let rec = RulesRec {
        state: "ahead".into(),
        default_ref: Some("origin/main\u{202e}".into()),
        ahead: Some(1),
        requested: true,
        action: "none".into(),
        commits: vec![NewCommit {
            sha: "a".repeat(40),
            subject: "subject\u{1b}[31m".into(),
            author: "author\u{202e}".into(),
            ..Default::default()
        }],
        files: vec!["rules/a\u{202e}".into()],
        foreign: vec!["other\u{1b}[32m".into()],
        ..Default::default()
    };
    let text = render_human(&rec);
    for expected in [
        "origin/main\\u{202e}",
        "subject\\u{1b}[31m",
        "author\\u{202e}",
        "rules/a\\u{202e}",
        "other\\u{1b}[32m",
    ] {
        assert!(text.contains(expected), "{text}");
    }
    assert!(!text.contains(['\u{1b}', '\u{202e}']), "{text:?}");
    let rec = RulesRec {
        state: "current".into(),
        fetch: "ok".into(),
        path: Some("/tmp/sub\u{202e}".into()),
        submodule: true,
        requested: true,
        action: "updated".into(),
        ..Default::default()
    };
    let text = render_human(&rec);
    assert!(text.contains("sub\\u{202e} has a new commit"), "{text}");
    assert!(!text.contains('\u{202e}'), "{text:?}");
}

#[test]
fn status_agent_rules_last_fetch_reports_the_fetch_time() {
    use std::time::{Duration, SystemTime, UNIX_EPOCH};
    let r = setup();
    let root = r.fx.path.parent().unwrap().to_path_buf();
    std::fs::rename(&r.fx.path, root.join(".agents")).unwrap();
    gix::init(&root).unwrap();
    let fetch = std::fs::File::create(root.join(".agents/.git/FETCH_HEAD")).unwrap();
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
        - 3600;
    fetch
        .set_times(
            std::fs::FileTimes::new().set_modified(UNIX_EPOCH + Duration::from_secs(seconds)),
        )
        .unwrap();
    let o = stw(&[
        "status",
        "--root",
        root.to_str().unwrap(),
        "--offline",
        "--json",
    ]);
    assert_eq!(o.status.code(), Some(0));
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    let actual = &v["data"]["agent_rules"]["last_fetch"];
    let acceptable = (seconds..=seconds + 1)
        .map(|s| serde_json::to_value(stw_model::Time::from_seconds(s as i64).unwrap()).unwrap())
        .collect::<Vec<_>>();
    assert!(
        acceptable.contains(actual),
        "{actual}, expected {acceptable:?}"
    );
}
