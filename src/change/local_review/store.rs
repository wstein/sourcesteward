use std::collections::{BTreeMap, BTreeSet};

use gix::{objs::Kind, ObjectId};
use serde_json::{json, Map, Value};

use super::{actor, Issue, Result};

pub(super) const PREFIX: &str = "refs/stw/review/";
const ROOT: &str = "Initialize review history\n\nStw-Review-Format: 1\n";
const LIMIT: usize = 1000;
const MAX_RECORD: u64 = 16 * 1024;
const FIELDS: &[(&str, &str)] = &[
    ("Stw-Review-Format", "v"),
    ("Stw-Action", "kind"),
    ("Stw-Sequence", "seq"),
    ("Stw-Agent", "author"),
    ("Stw-Model", "model"),
    ("Stw-Created", "created"),
    ("Stw-Subject", "subject"),
    ("Stw-Patch-Set", "ps"),
    ("Stw-Head", "head"),
    ("Stw-Base", "base"),
    ("Stw-State", "state"),
    ("Stw-Deliver", "deliver"),
    ("Stw-Title", "title"),
    ("Stw-Changelog", "changelog"),
    ("Stw-Reviewers", "reviewers"),
    ("Stw-Owner", "owner"),
    ("Stw-Note", "note"),
    ("Stw-Patch-Id", "patch_id"),
    ("Stw-From", "from"),
    ("Stw-Carry-Proof", "proof"),
    ("Stw-Historical", "historical"),
    ("Stw-Inherited-From", "inherited_from"),
    ("Stw-Body", "body"),
    ("Stw-Protocol-Line", "line"),
    ("Stw-Independent", "independent"),
];
const INLINE: &[&str] = &[
    "id",
    "parent",
    "file",
    "line",
    "side",
    "text",
    "severity",
    "target",
    "authorized",
    "by_head",
    "by_change",
    "note",
];
const VOTES: &[&str] = &["Code-Review", "Verified"];

fn bare(key: &str) -> bool {
    matches!(
        key,
        "kind" | "author" | "created" | "subject" | "head" | "base" | "state" | "patch_id" | "from"
    )
}

pub(super) fn text<'a>(entry: &'a Value, key: &str) -> &'a str {
    entry[key].as_str().unwrap_or("")
}

fn inline(kind: &str) -> bool {
    matches!(kind, "comment" | "resolve")
}

fn message(doc: &Value) -> String {
    use std::fmt::Write as _;
    let kind = text(doc, "kind");
    let mut out = format!("Review action: {kind}\n\n");
    for &(trailer, key) in FIELDS {
        if doc[key].is_null() || (inline(kind) && INLINE.contains(&key)) {
            continue;
        }
        let field = if bare(key) {
            text(doc, key).to_owned()
        } else {
            doc[key].to_string()
        };
        let _ = writeln!(out, "{trailer}: {field}");
    }
    for &label in VOTES {
        if let Some(value) = doc["votes"][label].as_i64() {
            if value > 0 {
                let _ = writeln!(out, "{label}: +{value}");
            } else {
                let _ = writeln!(out, "{label}: {value}");
            }
        }
    }
    out
}

fn decode(message: &str) -> Result<Map<String, Value>> {
    let bad = || Issue::incomplete("invalid review commit trailers");
    let (title, body) = message.split_once("\n\n").ok_or_else(bad)?;
    if !title.starts_with("Review action: ") || !body.ends_with('\n') {
        return Err(bad());
    }
    let mut out = Map::new();
    let mut votes = Map::new();
    for row in body.lines() {
        let (key, value) = row.split_once(": ").ok_or_else(bad)?;
        if VOTES.contains(&key) {
            let number: i64 = value.parse().map_err(|_| bad())?;
            if votes.insert(key.into(), json!(number)).is_some() {
                return Err(bad());
            }
        } else {
            let &(_, field) = FIELDS
                .iter()
                .find(|&(label, _)| *label == key)
                .ok_or_else(bad)?;
            let value = if bare(field) {
                json!(value)
            } else {
                super::record_json::from_slice(value.as_bytes()).map_err(|_| bad())?
            };
            if out.insert(field.into(), value).is_some() {
                return Err(bad());
            }
        }
    }
    if !votes.is_empty() {
        out.insert("votes".into(), Value::Object(votes));
    }
    Ok(out)
}

pub(super) fn oid(text: &str) -> Option<ObjectId> {
    (text.len() == 40
        && text
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)))
    .then(|| ObjectId::from_hex(text.as_bytes()).ok())
    .flatten()
}

fn finding(id: &str) -> bool {
    id.strip_prefix('c')
        .and_then(|n| n.parse::<u16>().ok())
        .is_some_and(|n| n > 0 && usize::from(n) <= LIMIT && id == format!("c{n}"))
}

fn vote_fields(entry: &Value, kind: &str) -> bool {
    let Some(votes) = entry["votes"].as_object() else {
        return false;
    };
    !votes.is_empty()
        && votes
            .iter()
            .all(|(label, value)| match (label.as_str(), value.as_i64()) {
                ("Code-Review", Some(-2..=2)) => kind != "vote",
                ("Verified", Some(-1..=1)) => true,
                _ => false,
            })
        && oid(text(entry, "patch_id")).is_some()
        && (kind != "carry"
            || (entry["votes"]["Code-Review"] == 2 && oid(text(entry, "from")).is_some()))
}

fn valid(entry: &Value, subject: &str) -> bool {
    if entry["v"] != 1
        || text(entry, "subject") != subject
        || !actor::valid_agent(text(entry, "author"))
        || crate::github::parse_utc(text(entry, "created")).is_none()
        || !entry["seq"]
            .as_u64()
            .is_some_and(|n| (1..=LIMIT as u64).contains(&n))
        || !entry["ps"].as_u64().is_some_and(|n| n > 0)
    {
        return false;
    }
    if !entry["independent"].is_null()
        && (text(entry, "kind") != "review" || !entry["independent"].is_boolean())
    {
        return false;
    }
    if let Some(target) = entry.get("by_change") {
        if text(entry, "kind") != "resolve"
            || text(entry, "state") != "resolved"
            || !target.as_str().is_some_and(crate::change::id::is_canonical)
            || oid(text(entry, "by_head")).is_none()
        {
            return false;
        }
    }
    if !entry["proof"].is_null() && (text(entry, "kind") != "carry" || entry["proof"] != "msg-only")
    {
        return false;
    }
    if !entry["historical"].is_null()
        && (!matches!(text(entry, "kind"), "review" | "vote") || entry["historical"] != true)
    {
        return false;
    }
    if let Some(value) = entry.get("changelog") {
        if text(entry, "kind") != "request" || !crate::change::changelog::valid(value) {
            return false;
        }
    }
    match text(entry, "kind") {
        "request" => {
            matches!(text(entry, "state"), "open" | "wip")
                && entry["reviewers"].as_array().is_some_and(|reviewers| {
                    reviewers.len() <= 32
                        && reviewers
                            .iter()
                            .all(|v| v.as_str().is_some_and(actor::valid_agent))
                })
        }
        "state" => matches!(text(entry, "state"), "open" | "abandoned"),
        "review" | "vote" | "carry" => vote_fields(entry, text(entry, "kind")),
        "comment" => {
            finding(text(entry, "id"))
                && entry["line"].as_u64().is_some_and(|n| n > 0)
                && !text(entry, "file").is_empty()
                && !text(entry, "text").is_empty()
                && text(entry, "text").chars().count() <= 2000
                && text(entry, "side") == "new"
                && matches!(text(entry, "severity"), "blocking" | "nit" | "info")
                && (entry["parent"].is_null() || finding(text(entry, "parent")))
        }
        "resolve" => {
            finding(text(entry, "target"))
                && entry["authorized"] == true
                && matches!(
                    text(entry, "state"),
                    "open" | "skipped" | "withdrawn" | "resolved"
                )
                && (text(entry, "state") != "resolved" || oid(text(entry, "by_head")).is_some())
        }
        _ => false,
    }
}

pub(super) fn ref_name(change: &str) -> String {
    format!("{PREFIX}{change}/meta")
}

pub(super) fn list_refs(ctx: &crate::change::store::Ctx) -> Result<BTreeMap<String, ObjectId>> {
    let mut output = BTreeMap::new();
    for found in ctx.repo.references()?.prefixed(PREFIX)? {
        let found = found.map_err(|_| Issue::incomplete("cannot read review refs"))?;
        let name = found.name().as_bstr().to_string();
        let id = name
            .strip_prefix(PREFIX)
            .and_then(|suffix| suffix.strip_suffix("/meta"))
            .filter(|id| crate::change::id::is_canonical(id))
            .ok_or_else(|| {
                Issue::new(
                    3,
                    "legacy-review-store",
                    "the review namespace contains an unsupported or legacy ref",
                )
            })?;
        let tip = found
            .try_id()
            .map(|id| id.detach())
            .ok_or_else(|| Issue::incomplete("review metadata ref must be direct"))?;
        let header = ctx.repo.find_header(tip)?;
        if header.kind() != Kind::Commit || output.len() >= 2000 {
            return Err(Issue::incomplete("invalid or oversized review namespace"));
        }
        output.insert(id.to_owned(), tip);
    }
    Ok(output)
}

pub(super) fn tip(ctx: &crate::change::store::Ctx, change: &str) -> Result<Option<ObjectId>> {
    ctx.reference(&ref_name(change)).map_err(|error| {
        if error.code == "unsafe-ref" {
            Issue::incomplete("review metadata ref must be direct")
        } else {
            error.into()
        }
    })
}

fn bounded(repo: &gix::Repository, id: ObjectId, kind: Kind, maximum: u64) -> Result<()> {
    let header = repo.find_header(id)?;
    if header.kind() != kind || header.size() > maximum {
        return Err(Issue::incomplete("unexpected review object type or size"));
    }
    Ok(())
}

/// The commits of the review chain from `tip` down to the root by first parents, newest first. No record is decoded; the
/// walk stops with an error after `LIMIT + 2` commits.
pub(super) fn chain(repo: &gix::Repository, tip: ObjectId) -> Result<Vec<ObjectId>> {
    let mut ids = Vec::new();
    let mut current = tip;
    loop {
        if ids.len() > LIMIT + 1 {
            return Err(Issue::incomplete("review history exceeds 1000 actions"));
        }
        bounded(repo, current, Kind::Commit, MAX_RECORD)?;
        ids.push(current);
        match repo.find_commit(current)?.parent_ids().next() {
            Some(parent) => current = parent.detach(),
            None => return Ok(ids),
        }
    }
}

pub(super) fn read(
    repo: &gix::Repository,
    change: &str,
    tip: Option<ObjectId>,
) -> Result<Vec<Value>> {
    read_with_budget(repo, change, tip, |_, _| true, false)
}

/// The same parser, with a pre-read accounting hook for a whole-repository scan.
pub(in crate::change) fn read_with_budget(
    repo: &gix::Repository,
    change: &str,
    tip: Option<ObjectId>,
    mut charge: impl FnMut(ObjectId, u64) -> bool,
    distinguish_schema: bool,
) -> Result<Vec<Value>> {
    let mut check = |id, size| {
        if charge(id, size) {
            Ok(())
        } else {
            Err(Issue::incomplete("record scan budget"))
        }
    };
    let Some(mut current) = tip else {
        return Ok(Vec::new());
    };
    let subject = format!("change:{change}");
    let mut entries = Vec::new();
    let mut provenance = BTreeSet::new();
    loop {
        check(current, MAX_RECORD)?;
        bounded(repo, current, Kind::Commit, MAX_RECORD)?;
        let commit = repo.find_commit(current)?;
        let info = commit.decode()?;
        let msg = std::str::from_utf8(info.message.as_ref())?;
        if distinguish_schema
            && msg
                .lines()
                .filter_map(|line| line.strip_prefix("Stw-Review-Format: "))
                .any(|version| version.parse::<u64>().is_ok_and(|v| v != 1))
        {
            return Err(Issue::new(3, "unsupported-schema", "unknown review schema"));
        }
        let parents: Vec<_> = commit.parent_ids().map(|id| id.detach()).collect();
        if parents.is_empty() {
            if entries.is_empty()
                || msg != ROOT
                || info.tree() != ObjectId::empty_tree(repo.object_hash())
            {
                return Err(Issue::incomplete("invalid review root"));
            }
            break;
        }
        if entries.len() == LIMIT {
            return Err(Issue::incomplete("review history exceeds 1000 actions"));
        }
        let mut fields = decode(msg)?;
        let kind = fields.get("kind").and_then(Value::as_str).unwrap_or("");
        let tree = info.tree();
        if inline(kind) {
            check(tree, 256)?;
            bounded(repo, tree, Kind::Tree, 256)?;
            let tree = repo.find_tree(tree)?;
            let items = tree.decode()?.entries;
            if items.len() != 1
                || items[0].filename != "comments.json"
                || items[0].mode.value() != 0o100644
            {
                return Err(Issue::incomplete("invalid comments.json tree"));
            }
            let blob = items[0].oid.to_owned();
            check(blob, MAX_RECORD)?;
            bounded(repo, blob, Kind::Blob, MAX_RECORD)?;
            let payload = super::record_json::from_slice(&repo.find_blob(blob)?.data)?;
            let Value::Object(payload) = payload else {
                return Err(Issue::incomplete(
                    "inline finding payload must be a JSON object",
                ));
            };
            for (key, val) in payload {
                if !INLINE.contains(&key.as_str()) || fields.insert(key, val).is_some() {
                    return Err(Issue::incomplete("unexpected inline review field"));
                }
            }
        } else if tree != ObjectId::empty_tree(repo.object_hash()) {
            return Err(Issue::incomplete("unexpected review commit files"));
        }
        let mut entry = Value::Object(fields);
        let head =
            oid(text(&entry, "head")).ok_or_else(|| Issue::incomplete("invalid review head"))?;
        let base =
            oid(text(&entry, "base")).ok_or_else(|| Issue::incomplete("invalid review base"))?;
        let previous = parents[0];
        let expected = if head == base {
            vec![previous, head]
        } else {
            vec![previous, head, base]
        };
        if parents != expected
            || previous == head
            || previous == base
            || !valid(&entry, &subject)
            || message(&entry) != msg
        {
            return Err(Issue::incomplete("invalid review action commit"));
        }
        provenance.extend([head, base]);
        actor::sanitize_optional_model(&mut entry);
        for (field, limit) in [
            ("text", 2000),
            ("note", 2000),
            ("body", 2000),
            ("file", 4096),
            ("title", 120),
        ] {
            if let Some(value) = entry[field].as_str() {
                entry[field] = json!(super::policy::clean(value, limit));
            }
        }
        entries.push(entry);
        current = previous;
    }
    for id in provenance {
        check(id, 0)?;
        if repo.find_header(id)?.kind() != Kind::Commit {
            return Err(Issue::incomplete("review provenance is not a commit"));
        }
    }
    entries.reverse();
    let mut heads = BTreeMap::new();
    let mut comments = BTreeMap::new();
    let mut total_comments = 0usize;
    let mut continuous = false;
    for entry in &entries {
        let head = text(entry, "head");
        let base = text(entry, "base");
        let (previous_base, seq) = heads.entry(head).or_insert((base, 0usize));
        if *previous_base != base
            || entry["seq"] != *seq + 1
            || (*seq == 0 && !matches!(text(entry, "kind"), "request" | "carry" | "state"))
        {
            return Err(Issue::incomplete("inconsistent review sequence or base"));
        }
        *seq += 1;
        let body = text(entry, "body");
        if body.chars().count() > 2000 || body.lines().count() > 15 {
            return Err(Issue::incomplete("review body exceeds action limits"));
        }
        if entry["kind"] == "comment" {
            let count = comments.entry(head).or_insert(0usize);
            *count += 1;
            total_comments += 1;
            // Older histories restart at c1 per head. Once the sequences diverge
            // and the writer uses the Change total, require it from then on.
            let id = text(entry, "id");
            let global = id == format!("c{total_comments}");
            continuous |= global && total_comments != *count;
            if *count > 300 || (!global && (continuous || id != format!("c{count}"))) {
                return Err(Issue::incomplete("review comment IDs or count are invalid"));
            }
        }
    }
    Ok(entries)
}

fn commit(
    repo: &gix::Repository,
    tree: ObjectId,
    parents: Vec<ObjectId>,
    message: String,
) -> Result<ObjectId> {
    let config = repo.config_snapshot();
    for key in [
        "author.name",
        "author.email",
        "committer.name",
        "committer.email",
    ] {
        if config.string(key).is_some() {
            return Err(Issue::new(
                1,
                "overridden-git-identity",
                "Git author or committer settings override the configured user identity",
            ));
        }
    }
    let (name, email) = crate::replay::configured_user(repo).ok_or_else(|| {
        Issue::new(
            1,
            "missing-git-identity",
            "Git needs configured user.name and user.email",
        )
    })?;
    let author = gix::actor::Signature {
        name,
        email,
        time: gix::date::Time::now_local_or_utc(),
    };
    Ok(repo
        .write_object(&gix::objs::Commit {
            tree,
            parents: parents.into(),
            author: author.clone(),
            committer: author,
            encoding: None,
            message: message.into(),
            extra_headers: Vec::new(),
        })?
        .detach())
}

fn write(repo: &gix::Repository, previous: Option<ObjectId>, entry: &Value) -> Result<ObjectId> {
    let empty = repo.write_object(gix::objs::Tree::default())?.detach();
    let prior = match previous {
        Some(id) => id,
        None => commit(repo, empty, Vec::new(), ROOT.into())?,
    };
    let tree = if inline(text(entry, "kind")) {
        let content: Map<String, Value> = entry
            .as_object()
            .unwrap()
            .iter()
            .filter(|(key, _)| INLINE.contains(&key.as_str()))
            .map(|(key, val)| (key.to_owned(), val.to_owned()))
            .collect();
        let bytes = serde_json::to_vec(&content)?;
        if bytes.len() as u64 > MAX_RECORD {
            return Err(Issue::incomplete("inline finding exceeds 16 KiB"));
        }
        let blob = repo.write_blob(&bytes)?.detach();
        repo.write_object(&gix::objs::Tree {
            entries: vec![gix::objs::tree::Entry {
                mode: gix::objs::tree::EntryKind::Blob.into(),
                filename: "comments.json".into(),
                oid: blob,
            }],
        })?
        .detach()
    } else {
        empty
    };
    let head = oid(text(entry, "head")).ok_or_else(|| Issue::incomplete("invalid review head"))?;
    let base = oid(text(entry, "base")).ok_or_else(|| Issue::incomplete("invalid review base"))?;
    let parents = if head == base {
        vec![prior, head]
    } else {
        vec![prior, head, base]
    };
    let message = message(entry);
    if message.len() as u64 > MAX_RECORD / 2 {
        return Err(Issue::incomplete("review message exceeds limit"));
    }
    commit(repo, tree, parents, message)
}

pub(super) fn append(
    ctx: &crate::change::store::Ctx,
    change: &str,
    mut entry: Value,
    saved: Option<(ObjectId, ObjectId)>,
    verify: impl Fn(&[&Value], &[Value]) -> Result<()>,
) -> Result<Value> {
    let name = ref_name(change);
    let inherited = entry
        .as_object_mut()
        .and_then(|fields| fields.remove("inheritance"))
        .filter(|value| !value.is_null());
    let subject = format!("change:{change}");
    let head = text(&entry, "head").to_owned();
    let head_ref = format!("{}{change}/", crate::change::store::LIVE);
    let saved_head = format!("{head_ref}head");
    let saved_meta = format!("{head_ref}meta");
    for _ in 0..8 {
        if let Some((head, meta)) = saved {
            if ctx.reference(&saved_head)? != Some(head)
                || ctx.reference(&saved_meta)? != Some(meta)
            {
                return Err(Issue::new(
                    1,
                    "review-head-moved",
                    "the saved Change head or metadata changed before posting",
                ));
            }
        }
        let previous = tip(ctx, change)?;
        let history = read(&ctx.repo, change, previous)?;
        if history.len() >= LIMIT {
            return Err(Issue::incomplete("review history reached 1000 actions"));
        }
        let entries: Vec<_> = history
            .iter()
            .filter(|old| text(old, "head") == head)
            .collect();
        if entries
            .first()
            .is_some_and(|first| first["base"] != entry["base"])
        {
            return Err(Issue::new(
                1,
                "review-range-conflict",
                "patch set already has a different review base",
            ));
        }
        if entries.is_empty()
            && inherited.is_none()
            && !matches!(text(&entry, "kind"), "request" | "carry" | "state")
        {
            return Err(Issue::new(
                1,
                "unknown-head",
                "no review requested for this head",
            ));
        }
        verify(&entries, &history)?;
        let mut parent = previous;
        let prefix = entries.is_empty() && inherited.is_some();
        if prefix {
            if history.len() + 2 > LIMIT {
                return Err(Issue::incomplete("review history reached 1000 actions"));
            }
            let mut request = inherited.clone().unwrap();
            for key in [
                "v", "subject", "head", "base", "ps", "created", "author", "model",
            ] {
                if !entry[key].is_null() {
                    request[key] = entry[key].clone();
                }
            }
            request["kind"] = json!("request");
            request["seq"] = json!(1);
            if !valid(&request, &subject) {
                return Err(Issue::incomplete("invalid inherited request"));
            }
            parent = Some(write(&ctx.repo, previous, &request)?);
        }
        let record = ctx.load(change).map_err(|error| Issue::incomplete(error.message))?;
        let epoch = record.facts("target").filter(|row| row["why"] == "rebase").count();
        if epoch > 0 {
            entry["target_epoch"] = json!(epoch);
        }
        entry["seq"] = json!(entries.len() + 1 + usize::from(prefix));
        if entry["kind"] == "comment" {
            let count = entries
                .iter()
                .filter(|old| old["kind"] == "comment")
                .count();
            if count >= 300 {
                return Err(Issue::incomplete("patch set reached 300 comments"));
            }
            let total = history
                .iter()
                .filter(|old| old["kind"] == "comment")
                .count();
            entry["id"] = json!(format!("c{}", total + 1));
        }
        if !valid(&entry, &subject) {
            return Err(Issue::incomplete("invalid review action"));
        }
        let next = write(&ctx.repo, parent, &entry)?;
        let mut updates = vec![(name.clone(), previous, Some(next))];
        if let Some((head, meta)) = saved {
            updates.push((saved_head.clone(), Some(head), Some(head)));
            updates.push((saved_meta.clone(), Some(meta), Some(meta)));
            crate::journal::pause_point("before-review-post-refs");
        }
        match ctx.update_refs(&updates) {
            Ok(()) => return Ok(entry),
            Err(error) if error.code == "moved-since" => {}
            Err(error) => return Err(error.into()),
        }
    }
    Err(Issue::incomplete(
        "review changed during all eight append attempts",
    ))
}

#[cfg(test)]
mod tests {
    #[test]
    fn finding_numbers_span_the_history_limit() {
        assert!(super::finding("c301"));
        assert!(super::finding("c1000"));
        assert!(!super::finding("c1001"));
    }
}

#[cfg(test)]
mod changelog_cases {
    use super::*;
    #[test]
    fn changelog_only_on_requests_with_one_valid_field() {
        let mut row = json!({"v":1,"seq":1,"ps":1,"author":"coordinator","created":"2026-12-26T01:02:03Z",
            "kind":"request","state":"open","subject":"s","reviewers":[],"changelog":{"text":"a".repeat(2000)}});
        assert!(valid(&row, "s"));
        for bad in [
            json!({"text":"é".repeat(1001)}),
            json!({"text":"a\u{200b}b"}),
            json!({"text":"ok","secret":"draft"}),
        ] {
            row["changelog"] = bad;
            assert!(!valid(&row, "s"), "{row}");
        }
        row["kind"] = json!("state");
        row["changelog"] = json!({"skip":true});
        assert!(!valid(&row, "s"));
        row.as_object_mut().unwrap().remove("changelog");
        assert!(valid(&row, "s"));
    }
}
