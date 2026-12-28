//! A prepared operation and a moved branch survive different undo failures.
use super::undo::{absorb, json, leftover, records, rev, undo};
use crate::absorption::absorb_fx::{wait_bounded, wait_for_file};

#[test]
fn partial_return_distinguishes_the_journal_from_the_branch() {
    for (command, moved) in [("undo", false), ("undo", true), ("redo", true)] {
        let (fx, base) = leftover();
        let original = absorb(&fx, &fx.r);
        let tip = rev(&fx, "HEAD");
        let (target, before, after) = if command == "redo" {
            (
                json(&undo(&fx, &["--json"]))["operation"].clone(),
                tip,
                base,
            )
        } else {
            (original["operation"].clone(), base, tip)
        };
        let go = fx.s.join("go");
        let mut child = fx.stw_spawn_env(
            &fx.r,
            &[command, "--json"],
            &[
                ("STW_UNDO_PAUSE_AT", "before-refs"),
                ("STW_UNDO_PAUSE_FILE", go.to_str().unwrap()),
            ],
        );
        wait_for_file(&fx.s.join("go.reached"), &mut child, "prepared undo");
        let journal = records(&fx);
        let id = journal.iter().find(|r| r["command"] == command).unwrap()["id"]
            .as_str()
            .unwrap();
        if moved {
            // Ref transaction succeeds, but finishing the journal cannot pin the new value.
            fx.g(&["update-ref", &format!("refs/stw/op/{id}/1-after"), &after]);
        } else {
            std::fs::write(fx.r.join(".git/refs/heads/topic.lock"), "").unwrap();
        }
        std::fs::write(go, "").unwrap();
        let out = wait_bounded(child, command);
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(doc["outcome"], "failed", "{doc}");
        assert_eq!(doc["command"], command);
        assert_eq!(doc["operation"], id);
        assert_eq!(doc["writes"], serde_json::json!(["local-ref", "file"]));
        let item = &doc["data"]["items"][0];
        assert_eq!(item["target"], target);
        assert_eq!(item["refs"].as_array().unwrap().len(), usize::from(moved));
        if moved {
            assert_eq!(item["refs"][0]["from"], after);
            assert_eq!(item["refs"][0]["to"], before);
            assert_eq!(rev(&fx, "HEAD"), before);
            assert_eq!(doc["error"]["code"], "journal-failed");
        } else {
            assert_eq!(rev(&fx, "HEAD"), after);
            assert_eq!(doc["error"]["code"], "moved-since");
        }
    }
}

#[test]
fn partial_return_preflight_has_no_operation() {
    let (fx, _) = leftover();
    absorb(&fx, &fx.r);
    fx.commit1("other", "fresh\n", "feat: later");
    let doc = json(&undo(&fx, &["--json"]));
    assert_eq!(doc["outcome"], "refused", "{doc}");
    assert!(doc["data"].is_null());
    assert!(doc["operation"].is_null());
    assert_eq!(doc["writes"], serde_json::json!([]));
}
