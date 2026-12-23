//! Local Git graph parity and timing fixtures.
use gix::ObjectId;
use stw::repo::is_ancestor;

fn commit(repo: &gix::Repository, parent: Option<ObjectId>, time: i64, message: &str) -> ObjectId {
    let who = gix::actor::Signature {
        name: "T".into(),
        email: "t@example.com".into(),
        time: gix::date::Time::new(time, 0),
    };
    repo.write_object(&gix::objs::Commit {
        tree: repo.empty_tree().id,
        parents: parent.into_iter().collect(),
        author: who.clone(),
        committer: who,
        encoding: None,
        message: message.into(),
        extra_headers: Vec::new(),
    })
    .unwrap()
    .detach()
}

#[test]
fn ancestry_prunes_only_a_path_that_cannot_reach_the_candidate() {
    let dir = tempfile::tempdir().unwrap();
    let repo = gix::init(dir.path()).unwrap();
    let root = commit(&repo, None, 1_700_000_000, "root");
    let a = commit(&repo, Some(root), 1_500_000_000, "candidate");
    let who = gix::actor::Signature {
        name: "T".into(),
        email: "t@example.com".into(),
        time: gix::date::Time::new(1_600_000_000, 0),
    };
    let merged = repo
        .write_object(&gix::objs::Commit {
            tree: repo.empty_tree().id,
            parents: [root, a].into_iter().collect(),
            author: who.clone(),
            committer: who,
            encoding: None,
            message: "merge".into(),
            extra_headers: Vec::new(),
        })
        .unwrap()
        .detach();
    assert!(is_ancestor(&repo, a, merged).unwrap());
    assert!(!is_ancestor(&repo, merged, a).unwrap());
}

#[test]
#[ignore = "extended native Git parity and timing fixture"]
fn ancestry_extended_graph_parity_and_timing() {
    let dir = tempfile::tempdir().unwrap();
    let repo = gix::init(dir.path()).unwrap();
    let mut seed = 0x1234_5678_u64;
    let mut next = || {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        (seed >> 32) as usize
    };
    let mut nodes = Vec::new();
    for n in 0..120 {
        let parents: Vec<ObjectId> = if n < 4 {
            vec![]
        } else {
            let a = nodes[next() % n];
            let b = nodes[next() % n];
            if n % 3 == 0 && a != b {
                vec![a, b]
            } else {
                vec![a]
            }
        };
        let who = gix::actor::Signature {
            name: "T".into(),
            email: "t@example.com".into(),
            time: gix::date::Time::new(1_500_000_000 + (next() % 200_000_000) as i64, 0),
        };
        nodes.push(
            repo.write_object(&gix::objs::Commit {
                tree: repo.empty_tree().id,
                parents: parents.into_iter().collect(),
                author: who.clone(),
                committer: who,
                encoding: None,
                message: format!("node {n}").into(),
                extra_headers: Vec::new(),
            })
            .unwrap()
            .detach(),
        );
    }
    for _ in 0..1440 {
        let (a, b) = (nodes[next() % nodes.len()], nodes[next() % nodes.len()]);
        let code = std::process::Command::new("git")
            .current_dir(dir.path())
            .args([
                "merge-base",
                "--is-ancestor",
                &a.to_string(),
                &b.to_string(),
            ])
            .status()
            .unwrap()
            .code();
        assert!(matches!(code, Some(0 | 1)));
        assert_eq!(is_ancestor(&repo, a, b).unwrap(), code == Some(0));
    }
    let mut tip = commit(&repo, None, 1_700_000_000, "long base");
    for n in 0..20_000 {
        tip = commit(&repo, Some(tip), 1_700_000_001 + n, "history");
    }
    let changes: Vec<_> = (0..12)
        .map(|n| commit(&repo, Some(tip), 1_700_030_000, &format!("change {n}")))
        .collect();
    let branches: Vec<_> = (0..5)
        .map(|n| commit(&repo, Some(tip), 1_700_030_001, &format!("branch {n}")))
        .collect();
    let start = std::time::Instant::now();
    for change in changes {
        for branch in &branches {
            assert!(!is_ancestor(&repo, change, *branch).unwrap());
            assert!(!is_ancestor(&repo, *branch, change).unwrap());
        }
    }
    let ahead = commit(&repo, Some(tip), 1_700_030_002, "ahead 1");
    let ahead = commit(&repo, Some(ahead), 1_700_030_003, "ahead 2");
    let ahead = commit(&repo, Some(ahead), 1_700_030_004, "ahead 3");
    for _ in 0..12 {
        assert!(!is_ancestor(&repo, ahead, tip).unwrap());
        assert!(is_ancestor(&repo, tip, ahead).unwrap());
    }
    eprintln!(
        "20k commits / 12 changes / 5 branches / 144 queries: {:?}",
        start.elapsed()
    );
}

#[test]
fn ancestry_agrees_with_git_when_descendants_have_older_dates() {
    let dir = tempfile::tempdir().unwrap();
    let repo = gix::init(dir.path()).unwrap();
    let base = commit(&repo, None, 1_700_000_000, "base");
    let sibling = commit(&repo, Some(base), 1_700_000_001, "sibling");
    let mut tip = base;
    for n in 0..300 {
        tip = commit(&repo, Some(tip), 1_500_000_000 + n, "descendant");
    }
    for (a, b, expected) in [
        (base, tip, true),
        (tip, base, false),
        (sibling, tip, false),
        (tip, tip, true),
    ] {
        let git = std::process::Command::new("git")
            .current_dir(dir.path())
            .args([
                "merge-base",
                "--is-ancestor",
                &a.to_string(),
                &b.to_string(),
            ])
            .status()
            .unwrap();
        assert_eq!(git.code(), Some(if expected { 0 } else { 1 }));
        assert_eq!(
            is_ancestor(&repo, a, b).unwrap(),
            expected,
            "{a} ancestor of {b}"
        );
    }
}

#[test]
fn ancestry_respects_a_shallow_boundary_even_with_parent_objects_present() {
    let dir = tempfile::tempdir().unwrap();
    let repo = gix::init(dir.path()).unwrap();
    let root = commit(&repo, None, 1, "root");
    let tip = commit(&repo, Some(root), 2, "tip");
    assert!(is_ancestor(&repo, root, tip).unwrap());
    std::fs::write(repo.git_dir().join("shallow"), format!("{tip}\n")).unwrap();
    let shallow = gix::open(dir.path()).unwrap();
    assert!(shallow.has_object(root));
    assert!(!is_ancestor(&shallow, root, tip).unwrap());
}

#[test]
fn ancestry_respects_changed_parent_history_after_reopening() {
    let dir = tempfile::tempdir().unwrap();
    let repo = gix::init(dir.path()).unwrap();
    let first = commit(&repo, None, 1, "first root");
    let second = commit(&repo, None, 2, "second root");
    let tip = commit(&repo, Some(first), 3, "tip");
    let changed = commit(&repo, Some(second), 4, "changed tip");
    assert!(is_ancestor(&repo, first, tip).unwrap());
    let status = std::process::Command::new("git")
        .current_dir(dir.path())
        .args(["replace", &tip.to_string(), &changed.to_string()])
        .status()
        .unwrap();
    assert!(status.success());
    let reopened = gix::open(dir.path()).unwrap();
    for (root, expected) in [(first, false), (second, true)] {
        let code = std::process::Command::new("git")
            .current_dir(dir.path())
            .args([
                "merge-base",
                "--is-ancestor",
                &root.to_string(),
                &tip.to_string(),
            ])
            .status()
            .unwrap()
            .code();
        assert_eq!(code, Some(if expected { 0 } else { 1 }));
        assert_eq!(is_ancestor(&reopened, root, tip).unwrap(), expected);
    }
}
