//! Every source, bare remote and checkout is private to one fixture outside the workspace.
use super::sync_flags::World;
use crate::common::FixtureCommand as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

struct Fixture {
    w: World,
    local: PathBuf,
    old: String,
    tip: String,
}
impl Fixture {
    fn new() -> Self {
        let w = World::new();
        assert!(!w.base.starts_with(env!("CARGO_MANIFEST_DIR")));
        let seed = w.p("seed");
        std::fs::create_dir(&seed).unwrap();
        w.git(&seed, &["init", "-b", "main"]);
        let old = w.commit(&seed, "file", "before\n");
        w.git(&w.base, &["clone", "-q", "--bare", "seed", "origin.git"]);
        w.git(&w.base, &["clone", "-q", "origin.git", "local"]);
        let local = w.p("local");
        let tip = w.commit(&seed, "file", "after\n");
        w.git(
            &seed,
            &[
                "push",
                "-q",
                w.p("origin.git").to_str().unwrap(),
                "HEAD:main",
            ],
        );
        Self { w, local, old, tip }
    }
    fn invoke(&self, dir: &Path, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_stw"))
            .fixture_env_clear()
            .env("STW_ACTOR", "stream-test")
            .env("HOME", &self.w.home)
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CEILING_DIRECTORIES", &self.w.base)
            .current_dir(dir)
            .args(args)
            .output()
            .unwrap()
    }
    fn pull(&self, args: &[&str], ok: bool) -> String {
        let out = self.invoke(&self.local, &[&["pull"][..], args].concat());
        assert_eq!(out.status.success(), ok, "{out:?}");
        let msg = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(msg.contains("pull"), "{msg}");
        msg
    }
    fn head(&self) -> String {
        self.w.git(&self.local, &["rev-parse", "HEAD"])
    }
}

#[test]
fn present_unedited_skip_worktree_file_gets_new_bytes_and_stays_skipped() {
    let f = Fixture::new();
    f.w.git(&f.local, &["update-index", "--skip-worktree", "file"]);
    f.pull(&[], true);
    assert_eq!(f.head(), f.tip);
    assert_eq!(
        std::fs::read_to_string(f.local.join("file")).unwrap(),
        "after\n"
    );
    assert_eq!(f.w.git(&f.local, &["ls-files", "-v", "file"]), "S file");
}

#[test]
fn dry_run_sees_the_remote_without_writing_a_tracking_ref_or_index() {
    let f = Fixture::new();
    let index = std::fs::read(f.local.join(".git/index")).unwrap();
    let msg = f.pull(&["--dry-run"], true);
    assert!(msg.contains(&f.tip[..8]), "{msg}");
    assert_eq!(f.head(), f.old);
    assert_eq!(f.w.git(&f.local, &["rev-parse", "origin/main"]), f.old);
    assert_eq!(std::fs::read(f.local.join(".git/index")).unwrap(), index);
    assert!(!f.local.join(".git/FETCH_HEAD").exists());
}

#[test]
fn a_diverged_branch_is_reported_without_rebase_or_reset() {
    let f = Fixture::new();
    let fork = f.w.commit(&f.local, "mine", "local");
    assert!(f.pull(&[], false).contains("diverged"));
    assert_eq!(f.head(), fork);
    assert_eq!(f.w.git(&f.local, &["status", "--porcelain"]), "");
}

#[test]
fn an_active_checkout_is_untouched_even_when_its_head_is_attached() {
    let f = Fixture::new();
    std::fs::write(f.local.join(".git/stw-task-binding"), "active").unwrap();
    let refs = f.w.git(&f.local, &["show-ref"]);
    assert!(f.pull(&[], false).contains("Task"));
    assert_eq!(f.w.git(&f.local, &["show-ref"]), refs);
    assert_eq!(f.head(), f.old);
    assert!(!f.local.join(".git/FETCH_HEAD").exists());
}

#[test]
fn dirty_hidden_content_is_not_overwritten() {
    let f = Fixture::new();
    f.w.git(&f.local, &["update-index", "--skip-worktree", "file"]);
    std::fs::write(f.local.join("file"), "mine").unwrap();
    assert!(f.pull(&[], false).contains("skip-worktree"));
    assert_eq!(f.head(), f.old);
    assert_eq!(
        std::fs::read_to_string(f.local.join("file")).unwrap(),
        "mine"
    );
}

#[test]
fn current_repository_only_and_non_origin_upstream() {
    let f = Fixture::new();
    f.w.git(&f.local, &["remote", "rename", "origin", "authority"]);
    f.w.git(&f.local, &["remote", "add", "origin", "../missing.git"]);
    let subdir = f.local.join("subdir");
    std::fs::create_dir(&subdir).unwrap();
    let out = f.invoke(&subdir, &["pull"]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(f.head(), f.tip);
    assert_eq!(f.w.git(&f.local, &["rev-parse", "authority/main"]), f.tip);
}

#[test]
fn recursive_visits_nested_pins_and_branches_after_a_parent_failure() {
    let f = Fixture::new();
    for child in ["branch", "pin", "missing"] {
        f.w.git(
            &f.local,
            &["submodule", "add", "-q", "../origin.git", child],
        );
    }
    let branch = f.local.join("branch");
    let pin = f.local.join("pin");
    let nested = pin.join("nested");
    f.w.git(&branch, &["reset", "--keep", &f.old]);
    f.w.git(&pin, &["submodule", "add", "-q", "../origin.git", "nested"]);
    f.w.commit(&pin, "root", "submodule");
    f.w.git(&f.local, &["add", "pin"]);
    f.w.commit(&f.local, "super", "super");
    f.w.git(&pin, &["checkout", "--detach", "HEAD"]);
    f.w.git(&nested, &["checkout", "--detach", &f.old]);
    f.w.git(&f.local, &["submodule", "deinit", "-f", "missing"]);
    let index = f.w.git(&f.local, &["ls-files", "--stage"]);
    f.w.git(&f.local, &["fetch", "-q", "origin"]);
    let plan = f.pull(&["--recursive", "--dry-run"], false);
    assert!(
        plan.contains("pin/nested") && plan.contains("branch") && plan.contains("missing"),
        "{plan}"
    );
    for dir in [&branch, &nested] {
        assert_eq!(f.w.git(dir, &["rev-parse", "HEAD"]), f.old);
    }
    let report = f.pull(&["--recursive"], false);
    assert!(
        report.contains("diverged") && report.contains("pin/nested") && report.contains("missing"),
        "{report}"
    );
    for dir in [&branch, &nested] {
        assert_eq!(f.w.git(dir, &["rev-parse", "HEAD"]), f.tip);
    }
    assert_eq!(
        f.w.git(&branch, &["symbolic-ref", "--short", "HEAD"]),
        "main"
    );
    assert!(!f.local.join("missing/.git").exists());
    assert_eq!(f.w.git(&f.local, &["ls-files", "--stage"]), index);
}

#[test]
fn regression_recursive_pull_does_not_visit_a_protected_tasks_child() {
    let f = Fixture::new();
    f.w.git(
        &f.local,
        &["submodule", "add", "-q", "../origin.git", "protected"],
    );
    let protected = f.local.join("protected");
    f.w.git(
        &protected,
        &["submodule", "add", "-q", "../origin.git", "nested"],
    );
    f.w.commit(&protected, "record", "nested submodule");
    f.w.git(&f.local, &["add", "protected"]);
    f.w.commit(&f.local, "super", "record child");
    let nested = protected.join("nested");
    f.w.git(&nested, &["checkout", "--detach", &f.old]);
    let admin = f.w.git(&protected, &["rev-parse", "--absolute-git-dir"]);
    std::fs::write(PathBuf::from(admin).join("stw-task-binding"), b"active").unwrap();
    let before_head = f.w.git(&nested, &["rev-parse", "HEAD"]);
    let before_refs = f.w.git(&nested, &["show-ref"]);
    let out = f.pull(&["--recursive"], false);
    assert!(out.contains("active Task checkout is protected"), "{out}");
    assert!(!out.contains("protected/nested"), "{out}");
    assert_eq!(f.w.git(&nested, &["rev-parse", "HEAD"]), before_head);
    assert_eq!(f.w.git(&nested, &["show-ref"]), before_refs);
}

#[test]
fn the_stream_updates_beside_a_real_claim_without_moving_the_task() {
    let f = Fixture::new();
    let w = &f.w;
    let register = |args: &[&str]| {
        let mut cmd = f.invoke(&f.local, args);
        assert!(cmd.status.success(), "{cmd:?}");
        String::from_utf8(std::mem::take(&mut cmd.stdout)).unwrap()
    };
    w.git(&f.local, &["config", "user.name", "Example"]);
    w.git(&f.local, &["config", "user.email", "example@example.test"]);
    register(&["init"]);
    let created: serde_json::Value = serde_json::from_str(&register(&[
        "task",
        "create",
        "protected",
        "--start",
        "--json",
    ]))
    .unwrap();
    let task = Path::new(created["worktree"].as_str().unwrap());
    std::fs::write(task.join("artifact"), "own").unwrap();
    let metadata = w.git(&f.local, &["rev-parse", "refs/stw/v2/state"]);
    let before = w.git(task, &["rev-parse", "HEAD"]);
    let task_refs = w.git(task, &["show-ref"]);
    let denied = f.invoke(task, &["pull", "--recursive"]);
    assert!(!denied.status.success(), "{denied:?}");
    assert!(
        String::from_utf8_lossy(&denied.stdout).contains("Task"),
        "{denied:?}"
    );
    assert_eq!(w.git(task, &["show-ref"]), task_refs);
    f.pull(&[], true);
    assert_eq!(f.head(), f.tip);
    assert_eq!(w.git(task, &["rev-parse", "HEAD"]), before);
    assert_eq!(w.git(task, &["rev-parse", "refs/stw/v2/state"]), metadata);
    assert_eq!(
        std::fs::read_to_string(task.join("artifact")).unwrap(),
        "own"
    );
}

#[test]
fn current_checkout_can_neither_update_an_unregistered_line_nor_follow_a_local_alias() {
    let f = Fixture::new();
    let w = &f.w;
    w.git(&f.local, &["config", "user.name", "Example"]);
    w.git(&f.local, &["config", "user.email", "example@example.test"]);
    assert!(f.invoke(&f.local, &["init"]).status.success());
    w.git(&f.local, &["checkout", "-b", "topic", "origin/main"]);
    assert!(f.pull(&[], false).contains("registered Stream"));
    assert_eq!(f.head(), f.old);
    assert!(!f.local.join(".git/FETCH_HEAD").exists());
}

#[test]
fn pulling_from_inside_a_detached_submodule_reads_its_parent_without_advancing_it() {
    let f = Fixture::new();
    f.w.git(
        &f.local,
        &["submodule", "add", "-q", "../origin.git", "module"],
    );
    f.w.commit(&f.local, "super", "record");
    let parent = f.head();
    let module = f.local.join("module");
    f.w.git(&module, &["checkout", "--detach", &f.old]);
    let result = f.invoke(&module, &["pull"]);
    assert!(result.status.success(), "{result:?}");
    assert_eq!(f.w.git(&module, &["rev-parse", "HEAD"]), f.tip);
    assert_eq!(f.head(), parent);
    assert_eq!(f.w.git(&f.local, &["status", "--porcelain"]), "");
}

#[test]
fn a_new_pin_can_be_fetched_without_initializing_any_other_gitlink() {
    let f = Fixture::new();
    f.w.git(
        &f.local,
        &["submodule", "add", "-q", "../origin.git", "module"],
    );
    let module = f.local.join("module");
    f.w.git(&module, &["checkout", "--detach", &f.tip]);
    let source = f.w.p("seed");
    let next = f.w.commit(&source, "later", "later");
    f.w.git(
        &source,
        &[
            "push",
            "-q",
            f.w.p("origin.git").to_str().unwrap(),
            "HEAD:main",
        ],
    );
    f.w.git(
        &f.local,
        &[
            "update-index",
            "--cacheinfo",
            &format!("160000,{next},module"),
        ],
    );
    f.w.commit(&f.local, "super", "record");
    let parent = f.head();
    let before = f.w.git(&f.local, &["ls-files", "--stage"]);
    let out = f.invoke(&module, &["pull", "--dry-run"]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(f.w.git(&module, &["rev-parse", "HEAD"]), f.tip);
    let out = f.invoke(&module, &["pull"]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(f.w.git(&module, &["rev-parse", "HEAD"]), next);
    assert_eq!(f.head(), parent);
    assert_eq!(f.w.git(&f.local, &["ls-files", "--stage"]), before);
}

#[test]
fn invalid_options_cannot_start_an_update() {
    let f = Fixture::new();
    for flag in [
        "--rebase",
        "--autostash",
        "--plan",
        "--submodules",
        "--rules",
        "restore",
    ] {
        let out = f.invoke(&f.local, &["pull", flag]);
        assert_eq!(out.status.code(), Some(2), "{out:?}");
        assert_eq!(f.head(), f.old);
    }
}

mod safety;
