//! `stw change show` with a commit hash: the change that a commit belongs to, in throwaway repositories.
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use serde_json::{json, Value};

use super::change::{
    commit, fixture, gcommit, git, json, record, reference, start, state, stw, text, wamend,
};
use crate::common::Fx;

const TRAILER_ID: &str = "K7M39QW2X4TB";

/// A commit with `message` on the current branch of `dir`, without a change.
fn plain_commit(dir: &Path, message: &str) -> String {
    git(dir, &["commit", "-q", "--allow-empty", "-m", message]);
    git(dir, &["rev-parse", "HEAD"])
}

/// A change with a saved first commit `one` and a second `two`.
fn two_commits(fx: &Fx) -> (String, String, String) {
    let (id, ws) = start(&fx.path);
    let one = commit(&ws, "one", "1\n", "one");
    json(&fx.path, &["save", &id], 0);
    let two = commit(&ws, "two", "2\n", "two");
    json(&fx.path, &["save", &id], 0);
    (id, one, two)
}

/// A second live record with the same head and facts under another id.
fn twin(fx: &Fx, id: &str) -> String {
    let twin = format!("{}{}", &id[..11], if id.ends_with('7') { "8" } else { "7" });
    let mut meta = record(fx, id);
    meta["id"] = json!(twin);
    let file = fx.path.join(".git/twin.json");
    std::fs::write(&file, meta.to_string()).unwrap();
    let blob = git(&fx.path, &["hash-object", "-w", file.to_str().unwrap()]);
    let head = reference(fx, id, "head");
    for (leaf, value) in [("head", head), ("meta", blob)] {
        git(
            &fx.path,
            &[
                "update-ref",
                &format!("refs/stw/changes/{twin}/{leaf}"),
                &value,
            ],
        );
    }
    twin
}

#[test]
fn a_full_or_abbreviated_hash_names_the_change_of_its_commit() {
    let fx = fixture();
    let (id, one, two) = two_commits(&fx);
    for typed in [
        two.clone(),
        two[..12].to_string(),
        two[..7].to_uppercase(),
        two[..4].to_string(),
    ] {
        let doc = json(&fx.path, &["show", &typed], 0);
        assert_eq!(doc["outcome"], "shown", "{typed}: {doc}");
        assert_eq!(doc["data"]["change"]["id"], id.as_str(), "{typed}");
        assert_eq!(doc["data"]["lookup"]["query"], typed);
        assert_eq!(doc["data"]["lookup"]["commit"], two.as_str());
        assert_eq!(doc["data"]["lookup"]["title"], "two");
        assert_eq!(doc["data"]["lookup"]["via"], json!(["record", "trailer"]));
        assert_eq!(doc["data"]["lookup"]["is_head"], true);
    }
    let doc = json(&fx.path, &["show", &one], 0);
    assert_eq!(doc["data"]["change"]["id"], id.as_str());
    assert_eq!(doc["data"]["lookup"]["is_head"], false);
    assert_eq!(doc["data"]["change"]["head"], two.as_str());
    assert_eq!(doc["data"]["lookup"]["title"], "one");
    let out = stw(&fx.path, &["show", &one[..8]]);
    let shown = String::from_utf8(out.stdout).unwrap();
    assert!(shown.contains(&format!("commit {}", &one[..12])), "{shown}");
    assert!(shown.contains("an earlier commit of the change"), "{shown}");
    // the heading shows the short id (D-31), the line `id` the full one
    assert!(shown.contains(&format!("change {} ", &id[..4])), "{shown}");
    assert!(shown.contains(&format!("  {:<15} {id}", "id")), "{shown}");
}

#[test]
fn a_lookup_subject_keeps_its_value_and_is_escaped_once_in_text() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    let subject = "subject \u{2066}example\u{2069}";
    let head = commit(&ws, "one", "one\n", subject);
    json(&fx.path, &["save", &id], 0);
    let doc = json(&fx.path, &["show", &head], 0);
    assert_eq!(doc["data"]["lookup"]["title"], subject, "{doc}");
    let out = stw(&fx.path, &["show", &head]);
    assert!(out.status.success(), "{out:?}");
    let shown = String::from_utf8(out.stdout).unwrap();
    assert!(
        shown.contains(&format!("commit {}  {subject:?}", &head[..12])),
        "{shown}"
    );
    assert!(!shown.contains("\\\\u{2066}"), "{shown:?}");
}

#[test]
fn an_id_still_shows_the_change_and_has_no_lookup_block() {
    let fx = fixture();
    let (id, _, _) = two_commits(&fx);
    let doc = json(&fx.path, &["show", &id[..5]], 0);
    assert_eq!(doc["data"]["change"]["id"], id.as_str());
    assert!(doc.get("lookup").is_none(), "{doc}");
}

#[test]
fn a_hash_from_before_a_rewrite_leads_to_the_current_head() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    let old = commit(&ws, "one", "1\n", "one");
    json(&fx.path, &["save", &id], 0);
    wamend(&ws, "one, reworded");
    let new = git(&ws, &["rev-parse", "HEAD"]);
    json(&fx.path, &["save", &id], 0);
    let onto = commit(&fx.path, "moved", "m\n", "main moves");
    git(&ws, &["rebase", "-q", &onto]);
    let newest = git(&ws, &["rev-parse", "HEAD"]);
    json(&fx.path, &["save", &id], 0);
    for (hash, subject) in [
        (&old, "one"),
        (&new, "one, reworded"),
        (&newest, "one, reworded"),
    ] {
        let doc = json(&fx.path, &["show", hash], 0);
        assert_eq!(doc["data"]["change"]["id"], id.as_str(), "{subject}");
        assert_eq!(doc["data"]["change"]["head"], newest.as_str());
        assert_eq!(doc["data"]["lookup"]["title"], subject);
        assert_eq!(doc["data"]["lookup"]["is_head"], *hash == newest);
    }
}

/// A change whose first commit was amended: (id, old commit, new commit).
fn amended(fx: &Fx) -> (String, String, String) {
    let (id, ws) = start(&fx.path);
    let old = commit(&ws, "one", "1\n", "one");
    json(&fx.path, &["save", &id], 0);
    wamend(&ws, "one, reworded");
    let new = git(&ws, &["rev-parse", "HEAD"]);
    json(&fx.path, &["save", &id], 0);
    (id, old, new)
}

#[test]
fn a_predecessor_counts_by_its_pred_ref_or_by_the_record_alone() {
    let fx = fixture();
    let (id, old, _) = amended(&fx);
    // the record alone: the pred ref is gone
    git(
        &fx.path,
        &["update-ref", "-d", &format!("refs/stw/changes/{id}/pred/1")],
    );
    let doc = json(&fx.path, &["show", &old], 0);
    assert_eq!(doc["data"]["change"]["id"], id.as_str(), "{doc}");
    // the pred ref alone: no fact of the record names the old head
    git(
        &fx.path,
        &["update-ref", &format!("refs/stw/changes/{id}/pred/1"), &old],
    );
    let mut meta = record(&fx, &id);
    let kept = |f: &Value| f["k"] == "edge" || f["k"] == "kept";
    meta["facts"] = Value::Array(
        meta["facts"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|f| !kept(f))
            .cloned()
            .collect(),
    );
    // Keep a numbered current head while the predecessor is known only by its ref.
    let base = git(&fx.path, &["rev-parse", "HEAD"]);
    let current = reference(&fx, &id, "head");
    meta["facts"]
        .as_array_mut()
        .unwrap()
        .push(json!({"k":"edge", "old":base, "new":current, "kind":"commit", "number":2}));
    let file = fx.path.join(".git/bare.json");
    std::fs::write(&file, meta.to_string()).unwrap();
    let blob = git(&fx.path, &["hash-object", "-w", file.to_str().unwrap()]);
    git(
        &fx.path,
        &["update-ref", &format!("refs/stw/changes/{id}/meta"), &blob],
    );
    let doc = json(&fx.path, &["show", &old], 0);
    assert_eq!(doc["data"]["change"]["id"], id.as_str(), "{doc}");
}

#[test]
fn a_closed_change_is_found_by_its_commits() {
    let fx = fixture();
    let (id, one, _) = two_commits(&fx);
    json(&fx.path, &["abandon", &id], 0);
    let doc = json(&fx.path, &["show", &one], 0);
    assert_eq!(doc["data"]["change"]["id"], id.as_str(), "{doc}");
    assert_eq!(doc["data"]["change"]["status"], "abandoned");
    assert_eq!(doc["data"]["lookup"]["via"], json!(["record", "trailer"]));
}

#[test]
fn a_commit_that_is_in_no_change_is_refused_with_the_next_command() {
    let fx = fixture();
    two_commits(&fx);
    let base = git(&fx.path, &["rev-parse", "HEAD"]);
    let before = state(&fx);
    let doc = json(&fx.path, &["show", &base[..10]], 2);
    assert_eq!(doc["outcome"], "refused");
    assert_eq!(doc["error"]["code"], "no-change", "{doc}");
    assert_eq!(doc["error"]["next"][0]["command"], "stw change --all");
    assert!(
        text(&doc["error"]["message"]).contains(&base[..12]),
        "{doc}"
    );
    assert_eq!(state(&fx), before);
}

#[test]
fn a_trailer_names_a_change_for_a_commit_that_no_record_lists() {
    let fx = fixture();
    let (id, _, _) = two_commits(&fx);
    let loose = plain_commit(&fx.path, &format!("fix\n\nbody\n\nStw-Id: {id}"));
    let doc = json(&fx.path, &["show", &loose], 0);
    assert_eq!(doc["data"]["change"]["id"], id.as_str(), "{doc}");
    assert_eq!(doc["data"]["lookup"]["via"], json!(["trailer"]));
    assert_eq!(doc["data"]["lookup"]["trailer_changes"], json!([id]));
    assert_eq!(doc["data"]["lookup"]["is_head"], false);
    let out = stw(&fx.path, &["show", &loose]);
    let shown = String::from_utf8(out.stdout).unwrap();
    assert!(shown.contains("names the change in its trailer"), "{shown}");
}

#[test]
fn a_member_with_a_trailer_of_its_own_change_is_listed_once() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    commit(&ws, "one", "1\n", &format!("one\n\nStw-Id: {id}"));
    json(&fx.path, &["save", &id], 0);
    let head = git(&ws, &["rev-parse", "HEAD"]);
    let doc = json(&fx.path, &["show", &head], 0);
    assert_eq!(
        doc["data"]["lookup"]["via"],
        json!(["record", "trailer"]),
        "{doc}"
    );
}

#[test]
fn a_trailer_of_an_unknown_change_is_named_in_the_refusal() {
    let fx = fixture();
    let loose = plain_commit(&fx.path, &format!("fix\n\nStw-Id: {TRAILER_ID}"));
    let doc = json(&fx.path, &["show", &loose], 2);
    assert_eq!(doc["error"]["code"], "no-change", "{doc}");
    assert!(text(&doc["error"]["message"]).contains(TRAILER_ID), "{doc}");
    assert!(
        text(&doc["error"]["message"]).contains("no record"),
        "{doc}"
    );
}

#[test]
fn odd_and_forged_trailers_name_nothing() {
    let fx = fixture();
    let (id, _, _) = two_commits(&fx);
    let odd = [
        // lower case, short, long, with a tail, wrong key, no colon, I and L and O instead of 1 and 0
        format!("m\n\nStw-Id: {}", id.to_lowercase()),
        format!("m\n\nStw-Id: {}", &id[..11]),
        format!("m\n\nStw-Id: {id}X"),
        format!("m\n\nStw-Id: {id} and more"),
        format!("m\n\nstw-id: {id}"),
        format!("m\n\nStw-Id {id}"),
        format!("m\n\nStw-Id:{id}"),
        "m\n\nStw-Id: K7M3O9QW2X4I".to_string(),
        // the subject line, a paragraph that is not the last, a quoted line, a leading space
        format!("Stw-Id: {id}"),
        format!("m\n\nStw-Id: {id}\n\nclosing words"),
        format!("m\n\n> Stw-Id: {id}"),
        format!("m\n\n Stw-Id: {id}"),
        // the Change-Id of the first design is no trailer of this one
        format!("m\n\nChange-Id: {id}"),
    ];
    for (n, message) in odd.iter().enumerate() {
        let hash = plain_commit(&fx.path, message);
        let doc = json(&fx.path, &["show", &hash], 2);
        assert_eq!(doc["error"]["code"], "no-change", "{n} {message:?}: {doc}");
    }
}

#[test]
fn a_trailer_with_crlf_and_trailing_blanks_counts() {
    let fx = fixture();
    let (id, _, _) = two_commits(&fx);
    let message =
        format!("subject\r\n\r\nbody\r\n\r\nSigned-off-by: A <a@b>\r\nStw-Id: {id} \t\r\n");
    let tree = git(&fx.path, &["rev-parse", "HEAD^{tree}"]);
    let mut child = Command::new("git")
        .current_dir(&fx.path)
        .args(["commit-tree", &tree, "-p", "HEAD"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(message.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    let hash = String::from_utf8(out.stdout).unwrap().trim().to_string();
    let doc = json(&fx.path, &["show", &hash], 0);
    assert_eq!(doc["data"]["change"]["id"], id.as_str(), "{doc}");
    assert_eq!(doc["data"]["lookup"]["via"], json!(["trailer"]));
}

#[test]
fn a_forged_trailer_does_not_add_a_change_to_one_that_a_record_lists() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    let (other, _) = start(&fx.path);
    assert_ne!(id, other);
    // a commit of the main line with a trailer of another change: no own commit, so save leaves it
    let mine = gcommit(&fx.path, "one", "1\n", &format!("one\n\nStw-Id: {other}"));
    git(&ws, &["checkout", "-q", "--detach", "main"]);
    json(&fx.path, &["save", &id], 0);
    let doc = json(&fx.path, &["show", &mine], 0);
    assert_eq!(doc["data"]["change"]["id"], id.as_str(), "{doc}");
    assert_eq!(doc["data"]["lookup"]["via"], json!(["record"]));
    assert_eq!(doc["data"]["lookup"]["trailer_changes"], json!([other]));
    let out = stw(&fx.path, &["show", &mine]);
    let shown = String::from_utf8(out.stdout).unwrap();
    assert!(
        shown.contains(&format!(
            "its trailer names {other}, which does not list it"
        )),
        "{shown}"
    );
}

#[test]
fn a_commit_in_two_records_is_ambiguous() {
    let fx = fixture();
    let (id, one, _) = two_commits(&fx);
    let twin = twin(&fx, &id);
    let doc = json(&fx.path, &["show", &one], 2);
    assert_eq!(doc["error"]["code"], "ambiguous-change", "{doc}");
    let message = text(&doc["error"]["message"]);
    assert!(
        message.contains(&id) && message.contains(&twin),
        "{message}"
    );
    assert_eq!(
        doc["error"]["next"][0]["command"],
        format!("stw change show {}", id.min(twin))
    );
}

#[test]
fn a_broken_record_is_named_and_does_not_stop_the_lookup() {
    let fx = fixture();
    let (id, one, _) = two_commits(&fx);
    let garbage = fx.path.join(".git/garbage");
    std::fs::write(&garbage, "not json").unwrap();
    let blob = git(&fx.path, &["hash-object", "-w", garbage.to_str().unwrap()]);
    let head = reference(&fx, &id, "head");
    let broken = "P2WQ8F1C0D9E";
    for (leaf, value) in [("head", &head), ("meta", &blob)] {
        git(
            &fx.path,
            &[
                "update-ref",
                &format!("refs/stw/changes/{broken}/{leaf}"),
                value,
            ],
        );
    }
    let doc = json(&fx.path, &["show", &one], 0);
    assert_eq!(doc["data"]["change"]["id"], id.as_str(), "{doc}");
    assert_eq!(doc["notices"][0]["changes"], json!([broken]));
}

#[test]
fn an_unknown_hash_a_blob_and_too_few_digits_are_refused() {
    let fx = fixture();
    two_commits(&fx);
    let doc = json(&fx.path, &["show", "dead"], 1);
    assert_eq!(doc["error"]["code"], "not-found", "{doc}");
    assert!(
        text(&doc["error"]["message"]).contains("no commit"),
        "{doc}"
    );
    assert_eq!(doc["error"]["next"][0]["command"], "stw change --all");
    let doc = json(&fx.path, &["show", &"0123456789".repeat(4)], 1);
    assert_eq!(doc["error"]["code"], "not-found", "{doc}");
    let blob = git(&fx.path, &["rev-parse", "HEAD:a"]);
    for typed in [blob.as_str(), &blob[..8]] {
        let doc = json(&fx.path, &["show", typed], 1);
        assert_eq!(doc["error"]["code"], "not-found", "{typed}: {doc}");
        assert!(
            text(&doc["error"]["message"]).contains("is no commit"),
            "{doc}"
        );
    }
    for bad in [
        "abc",
        "12",
        "dea d",
        "deadbeeg",
        "0123456789".repeat(7).as_str(),
    ] {
        let doc = json(&fx.path, &["show", bad], 2);
        assert_eq!(doc["error"]["code"], "bad-id", "{bad}");
        assert!(text(&doc["error"]["message"]).contains("hash"), "{bad}");
    }
}

#[test]
fn an_unknown_id_and_an_ambiguous_prefix_keep_their_errors() {
    let fx = fixture();
    let (id, _, _) = two_commits(&fx);
    let doc = json(&fx.path, &["show", "ZZZZ"], 2);
    assert_eq!(doc["error"]["code"], "not-found", "{doc}");
    assert!(
        text(&doc["error"]["message"]).contains("no change ZZZZ"),
        "{doc}"
    );
    let twin = twin(&fx, &id);
    let doc = json(&fx.path, &["show", &id[..4]], 2);
    assert_eq!(doc["error"]["code"], "ambiguous-id", "{doc}");
    assert!(text(&doc["error"]["message"]).contains(&twin), "{doc}");
}

/// Commits made with one fast-import run until two of them share the first four hex digits.
fn commits_with_a_shared_prefix(fx: &Fx) -> (String, String, String) {
    let mut stream = String::new();
    for n in 1..=1500 {
        let parent = if n == 1 {
            String::new()
        } else {
            format!("from :{}\n", n - 1)
        };
        let message = format!("c{n}");
        stream.push_str(&format!(
            "commit refs/heads/many\nmark :{n}\ncommitter T <t@example.com> {n} +0000\ndata {}\n{message}\n{parent}\n",
            message.len()
        ));
    }
    let mut child = Command::new("git")
        .current_dir(&fx.path)
        .args(["fast-import", "--quiet"])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stream.as_bytes())
        .unwrap();
    assert!(child.wait().unwrap().success());
    let all = git(&fx.path, &["rev-list", "many"]);
    let mut seen: std::collections::BTreeMap<String, String> = Default::default();
    for hash in all.lines() {
        if let Some(first) = seen.insert(hash[..4].to_string(), hash.to_string()) {
            return (hash[..4].to_string(), first, hash.to_string());
        }
    }
    panic!("no two of 1500 commits share four digits");
}

#[test]
fn an_ambiguous_abbreviation_lists_the_commits() {
    let fx = fixture();
    let (prefix, a, b) = commits_with_a_shared_prefix(&fx);
    let before = state(&fx);
    let doc = json(&fx.path, &["show", &prefix], 2);
    assert_eq!(doc["error"]["code"], "ambiguous-commit", "{doc}");
    let message = text(&doc["error"]["message"]);
    assert!(
        message.contains(&a[..12]) && message.contains(&b[..12]),
        "{message}"
    );
    // a longer abbreviation tells them apart again, and they are in no change
    let doc = json(&fx.path, &["show", &a[..12]], 2);
    assert_eq!(doc["error"]["code"], "no-change", "{doc}");
    assert_eq!(state(&fx), before);
}

#[test]
fn a_lookup_writes_nothing() {
    let fx = fixture();
    let (_, one, _) = two_commits(&fx);
    let before = state(&fx);
    json(&fx.path, &["show", &one], 0);
    json(&fx.path, &["show", &one[..6]], 0);
    json(&fx.path, &["show", "dead"], 1);
    assert_eq!(state(&fx), before);
}

#[test]
fn the_help_of_show_names_the_hash() {
    let fx = fixture();
    let out = stw(&fx.path, &["show", "--help"]);
    let help = String::from_utf8(out.stdout).unwrap();
    assert!(help.starts_with("Reads "), "{help}");
    assert!(
        help.contains("ID_OR_HASH") && help.contains("commit hash"),
        "{help}"
    );
    let out = stw(&fx.path, &["--help"]);
    let help = String::from_utf8(out.stdout).unwrap();
    assert!(
        help.contains("`show` takes a commit hash") && help.contains("Stw-Id"),
        "{help}"
    );
}

#[test]
fn a_rebased_change_does_not_claim_the_history_of_its_old_base() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    let old = commit(&ws, "one", "1\n", "one");
    json(&fx.path, &["save", &id], 0);
    let mut mains = Vec::new();
    for n in 0..4 {
        mains.push(commit(
            &fx.path,
            &format!("m{n}"),
            "m\n",
            &format!("main {n}"),
        ));
    }
    git(&ws, &["rebase", "-q", &mains[3]]);
    json(&fx.path, &["save", &id], 0);
    // the old line runs through the old base into the history of main
    let doc = json(&fx.path, &["show", &old], 0);
    assert_eq!(doc["data"]["change"]["id"], id.as_str(), "{doc}");
    for hash in mains
        .iter()
        .chain([&git(&fx.path, &["rev-parse", "HEAD~4"])])
    {
        let doc = json(&fx.path, &["show", hash], 2);
        assert_eq!(doc["error"]["code"], "no-change", "{hash}: {doc}");
    }
}

#[test]
fn many_rebased_changes_do_not_claim_a_commit_of_main() {
    let fx = fixture();
    let main = git(&fx.path, &["symbolic-ref", "--short", "HEAD"]);
    let mut stream = String::new();
    for n in 1..=300 {
        let parent = if n == 1 {
            format!("from {main}\n")
        } else {
            format!("from :{}\n", n - 1)
        };
        let message = format!("c{n}");
        stream.push_str(&format!(
            "commit refs/heads/line\nmark :{n}\ncommitter T <t@example.com> {n} +0000\ndata {}\n{message}\n{parent}\n",
            message.len()
        ));
    }
    let mut child = Command::new("git")
        .current_dir(&fx.path)
        .args(["fast-import", "--quiet", "--force"])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stream.as_bytes())
        .unwrap();
    assert!(child.wait().unwrap().success());
    git(
        &fx.path,
        &[
            "update-ref",
            &format!("refs/heads/{main}"),
            "refs/heads/line",
        ],
    );
    let tip = git(&fx.path, &["rev-parse", &main]);
    let old_base = git(&fx.path, &["rev-parse", &format!("{main}~100")]);
    let probe = git(&fx.path, &["rev-parse", &format!("{main}~150")]);
    for n in 0..30usize {
        // a change whose old line leaves main at main~100 and whose current base is the tip
        let old_head = git(
            &fx.path,
            &[
                "commit-tree",
                &format!("{old_base}^{{tree}}"),
                "-p",
                &old_base,
                "-m",
                &format!("old {n}"),
            ],
        );
        let head = git(
            &fx.path,
            &[
                "commit-tree",
                &format!("{tip}^{{tree}}"),
                "-p",
                &tip,
                "-m",
                &format!("new {n}"),
            ],
        );
        let id = format!(
            "K7M39QW2X4{}{}",
            ["P", "Q", "R"][n / 10],
            ["V", "W", "X", "Y", "Z", "T", "S", "R", "Q", "P"][n % 10]
        );
        let meta = json!({"schema": 1, "id": id, "current": 1, "facts": [
            {"k": "name", "at": 1, "v": "c"},
            {"k": "status", "at": 1, "v": "open"},
            {"k": "base", "at": 1, "v": old_base, "why": "start", "rev": "HEAD"},
            {"k": "base", "at": 2, "v": tip, "why": "rebase", "rev": "HEAD"},
            {"k": "edge", "at": 2, "kind": "rebase", "old": old_head, "new": head, "number": 1},
        ]});
        let file = fx.path.join(".git/many.json");
        std::fs::write(&file, meta.to_string()).unwrap();
        let blob = git(&fx.path, &["hash-object", "-w", file.to_str().unwrap()]);
        for (leaf, value) in [("head", &head), ("meta", &blob), ("pred/1", &old_head)] {
            git(
                &fx.path,
                &[
                    "update-ref",
                    &format!("refs/stw/changes/{id}/{leaf}"),
                    value,
                ],
            );
        }
    }
    // Every record must be readable, so the no-change result really checks their ranges.
    let list = json(&fx.path, &["list"], 0);
    assert_eq!(
        list["data"]["items"].as_array().unwrap().len(),
        30,
        "{list}"
    );
    let start = std::time::Instant::now();
    let doc = json(&fx.path, &["show", &probe], 2);
    assert_eq!(doc["error"]["code"], "no-change", "{doc}");
    let doc = json(&fx.path, &["show", &old_base], 2);
    assert_eq!(doc["error"]["code"], "no-change", "{doc}");
    assert!(start.elapsed().as_secs() < 20, "{:?}", start.elapsed());
}

/// A record whose head, kept, replaced or predecessor tip lies on top of commits of main: the walk from it passes
/// main down to the base. There only the commit that names the change counts.
#[test]
fn a_walk_into_main_claims_only_commits_that_name_the_change() {
    for (fact, main_ref) in [
        ("kept", None),
        ("edge", None),
        ("pred", None),
        ("head", None),
        ("kept", Some("refs/remotes/origin/main")),
    ] {
        let fx = fixture();
        let (id, ws) = start(&fx.path);
        commit(&ws, "one", "1\n", "one");
        json(&fx.path, &["save", &id], 0);
        let base = git(&fx.path, &["rev-parse", "HEAD"]);
        let tree = git(&fx.path, &["rev-parse", "HEAD^{tree}"]);
        let on = |parent: &str, message: &str| {
            git(
                &fx.path,
                &["commit-tree", &tree, "-p", parent, "-m", message],
            )
        };
        let plain = on(&base, "main without a line");
        let named = on(&plain, &format!("main with the line\n\nStw-Id: {id}"));
        let other = on(&named, &format!("main of another\n\nStw-Id: {TRAILER_ID}"));
        // work of the change that no default branch holds
        let work = on(&other, "old work without a line");
        match main_ref {
            // only the remote-tracking branch holds the commits
            Some(name) => git(&fx.path, &["update-ref", name, &other]),
            None => git(&fx.path, &["reset", "-q", "--hard", &other]),
        };
        if fact == "pred" || fact == "head" {
            let leaf = if fact == "pred" { "pred/1" } else { "head" };
            let name = format!("refs/stw/changes/{id}/{leaf}");
            if fact == "head" {
                let mut meta = record(&fx, &id);
                // This synthetic work head is not a numbered patch set.
                meta["current"] = Value::Null;
                let file = fx.path.join(".git/walk-head.json");
                std::fs::write(&file, meta.to_string()).unwrap();
                let blob = git(&fx.path, &["hash-object", "-w", file.to_str().unwrap()]);
                git(
                    &fx.path,
                    &["update-ref", &format!("refs/stw/changes/{id}/meta"), &blob],
                );
            }
            git(&fx.path, &["update-ref", &name, &work]);
        } else {
            let mut meta = record(&fx, &id);
            let entry = if fact == "kept" {
                json!({"k": "kept", "at": 1, "v": work})
            } else {
                json!({"k": "edge", "at": 1, "kind": "amend", "old": work, "number": 2})
            };
            meta["facts"].as_array_mut().unwrap().push(entry);
            let file = fx.path.join(".git/walk.json");
            std::fs::write(&file, meta.to_string()).unwrap();
            let blob = git(&fx.path, &["hash-object", "-w", file.to_str().unwrap()]);
            let name = format!("refs/stw/changes/{id}/meta");
            git(&fx.path, &["update-ref", &name, &blob]);
        }
        let case = format!("{fact} {main_ref:?}");
        for hash in [&plain, &other] {
            let doc = json(&fx.path, &["show", hash], 2);
            assert_eq!(doc["error"]["code"], "no-change", "{case}: {doc}");
        }
        for (hash, via) in [
            (&named, json!(["record", "trailer"])),
            (&work, json!(["record"])),
        ] {
            let doc = json(&fx.path, &["show", hash], 0);
            assert_eq!(doc["data"]["change"]["id"], id.as_str(), "{case}: {doc}");
            assert_eq!(doc["data"]["lookup"]["via"], via, "{case}: {doc}");
        }
    }
}

/// Old landed work has no line: from the head down to the last base it stays the change's. Below that base, and for a
/// change that did not land, a walk into main claims nothing.
#[test]
fn a_landed_change_keeps_the_commits_down_to_its_last_base() {
    // `adrift`: landed, but the head does not stand on the last base of the record
    for case in ["landed", "adrift", "open", "abandoned"] {
        let status = if case == "adrift" { "landed" } else { case };
        let fx = fixture();
        let root = git(&fx.path, &["rev-parse", "HEAD"]);
        let tree = git(&fx.path, &["rev-parse", "HEAD^{tree}"]);
        let on = |parent: &str, message: &str| {
            git(
                &fx.path,
                &["commit-tree", &tree, "-p", parent, "-m", message],
            )
        };
        let below = on(&root, "main below the change");
        let base = on(&below, "last base");
        let one = on(&base, "one without a line");
        let two = on(&one, "two without a line");
        let three = on(&two, "three without a line");
        git(&fx.path, &["reset", "-q", "--hard", &three]);
        // a kept tip on top of the older main commit: its walk runs down to the first base
        let old = on(&below, "old work");
        let last = if case == "adrift" {
            on(&root, "elsewhere")
        } else {
            base.clone()
        };
        let meta = json!({"schema": 1, "id": TRAILER_ID, "facts": [
            {"k": "status", "v": status},
            {"k": "base", "v": root},
            {"k": "base", "v": last},
            {"k": "kept", "v": old},
        ]});
        let file = fx.path.join(".git/landed.json");
        std::fs::write(&file, meta.to_string()).unwrap();
        let blob = git(&fx.path, &["hash-object", "-w", file.to_str().unwrap()]);
        let space = if status == "open" {
            "changes"
        } else {
            "recovery"
        };
        for (leaf, value) in [("head", &three), ("meta", &blob)] {
            let name = format!("refs/stw/{space}/{TRAILER_ID}/{leaf}");
            git(&fx.path, &["update-ref", &name, value]);
        }
        for hash in [&one, &two] {
            let exit = if case == "landed" { 0 } else { 2 };
            let doc = json(&fx.path, &["show", hash], exit);
            if case == "landed" {
                assert_eq!(doc["data"]["change"]["id"], TRAILER_ID, "{case}: {doc}");
            } else {
                assert_eq!(doc["error"]["code"], "no-change", "{case}: {doc}");
            }
        }
        for hash in [&base, &below] {
            let doc = json(&fx.path, &["show", hash], 2);
            assert_eq!(doc["error"]["code"], "no-change", "{case}: {doc}");
        }
        for hash in [&three, &old] {
            let doc = json(&fx.path, &["show", hash], 0);
            assert_eq!(doc["data"]["change"]["id"], TRAILER_ID, "{case}: {doc}");
        }
    }
}
