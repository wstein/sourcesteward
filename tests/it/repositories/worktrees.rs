use crate::common::*;
use stw::repo::worktrees;

fn fixture() -> Fx {
    let fx = Fx::new();
    let c0 = fx.commit(None, &[("a.txt", Some("a\n"))], "c0");
    fx.branch("main", c0);
    fx.set_head("main");
    fx.checkout_head();
    for b in ["live", "gone", "locked-gone", "plain"] {
        fx.branch(b, c0);
    }
    fx
}

#[test]
fn live_worktree_protects_its_branch_and_main_checkout_counts() {
    let fx = fixture();
    let dir = add_worktree(&fx, "live", "live", true, false);
    let w = worktrees::scan(&fx.repo()).unwrap();
    assert_eq!(w.branch_dir("live"), Some(&dir));
    assert!(w.branch_dir("main").is_some(), "main checkout is in use");
    assert!(w.branch_dir("plain").is_none());
    assert!(w.stale.is_empty());
}

#[test]
fn missing_directory_protects_nothing_and_is_a_stale_registration() {
    let fx = fixture();
    let dir = add_worktree(&fx, "gone", "gone", false, false);
    let w = worktrees::scan(&fx.repo()).unwrap();
    assert!(
        w.branch_dir("gone").is_none(),
        "a missing directory must not protect the branch"
    );
    assert_eq!(w.stale.len(), 1);
    assert_eq!(w.stale[0].id, "gone");
    assert_eq!(w.stale[0].path, dir);
    assert!(!w.stale[0].locked);
}

#[test]
fn locked_registration_with_missing_directory_is_reported_as_locked() {
    let fx = fixture();
    add_worktree(&fx, "locked-gone", "locked-gone", false, true);
    let w = worktrees::scan(&fx.repo()).unwrap();
    assert!(w.branch_dir("locked-gone").is_none());
    assert_eq!(w.stale.len(), 1);
    assert!(w.stale[0].locked);
    assert_eq!(w.stale[0].lock_reason.as_deref(), Some("test lock"));
}

#[test]
fn registration_without_gitdir_file_is_ignored_like_git_does() {
    let fx = fixture();
    let reg = fx.path.join(".git/worktrees/broken");
    std::fs::create_dir_all(&reg).unwrap();
    std::fs::write(reg.join("HEAD"), "ref: refs/heads/plain\n").unwrap();
    let w = worktrees::scan(&fx.repo()).unwrap();
    assert!(w.stale.is_empty());
    assert!(w.branch_dir("plain").is_none());
}

/// G2: scanning from a linked worktree must still report the branch checked out in the main checkout.
#[test]
fn scan_from_a_linked_root_sees_the_main_checkout() {
    let fx = Fx::new();
    let c0 = fx.commit(None, &[("a.txt", Some("a\n"))], "c0");
    fx.branch("main", c0);
    fx.branch("owner", c0);
    fx.set_head("owner");
    fx.checkout_head();
    let wt = real_worktree(&fx, "linked", "main");
    let w = worktrees::scan(&stw::repo::open(&wt).unwrap()).unwrap();
    assert_eq!(w.branch_dir("owner"), Some(&fx.path), "{w:?}");
    assert_eq!(w.branch_dir("main"), Some(&wt));
    assert_eq!(w.main_dir.as_ref(), Some(&fx.path));
    assert_eq!(w.linked.len(), 1, "the linked root is listed once: {w:?}");
}

fn linked_submodule(relative: &str) -> (Fx, Fx, std::path::PathBuf, std::path::PathBuf) {
    use crate::changes::change::git;

    let inner = fixture();
    let outer = fixture();
    git(
        &outer.path,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            inner.path.to_str().unwrap(),
            relative,
        ],
    );
    let sub = outer.path.join(relative).canonicalize().unwrap();
    let linked = sub.join(".worktrees/linked");
    git(
        &sub,
        &["worktree", "add", "-qb", "linked", linked.to_str().unwrap()],
    );
    (inner, outer, sub, linked)
}

#[test]
fn a_linked_submodule_root_resolves_the_main_worktree() {
    for relative in ["sub", "projects/sub"] {
        let (_inner, _outer, sub, linked) = linked_submodule(relative);
        let repo = stw::repo::open(&linked).unwrap();
        let w = worktrees::scan(&repo).unwrap();
        assert_eq!(w.main_dir.as_ref(), Some(&sub), "{relative}: {w:?}");
        assert_eq!(w.branch_dir("main"), Some(&sub));
        assert_eq!(w.branch_dir("linked"), Some(&linked));
    }
}

#[test]
fn tidy_recognizes_the_worktrees_directory_of_a_submodule() {
    for relative in ["sub", "projects/sub"] {
        let (_inner, _outer, sub, linked) = linked_submodule(relative);
        let repo = stw::repo::open(&linked).unwrap();
        assert!(
            !stw::tidy::outside_worktrees_dir(&repo, &linked),
            "{relative}"
        );
        assert!(stw::tidy::outside_worktrees_dir(&repo, &sub), "{relative}");
    }
}

/// The paths of a linked worktree written through a symbolic link, as a caller below a linked temporary
/// directory has them (macOS: /var -> /private/var): the main checkout is spelled the same way.
#[cfg(unix)]
#[test]
fn a_symlinked_path_keeps_its_spelling_for_the_main_checkout() {
    let fx = Fx::new();
    let c0 = fx.commit(None, &[("a.txt", Some("a\n"))], "c0");
    fx.branch("main", c0);
    fx.branch("owner", c0);
    fx.set_head("owner");
    fx.checkout_head();
    let tmp = tempdir();
    let alias = tmp.path().join("alias");
    std::os::unix::fs::symlink(fx.path.parent().unwrap(), &alias).unwrap();
    let main = alias.join(fx.path.file_name().unwrap());
    let wt = real_worktree(&fx, "linked", "main");
    let via = alias.join(wt.file_name().unwrap());
    respell(&main.join(".git/worktrees/linked"), &via);

    let repo = stw::repo::open(&via).unwrap();
    let w = worktrees::scan(&repo).unwrap();
    assert_eq!(w.main_dir.as_ref(), Some(&main), "{w:?}");
    assert_eq!(w.branch_dir("owner"), Some(&main), "{w:?}");
    assert_eq!(w.branch_dir("main"), Some(&via), "{w:?}");
    assert!(stw::tidy::outside_worktrees_dir(&repo, &main));
}

#[cfg(unix)]
#[test]
fn a_symlinked_path_keeps_its_spelling_for_the_main_checkout_of_a_submodule() {
    for relative in ["sub", "projects/sub"] {
        let (_inner, outer, sub, linked) = linked_submodule(relative);
        let root = outer.path.canonicalize().unwrap();
        let tmp = tempdir();
        let alias = tmp.path().join("alias");
        std::os::unix::fs::symlink(&root, &alias).unwrap();
        let through = |path: &std::path::Path| alias.join(path.strip_prefix(&root).unwrap());
        let (main, via) = (through(&sub), through(&linked));
        let registration = root
            .join(".git/modules")
            .join(relative)
            .join("worktrees/linked");
        respell(&through(&registration), &via);

        let repo = stw::repo::open(&via).unwrap();
        let w = worktrees::scan(&repo).unwrap();
        assert_eq!(w.main_dir.as_ref(), Some(&main), "{relative}: {w:?}");
        assert_eq!(w.branch_dir("main"), Some(&main), "{relative}: {w:?}");
        assert_eq!(w.branch_dir("linked"), Some(&via), "{relative}: {w:?}");
        assert!(!stw::tidy::outside_worktrees_dir(&repo, &via), "{relative}");
        assert!(stw::tidy::outside_worktrees_dir(&repo, &main), "{relative}");
    }
}

/// Write both links between a worktree and its registration in the spelling of the two arguments.
#[cfg(unix)]
fn respell(registration: &std::path::Path, worktree: &std::path::Path) {
    let gitdir = format!("{}\n", worktree.join(".git").display());
    std::fs::write(registration.join("gitdir"), gitdir).unwrap();
    let link = format!("gitdir: {}\n", registration.display());
    std::fs::write(worktree.join(".git"), link).unwrap();
}

#[test]
fn a_non_bare_main_checkout_with_unknown_location_is_not_treated_as_absent() {
    use crate::changes::change::git;

    for own_work in [false, true] {
        let tmp = tempdir();
        let root = tmp.path().canonicalize().unwrap();
        let checkout = root.join("checkout");
        let common = root.join("metadata");
        let linked = root.join("linked");
        std::fs::create_dir(&checkout).unwrap();
        git(
            &checkout,
            &[
                "init",
                "-q",
                "-b",
                "main",
                "--separate-git-dir",
                common.to_str().unwrap(),
            ],
        );
        git(&checkout, &["commit", "-qm", "initial", "--allow-empty"]);
        git(
            &checkout,
            &["worktree", "add", "-qb", "linked", linked.to_str().unwrap()],
        );
        if own_work {
            git(&linked, &["commit", "-qm", "work", "--allow-empty"]);
        }

        let repo = stw::repo::open(&linked).unwrap();
        let scanned = worktrees::scan(&repo);
        assert!(scanned.is_err(), "unknown main checkout: {scanned:?}");
    }
}

#[test]
fn main_checkout_named_in_worktree_config_is_resolved_or_reported_missing() {
    let (_inner, _outer, sub, linked) = linked_submodule("sub");
    let repo = stw::repo::open(&linked).unwrap();
    let common = repo.common_dir().canonicalize().unwrap();
    let config = common.join("config");
    let contents = std::fs::read_to_string(&config).unwrap();
    let without_path = contents
        .lines()
        .filter(|line| !line.trim_start().starts_with("worktree ="))
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(
        &config,
        format!("{without_path}\n[extensions]\n\tworktreeConfig = true\n"),
    )
    .unwrap();
    let private = common.join("config.worktree");
    std::fs::write(
        &private,
        format!("[core]\n\tworktree = {}\n", sub.display()),
    )
    .unwrap();

    let scan = worktrees::scan(&stw::repo::open(&linked).unwrap()).unwrap();
    assert_eq!(scan.main_dir.as_ref(), Some(&sub));
    assert_eq!(scan.branch_dir("main"), Some(&sub));

    std::fs::write(&private, "[core]\n\tworktree = missing-directory\n").unwrap();
    let error = worktrees::scan(&stw::repo::open(&linked).unwrap()).unwrap_err();
    assert!(error.to_string().contains("core.worktree"), "{error}");
    assert!(error.to_string().contains("missing-directory"), "{error}");
}

#[cfg(unix)]
#[test]
fn scanning_a_symbolic_link_head_refuses_an_uncertain_checkout() {
    for linked in [false, true] {
        let fx = fixture();
        let dir = if linked {
            real_worktree(&fx, "linked", "live")
        } else {
            fx.path.clone()
        };
        let repo = stw::repo::open(&dir).unwrap();
        let head = repo.git_dir().join("HEAD");
        let saved = head.with_file_name("HEAD.saved");
        std::fs::rename(&head, &saved).unwrap();
        let branch = if linked { "live" } else { "main" };
        let target = repo
            .common_dir()
            .canonicalize()
            .unwrap()
            .join("refs/heads")
            .join(branch);
        std::os::unix::fs::symlink(&target, &head).unwrap();
        let error = worktrees::scan(&repo).unwrap_err();
        assert!(error.to_string().contains("symbolic link"), "{error}");
    }
}
#[cfg(unix)]
#[test]
fn main_checkout_resolves_parent_after_a_symlink() {
    let (_inner, _outer, sub, linked) = linked_submodule("sub");
    let repo = stw::repo::open(&linked).unwrap();
    let common = repo.common_dir().canonicalize().unwrap();
    let config = common.join("config");
    let actual = common.join("actual");
    let target = actual.join("nested");
    std::fs::create_dir_all(&target).unwrap();
    std::fs::create_dir(common.join("m")).unwrap();
    std::os::unix::fs::symlink(&target, common.join("link")).unwrap();
    std::os::unix::fs::symlink(&sub, actual.join("m")).unwrap();
    let contents = std::fs::read_to_string(&config).unwrap();
    let adjusted = contents
        .lines()
        .map(|line| {
            if line.trim_start().starts_with("worktree =") {
                "    worktree = link/../m"
            } else {
                line
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(&config, format!("{adjusted}\n")).unwrap();
    let scan = worktrees::scan(&stw::repo::open(&linked).unwrap()).unwrap();
    let expected = sub.canonicalize().unwrap();
    assert_eq!(scan.main_dir.as_ref(), Some(&expected));
    assert_eq!(scan.branch_dir("main"), Some(&expected));
}
