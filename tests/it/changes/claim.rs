use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use serde_json::Value;

use super::change::{fixture, git, start};

fn claim(repo: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(repo)
        .env_remove("STW_AGENT")
        .env_remove("STW_MODEL")
        .args(["claim", "--json"])
        .args(args)
        .output()
        .unwrap()
}

fn run(repo: &Path, args: &[&str], code: i32) -> Value {
    let output = claim(repo, args);
    assert_eq!(output.status.code(), Some(code), "{args:?} {output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn human_claim_blocks_steals_are_leased_and_release_respects_owner() {
    let fx = fixture();
    let head = git(&fx.path, &["rev-parse", "HEAD"]);
    let created = run(&fx.path, &["--as", "human", "--task", "working"], 0);
    assert_eq!(created["claim"]["agent"], "human");
    assert_eq!(created["claim"]["actor"], "human");
    assert_eq!(created["claim"]["head_at_claim"], head);
    let name = "refs/stw/claim/branches/main";
    let recorded = git(&fx.path, &["cat-file", "blob", name]);
    let record: Value = serde_json::from_str(&recorded).unwrap();
    assert_eq!(record["v"], 1);
    assert!(record.get("actor").is_none());
    assert_eq!(record["subject"], "branch:main");
    assert_eq!(record["previous"], Value::Null);

    let refused = run(&fx.path, &["--as", "other", "--check", "main"], 2);
    assert_eq!(refused["error"]["code"], "claimed-by-other");
    let forced = run(
        &fx.path,
        &["--as", "other", "--check", "main", "--force"],
        0,
    );
    assert_eq!(forced["override"], true);
    assert_eq!(forced["claim"]["actor"], "human");
    assert_eq!(git(&fx.path, &["cat-file", "blob", name]), recorded);
    let won = run(&fx.path, &["--as", "other", "--steal", "main"], 0);
    assert_eq!(won["claim"]["previous"]["agent"], "human");
    assert_eq!(won["claim"]["previous"]["actor"], "human");
    assert_eq!(
        run(&fx.path, &["--as", "human", "--release", "main"], 2)["error"]["code"],
        "claimed-by-other"
    );
    assert_eq!(
        run(&fx.path, &["--as", "other", "--release", "main"], 0)["released"],
        true
    );
    assert_eq!(
        run(&fx.path, &["--list"], 0)["claims"],
        serde_json::json!([])
    );
    assert_eq!(git(&fx.path, &["rev-parse", "HEAD"]), head);
}

#[test]
fn detached_change_and_base_branch_are_independently_claimed() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    let own = run(&ws, &["--as", "change-agent"], 0);
    assert_eq!(own["claim"]["subject"], format!("change:{id}"));
    let branch = run(&fx.path, &["--as", "branch-agent", "main"], 0);
    assert_eq!(branch["claim"]["subject"], "branch:main");
    assert_eq!(
        run(&fx.path, &["--as", "branch-agent", "--check", &id], 2)["error"]["code"],
        "claimed-by-other"
    );
    let marker_path = git(
        &ws,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "owner-agent",
        ],
    );
    let marker = fs::read_to_string(marker_path).unwrap();
    assert!(marker.contains(&format!("claim-ref=refs/stw/claim/changes/{id}\n")));
    assert!(marker.contains("author=change-agent\n"));
}

#[test]
fn legacy_owner_marker_is_preserved_and_protects_the_worktree() {
    let fx = fixture();
    let marker = fx.path.join(".git/owner-agent");
    fs::write(&marker, "task=separate work\nauthor=other-agent\n").unwrap();
    assert_eq!(
        run(&fx.path, &["--as", "current-agent", "main"], 2)["error"]["code"],
        "claimed-by-other"
    );
    assert_eq!(
        fs::read_to_string(marker).unwrap(),
        "task=separate work\nauthor=other-agent\n"
    );
    assert_eq!(
        run(&fx.path, &["--as", "current-agent", "--check", "main"], 2)["error"]["code"],
        "claimed-by-other"
    );
}

#[test]
fn only_one_of_eight_competing_agents_claims_a_branch() {
    let fx = fixture();
    let calls = std::thread::scope(|scope| {
        let path = &fx.path;
        (0..8)
            .map(|id| scope.spawn(move || claim(path, &["--as", &format!("agent-{id}"), "main"])))
            .collect::<Vec<_>>()
            .into_iter()
            .map(|call| call.join().unwrap())
            .collect::<Vec<_>>()
    });
    let successes = calls.iter().filter(|call| call.status.success()).count();
    assert_eq!(successes, 1, "{calls:?}");
    for call in &calls {
        if call.status.success() {
            continue;
        }
        let doc: Value = serde_json::from_slice(&call.stdout).unwrap();
        assert_eq!(doc["error"]["code"], "claimed-by-other", "{doc}");
        let writes = doc["writes"].as_array().unwrap();
        if writes.is_empty() {
            assert_eq!(call.status.code(), Some(2), "{doc}");
        } else {
            assert_eq!(writes, &vec![serde_json::json!("objects")], "{doc}");
            assert_eq!(call.status.code(), Some(1), "{doc}");
        }
    }
}

fn put_claim(repo: &Path, name: &str, value: &Value) {
    let path = repo.join(".git/claim-fixture.json");
    fs::write(&path, serde_json::to_vec(value).unwrap()).unwrap();
    let oid = git(repo, &["hash-object", "-w", "--", path.to_str().unwrap()]);
    git(repo, &["update-ref", name, &oid]);
}

#[test]
fn reads_moonbit_records_and_rejects_oversized_valid_json() {
    let fx = fixture();
    let head = git(&fx.path, &["rev-parse", "HEAD"]);
    let record = serde_json::json!({
        "v":1, "subject":"branch:main", "branch":"main", "agent":"moon-agent",
        "session":"", "task":"MoonBit task", "ref":"P1", "created":"2025-01-01T00:00:00Z",
        "epoch":"1735689600", "head_at_claim":head, "previous":null,
    });
    let key = "refs/stw/claim/branches/main";
    put_claim(&fx.path, key, &record);
    let list = run(&fx.path, &["--list"], 0);
    assert_eq!(list["claims"][0]["agent"], "moon-agent");
    assert_eq!(list["claims"][0]["actor"], "moon-agent");
    assert_eq!(list["claims"][0]["stale"], true);

    let mut oversized = record;
    oversized["extension"] = Value::String("x".repeat(17_000));
    put_claim(&fx.path, key, &oversized);
    assert_eq!(
        run(&fx.path, &["--check"], 3)["error"]["code"],
        "incomplete"
    );
}

#[test]
fn a_released_spike_marker_does_not_block_the_next_agent() {
    let fx = fixture();
    git(&fx.path, &["branch", "topic/reviewer"]);
    git(&fx.path, &["switch", "topic/reviewer"]);
    run(&fx.path, &["--as", "first"], 0);
    run(
        &fx.path,
        &["--as", "first", "--release", "topic/reviewer"],
        0,
    );
    let allowed = run(
        &fx.path,
        &["--as", "second", "--check", "topic/reviewer"],
        0,
    );
    assert_eq!(allowed["allowed"], true);
    assert_eq!(allowed["override"], false);
}

#[test]
fn marker_symlinks_are_never_followed_or_overwritten() {
    let fx = fixture();
    let sentinel = fx.path.join("outside-owner-marker");
    fs::write(&sentinel, "author=foreign\n").unwrap();
    let marker = fx.path.join(".git/owner-agent");
    std::os::unix::fs::symlink(&sentinel, &marker).unwrap();
    assert_eq!(
        run(&fx.path, &["--as", "first", "main"], 3)["error"]["code"],
        "incomplete"
    );
    assert_eq!(fs::read_to_string(sentinel).unwrap(), "author=foreign\n");
    assert_eq!(
        run(&fx.path, &["--as", "first", "--check", "main"], 3)["error"]["code"],
        "incomplete"
    );
}

#[test]
fn branch_claim_from_another_checkout_marks_only_the_named_worktree() {
    let fx = fixture();
    let linked = fx.path.join("linked-claim");
    git(
        &fx.path,
        &[
            "worktree",
            "add",
            "-qb",
            "topic/review",
            linked.to_str().unwrap(),
        ],
    );
    run(&fx.path, &["--as", "reviewer", "topic/review"], 0);
    let path = git(
        &linked,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "owner-agent",
        ],
    );
    assert!(fs::read_to_string(path)
        .unwrap()
        .contains("author=reviewer\n"));
    assert!(!fx.path.join(".git/owner-agent").exists());
}

#[test]
fn model_is_optional_display_metadata_with_explicit_precedence() {
    let fx = fixture();
    let with_env = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_stw"))
            .current_dir(&fx.path)
            .env("STW_MODEL", "environment model")
            .args(["claim", "--json"])
            .args(args)
            .output()
            .unwrap()
    };
    let env = with_env(&["--as", "terra-1"]);
    assert!(env.status.success());
    let json: Value = serde_json::from_slice(&env.stdout).unwrap();
    assert_eq!(json["claim"]["model"], "environment model");

    let new = with_env(&[
        "--as",
        "sol-1",
        "--model",
        "explicit model",
        "--steal",
        "main",
    ]);
    assert!(new.status.success());
    let json: Value = serde_json::from_slice(&new.stdout).unwrap();
    assert_eq!(json["claim"]["model"], "explicit model");
    assert_eq!(json["claim"]["previous"]["agent"], "terra-1");
    assert!(json["claim"]["previous"].get("model").is_none());
    let recorded = git(
        &fx.path,
        &["cat-file", "blob", "refs/stw/claim/branches/main"],
    );
    assert_eq!(
        serde_json::from_str::<Value>(&recorded).unwrap()["model"],
        "explicit model"
    );

    let allowed = run(
        &fx.path,
        &["--as", "sol-1", "--model", "different", "--check"],
        0,
    );
    assert_eq!(allowed["claim"]["model"], "explicit model");
    let refused = run(
        &fx.path,
        &["--as", "terra-1", "--model", "explicit model", "--check"],
        2,
    );
    assert_eq!(refused["error"]["code"], "claimed-by-other");
    let invalid = run(
        &fx.path,
        &["--as", "sol-1", "--model", "bad\nlabel", "--check"],
        2,
    );
    assert_eq!(invalid["error"]["code"], "invalid-model");
    let too_long = "x".repeat(81);
    assert_eq!(
        run(
            &fx.path,
            &["--as", "sol-1", "--model", &too_long, "--check"],
            2
        )["error"]["code"],
        "invalid-model"
    );
    assert_eq!(
        git(
            &fx.path,
            &["cat-file", "blob", "refs/stw/claim/branches/main"]
        ),
        recorded
    );
}

#[test]
fn claim_outwaits_a_transient_ref_lock() {
    let fx = fixture();
    run(&fx.path, &["--as", "human"], 0);
    let lock = fx.path.join(".git/refs/stw/claim/branches/main.lock");
    fs::write(&lock, "").unwrap();
    std::thread::scope(|scope| {
        const ARGS: &[&str] = &["--as", "human", "--steal", "--task", "renewed", "main"];
        let writer = scope.spawn(|| claim(&fx.path, ARGS));
        std::thread::sleep(std::time::Duration::from_millis(950));
        fs::remove_file(lock).unwrap();
        let result = writer.join().unwrap();
        assert!(result.status.success(), "{result:?}");
    });
    let record = git(
        &fx.path,
        &["cat-file", "blob", "refs/stw/claim/branches/main"],
    );
    assert_eq!(
        serde_json::from_str::<Value>(&record).unwrap()["task"],
        "renewed"
    );
}

#[test]
fn release_survives_a_packed_lock_without_a_pack() {
    let fx = fixture();
    run(&fx.path, &["--as", "human"], 0);
    assert!(!fx.path.join(".git/packed-refs").exists());
    let lock = fx.path.join(".git/packed-refs.lock");
    fs::write(&lock, "").unwrap();
    std::thread::scope(|scope| {
        let writer = scope.spawn(|| claim(&fx.path, &["--as", "human", "--release", "main"]));
        std::thread::sleep(std::time::Duration::from_millis(200));
        fs::remove_file(lock).unwrap();
        let result = writer.join().unwrap();
        assert!(result.status.success(), "{result:?}");
    });
    assert!(!fx.path.join(".git/refs/stw/claim/branches/main").exists());
}

#[test]
fn release_keeps_a_replacement_claim_while_waiting() {
    let fx = fixture();
    run(&fx.path, &["--as", "human"], 0);
    let path = fx.path.join(".git/refs/stw/claim/branches/main");
    let original = fs::read(&path).unwrap();
    run(&fx.path, &["--as", "other", "--steal", "main"], 0);
    let replacement = fs::read(&path).unwrap();
    fs::write(&path, original).unwrap();
    let lock = path.with_extension("lock");
    fs::write(&lock, &replacement).unwrap();
    std::thread::scope(|scope| {
        let writer = scope.spawn(|| claim(&fx.path, &["--as", "human", "--release", "main"]));
        std::thread::sleep(std::time::Duration::from_millis(700));
        fs::rename(lock, &path).unwrap();
        let result = writer.join().unwrap();
        let doc = serde_json::from_slice::<Value>(&result.stdout).unwrap();
        assert_eq!(doc["error"]["code"], "moved-since", "{result:?}");
    });
    assert_eq!(fs::read(path).unwrap(), replacement);
}

#[test]
fn abandon_survives_a_packed_lock_without_a_pack() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    assert!(!fx.path.join(".git/packed-refs").exists());
    let lock = fx.path.join(".git/packed-refs.lock");
    fs::write(&lock, "").unwrap();
    std::thread::scope(|scope| {
        let writer = scope.spawn(|| super::change::json(&fx.path, &["abandon", &id], 0));
        std::thread::sleep(std::time::Duration::from_millis(200));
        fs::remove_file(lock).unwrap();
        writer.join().unwrap();
    });
    assert!(!ws.exists());
    assert!(!fx
        .path
        .join(format!(".git/refs/stw/changes/{id}/head"))
        .exists());
    assert!(!git(
        &fx.path,
        &["for-each-ref", &format!("refs/stw/recovery/{id}")]
    )
    .is_empty());
}
