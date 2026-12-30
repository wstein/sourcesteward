//! Change overview, descriptions and detailed display.
use super::*;
use std::fmt::Write as _;
use std::time::{Duration, Instant};

fn unsaved_text(change: &Value) -> String {
    let commits = change["unsaved_commits"].as_u64();
    let files = change["unsaved_files"].as_u64();
    let head_moved = commits == Some(0) && change["unsaved_head"].is_string();
    if commits == Some(0) && files == Some(0) && !head_moved {
        return "no".into();
    }
    if commits.is_none() && files.is_none() {
        return "unknown".into();
    }
    let mut parts = Vec::new();
    // A worktree can move backwards without adding commits, even when it is also dirty.
    if head_moved {
        parts.push("head moved".into());
    }
    for (count, singular, plural) in [(commits, "commit", "commits"), (files, "file", "files")] {
        match count {
            Some(0) => {}
            Some(1) => parts.push(format!("1 {singular}")),
            Some(n) => parts.push(format!("{n} {plural}")),
            None => parts.push(format!("{plural} unknown")),
        }
    }
    parts.join(", ")
}

/// The fields of one change, the same in every command.
pub(super) fn describe(ctx: &Ctx, change: &Change) -> Result<Value> {
    let worktree = ctx.worktree_state(change);
    let unsaved = match &worktree {
        Worktree::Ok { admin, .. } if !change.closed => {
            ctx.head_of(admin)?.0.filter(|head| *head != change.head)
        }
        _ => None,
    };
    let mut predecessors: Vec<Value> = change
        .facts("edge")
        .filter(|e| e["kind"] != "commit")
        .map(|e| e["old"].clone())
        .collect();
    predecessors.extend(change.facts("kept").map(|f| f["v"].clone()));
    predecessors.extend(change.facts("discarded").map(|f| f["v"].clone()));
    let labels = change.labels();
    Ok(json!({
        "id": change.id,
        "labels": labels.labels(),
        "warnings": labels.warnings(),
        "work_item": change.work_item(),
        "topic": change.topic(),
        "follows": follows::json(ctx, change),
        "postponed": change.postponed_json(),
        "name": change.name(),
        "status": change.status(),
        "base": change.base()?.to_string(),
        "head": change.head.to_string(),
        "target": super::defaults::recorded(ctx, change)?,
        "target_assumed": change.facts("target").last().is_none_or(|fact| fact["why"] == "assumed"),
        "first_commit": change.value("first"),
        "predecessors": predecessors,
        "worktree": ctx.worktree_of(change).map(|p| p2s(&p)),
        "worktree_state": if change.closed && change.status() == "landed" && matches!(worktree, Worktree::Ok { .. }) { "landed" } else { worktree.label() },
        "slot": change.slot(),
        "unsaved_head": unsaved.map(|u| u.to_string()),
        "published": change.published(),
        "claim": claim::claim_json(ctx, &change.id),
        "author": author::author_json(change),
        "reason": change
            .closed
            .then(|| change.facts("closed").last().and_then(|f| f["reason"].as_str()))
            .flatten(),
    }))
}

/// Mask controls when using a record value or commit subject in another command or structured output.
pub(super) fn printable(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { '?' } else { c })
        .collect()
}

/// Escape control and invisible format characters in a stored value shown as text.
pub(crate) fn display_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_control() {
            out.push('?');
        } else if crate::github::reads::is_invisible(c) {
            let _ = write!(out, "\\u{{{:x}}}", c as u32);
        } else {
            out.push(c);
        }
    }
    out
}

pub(super) fn overview(
    ctx: &Ctx,
    all: bool,
    labels: &[String],
    wi: Option<&str>,
    topic: Option<&str>,
) -> Result<Report> {
    meta::validate(wi, topic)?;
    for value in labels {
        label::validate(value)?;
    }
    let mut report = Report::new("shown");
    let mut changes = Vec::new();
    let mut findings: Vec<Value> = Vec::new();
    let mut read_errors = std::collections::BTreeSet::new();
    let mut find = |code: &str, id: &str, message: String| {
        // a record that cannot be read stops every Change that looks at it: one finding says so
        if code == "unreadable-record" && !read_errors.insert(message.clone()) {
            return;
        }
        findings.push(json!({"code": code, "id": id, "message": message}));
    };
    let mut invalid_conflict = false;
    let live = ctx.ids(LIVE)?;
    let mut ids: Vec<&String> = live.iter().collect();
    let closed = ctx.ids(CLOSED)?;
    let default_tips = defaults::default_names(ctx)
        .and_then(|names| {
            // a rebase onto a fetched main that is ahead of the local one brings no commits of the change
            let mut tips = defaults::default_tips(ctx, &names)?;
            tips.extend(defaults::remote_default_tips(ctx, &names)?);
            Ok(tips)
        })
        .ok();
    let index = shortid::Index::new(live.iter().cloned(), closed.iter().cloned());
    if all {
        ids.extend(closed.iter().filter(|c| !live.contains(*c)));
    }
    for cid in ids {
        let change = match ctx.load(cid) {
            Ok(change) => change,
            Err(e) => {
                find("unreadable-record", cid, e.message);
                continue;
            }
        };
        let mut doc = match describe(ctx, &change) {
            Ok(mut doc) => {
                doc["short_id"] = json!(index.short(&change.id));
                doc
            }
            Err(e) => {
                find("unreadable-record", cid, e.message);
                continue;
            }
        };
        let mut worktree_head = None;
        let mut worktree_path = None;
        if !change.closed {
            if change.moved_outside() {
                find(
                    "moved-since",
                    cid,
                    format!("the head ref of {cid} moved outside stw"),
                );
            }
            match ctx.worktree_state(&change) {
                Worktree::Ok { admin, path } => {
                    let (head, branch) = ctx.head_of(&admin)?;
                    worktree_head = head;
                    if let Some(branch) = branch {
                        find(
                            "worktree-on-branch",
                            cid,
                            format!("{} is on {branch}; worktrees stay detached", path.display()),
                        );
                    }
                    worktree_path = Some(path);
                    if doc["unsaved_head"].is_string() {
                        find(
                            "unsaved-commits",
                            cid,
                            format!("{cid} has commits that are not saved"),
                        );
                        report.next(format!("stw change save {cid}"), "record the new head");
                    }
                }
                state => find(
                    match state {
                        Worktree::Foreign => "worktree-foreign",
                        _ => "worktree-missing",
                    },
                    cid,
                    format!("{cid} has no usable worktree ({})", state.label()),
                ),
            }
        }
        if let Some(count) = doc["warnings"][0]["count"].as_u64() {
            find(
                "bad-label-fact",
                cid,
                format!("record of {cid}: {count} invalid label facts"),
            );
        }
        if meta::matches(&doc, wi, topic)
            && labels.iter().all(|value| {
                doc["labels"]
                    .as_array()
                    .is_some_and(|items| items.iter().any(|item| item.as_str() == Some(value)))
            })
        {
            let commits = if change.closed {
                Some(0)
            } else {
                worktree_head.and_then(|head| {
                    if head == change.head {
                        Some(0)
                    } else {
                        let mut excludes = default_tips.clone()?;
                        excludes.push(change.head);
                        crate::repo::range_commits_excluding(&ctx.repo, head, &excludes)
                            .ok()
                            .map(|commits| commits.len())
                    }
                })
            };
            if !change.closed {
                doc["conflicts"] = if invalid_conflict {
                    Value::Null
                } else {
                    match super::conflict_gate::open_paths(ctx, &change) {
                        Ok(paths) => json!(paths),
                        Err(error) => {
                            if error.code == "invalid-conflict-record" {
                                invalid_conflict = true;
                            }
                            find(error.code, cid, error.message);
                            Value::Null
                        }
                    }
                };
            }
            doc["behind"] = follows::behind(ctx, &change, &doc["follows"]);
            doc["unsaved_commits"] = json!(commits);
            let at = change.facts("base").next().and_then(|f| f["at"].as_u64());
            changes.push((at.unwrap_or(0), doc, worktree_path, change.closed));
        }
    }
    // a start that was interrupted leaves a marked worktree without a change
    if let Ok(admins) = fs::read_dir(ctx.common.join("worktrees")) {
        for admin in admins.flatten() {
            let lines = Ctx::marker(&admin.path());
            if let [kind, cid, ..] = lines.as_slice() {
                if kind == "stw-change" && !live.contains(cid) && !closed.contains(cid) {
                    find(
                        "worktree-without-change",
                        cid,
                        format!("a worktree of {} has no record", display_text(cid)),
                    );
                }
            }
        }
    }
    for cid in &closed {
        let unfinished = ctx.load(cid).ok().filter(|c| {
            c.local.contains_key("reopening") && ctx.worktree_of(c).is_some_and(|ws| ws.is_dir())
        });
        if unfinished.is_some() {
            find(
                "reopen-unfinished",
                cid,
                format!("a reopen did not finish; run `stw change reopen {cid}`"),
            );
        }
    }
    // postponed changes close the list
    let key = |doc: &Value| !doc["postponed"].is_null();
    changes.sort_by(|a, b| {
        (key(&a.1), a.0, a.1["id"].as_str()).cmp(&(key(&b.1), b.0, b.1["id"].as_str()))
    });
    // Just the rows displayed, with the same bounded concurrency and time budget as status.
    let dirs: Vec<_> = changes.iter().map(|(_, _, path, _)| path.clone()).collect();
    let dirty = local_review::dirty_files_in(&dirs, Instant::now() + Duration::from_secs(3));
    let changes: Vec<Value> = changes
        .into_iter()
        .zip(dirty)
        .map(|((_, mut doc, _, closed), files)| {
            doc["unsaved_files"] = if closed {
                json!(0)
            } else {
                files["count"].clone()
            };
            doc
        })
        .collect();

    let open = changes
        .iter()
        .filter(|c| live.contains(c["id"].as_str().unwrap_or("")))
        .count();
    let postponed = changes.iter().filter(|c| !c["postponed"].is_null()).count();
    let active = open - postponed;
    let text = &mut report.text;
    let _ = write!(
        text,
        "{active} open change{}",
        if active == 1 { "" } else { "s" }
    );
    if postponed > 0 {
        let _ = write!(text, ", {postponed} postponed");
    }
    if changes.len() > open {
        let _ = write!(text, ", {} closed", changes.len() - open);
    }
    text.push('\n');
    if !changes.is_empty() {
        let width = changes
            .iter()
            .map(|c| c["short_id"].as_str().map_or(0, str::len))
            .max()
            .unwrap_or(0)
            .max("ID".len());
        let unsaved: Vec<String> = changes.iter().map(unsaved_text).collect();
        let unsaved_width = unsaved
            .iter()
            .map(String::len)
            .max()
            .unwrap_or(0)
            .max("UNSAVED".len());
        let _ = writeln!(
            text,
            "\n{:<width$}  {:<9}  {:<7}  {:<unsaved_width$}  NAME",
            "ID", "STATE", "HEAD", "UNSAVED"
        );
        for (c, unsaved) in changes.iter().zip(&unsaved) {
            let field = |key: &str| c[key].as_str().unwrap_or("");
            let mut name = display_text(field("name"));
            if let Some(branch) = c["published"]["branch"].as_str() {
                let remote = c["published"]["remote"].as_str().unwrap_or("");
                let _ = write!(
                    name,
                    " -> {}/{}",
                    display_text(remote),
                    display_text(branch)
                );
            }
            name.push_str(&meta::tag(&c["work_item"], &c["topic"]));
            // only a stack needs saying: most changes follow the default branch
            if let Some(below) = c["follows"]["value"]
                .as_str()
                .filter(|_| c["follows"]["kind"] == "change")
            {
                let _ = write!(name, " (follows {})", display_text(index.short(below)));
            }
            if !c["behind"].is_null() && c["behind"]["state"] != "current" {
                let _ = write!(name, " ({})", follows::distance_text(c));
            }
            if c.get("conflicts") == Some(&Value::Null) {
                name.push_str(" (conflicts unknown)");
            } else if c["conflicts"]
                .as_array()
                .is_some_and(|paths| !paths.is_empty())
            {
                name.push_str(" (in conflict)");
            }
            let resting = c["postponed"]["reason"].as_str();
            if let Some(reason) = resting {
                let _ = write!(name, " (postponed: {})", display_text(reason));
            }
            let _ = writeln!(
                text,
                "{:<width$}  {:<9}  {:<7}  {unsaved:<unsaved_width$}  {name}",
                field("short_id"),
                display_text(if resting.is_some() {
                    "postponed"
                } else {
                    field("status")
                }),
                &field("head")[..7],
            );
        }
    }
    if !findings.is_empty() {
        text.push_str("\nfindings\n");
        for finding in &findings {
            let _ = writeln!(
                text,
                "  {}",
                display_text(finding["message"].as_str().unwrap_or(""))
            );
        }
    }
    if let Some(first) = changes.first().and_then(|c| c["id"].as_str()) {
        report.next(format!("stw change show {first}"), "details of one change");
    }
    report.next(
        "stw change start --name \"<what the change does>\"",
        "a new change and its worktree",
    );
    report.field("changes", Value::Array(changes));
    report.field("findings", Value::Array(findings));
    Ok(report)
}

pub(super) fn show(ctx: &Ctx, typed: &str, json: bool) -> Result<Report> {
    let address = address::parse(typed)?;
    let found = if let Some(head) = address::branch(ctx, typed)? {
        Some(lookup::locate(ctx, &head.to_string())?)
    } else {
        match lookup::classify(address.as_ref().map_or(typed, |a| a.id))? {
            lookup::Query::Id => None,
            lookup::Query::Hash(hex) => Some(lookup::locate(ctx, &hex)?),
        }
    };
    let cid = match &found {
        Some(found) => found.change.clone(),
        None => ctx.resolve(address.as_ref().map_or(typed, |a| a.id))?,
    };
    let actual = ctx.load(&cid)?;
    let unsaved = describe(ctx, &actual)?["unsaved_head"].clone();
    let change = match &address {
        Some(a) => local_review::addressed(ctx, actual, a)?,
        None => actual,
    };
    let mut doc = describe(ctx, &change)?;
    doc["unsaved_head"] = unsaved;
    doc["behind"] = follows::behind(ctx, &change, &doc["follows"]);
    let short_id = shortid::Index::load(ctx)?.short(&change.id).to_string();
    doc["short_id"] = json!(short_id);
    if address.is_some() {
        doc["address"] = json!(typed);
    }
    // Schema 5 reads the same conflict state as review status, including
    // unknown paths and the gate that makes the record unreadable.
    if !json {
        doc["conflicts"] = json!(super::conflict_gate::open_paths(ctx, &change)?);
    }
    let label_state = change.labels();
    let facts = |kinds: &[&str]| -> Vec<Value> {
        change.meta["facts"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
            .filter(|(index, f)| {
                kinds.iter().any(|k| f["k"] == *k)
                    && (f["k"] != "label" || label_state.accepted.contains(index))
            })
            .map(|(_, f)| f.clone())
            .collect()
    };
    doc["edges"] = Value::Array(facts(&["edge"]));
    doc["history"] = Value::Array(facts(&[
        "name",
        "status",
        "published",
        "closed",
        "restored",
        "label",
        "wi",
        "topic",
        "target",
        "follows",
        "postponed",
    ]));

    if change.closed {
        if let Some(entry) = change
            .facts("closed")
            .last()
            .and_then(|fact| fact.get("changelog"))
        {
            doc["changelog"] = entry.clone();
        }
    }
    let discarded: Vec<Value> = change.facts("discarded").map(|f| f["v"].clone()).collect();
    doc["discarded"] = json!(discarded);

    let mut report = Report::new("shown");
    let text = &mut report.text;
    if let Some(found) = &found {
        let head = change.head.to_string();
        let sha = found.commit.id.to_string();
        let is_head = found.commit.id == change.head;
        let role = match (found.via.contains(&"record"), is_head) {
            (true, true) => "the head of the change".to_string(),
            (true, false) => format!(
                "an earlier commit of the change; the head is {}",
                short(&head)
            ),
            (false, _) => format!(
                "names the change in its trailer Stw-Id; the record does not list it (the head is {})",
                short(&head)
            ),
        };
        let _ = writeln!(text, "commit {}  {:?}", short(&sha), found.commit.subject);
        let _ = writeln!(text, "  {role}");
        for (other, has_record) in &found.other_trailers {
            let _ = writeln!(
                text,
                "  its trailer names {other}, {}",
                if *has_record {
                    "which does not list it"
                } else {
                    "for which no record can be read"
                }
            );
        }
        if !found.unreadable.is_empty() {
            let _ = writeln!(
                text,
                "  unreadable records: {}",
                found.unreadable.join(", ")
            );
        }
        report.field(
            "lookup",
            json!({
                "query": typed,
                "kind": "hash",
                "commit": sha,
                "subject": found.commit.subject,
                "via": found.via,
                "trailer_ids": found.commit.trailer_ids,
                "is_head": is_head,
                "head": head,
                "unreadable": found.unreadable,
            }),
        );
    }
    let text = &mut report.text;
    let _ = writeln!(text, "change {short_id} (a change id, not a commit)");
    let _ = writeln!(text, "  {:<15} {}", "id", change.id);
    if let Some(entry) = doc.get("changelog") {
        let _ = writeln!(
            text,
            "  {:<15} {}",
            "changelog",
            super::changelog::display(entry)
        );
    }
    for key in [
        "name",
        "work_item",
        "topic",
        "status",
        "base",
        "head",
        "first_commit",
        "worktree",
        "worktree_state",
        "unsaved_head",
        "slot",
        "reason",
    ] {
        if let Some(value) = doc[key].as_str().filter(|v| !v.is_empty()) {
            let _ = writeln!(text, "  {key:<15} {}", display_text(value));
        }
        if key == "topic" {
            let assumed = if doc["target_assumed"] == true {
                " (assumed)"
            } else {
                ""
            };
            let _ = writeln!(
                text,
                "  {:<15} {}{assumed}",
                "target",
                printable(doc["target"].as_str().unwrap_or("unknown"))
            );
            if let Some(line) = follows::line(&doc["follows"]) {
                let _ = write!(text, "  {:<15} {line}", "follows");
                if !doc["behind"].is_null() {
                    let _ = write!(text, " ({})", follows::distance_text(&doc));
                }
                text.push('\n');
            }
        }
        if key == "name" {
            let mut names: Vec<&str> = change
                .facts("name")
                .filter_map(|f| f["v"].as_str())
                .collect();
            names.pop();
            for name in names {
                let _ = writeln!(text, "  {:<15} {}", "earlier name", display_text(name));
            }
            if let Some(agent) = doc["author"]["actor"].as_str() {
                let model = doc["author"]["model"].as_str();
                let model =
                    model.map_or_else(String::new, |model| format!(" ({})", display_text(model)));
                let _ = writeln!(text, "  {:<15} {}{model}", "author", display_text(agent));
            }
        }
        if key == "status" {
            if let Some(state) = change.postponed() {
                let by = state
                    .by
                    .map_or_else(String::new, |by| format!(" by {}", display_text(by)));
                let _ = writeln!(
                    text,
                    "  {:<15} {} (since {}{by})",
                    "postponed",
                    display_text(state.reason),
                    crate::lint_pr_cmd::rfc3339_utc(i64::try_from(state.since).unwrap_or(0))
                );
            }
            let values = label_state.labels();
            let _ = writeln!(text, "  {:<15} {}", "labels", values.join(" "));
        }
    }
    let conflicted: Vec<String> = doc["conflicts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(display_text)
        .map(|path| path.to_string())
        .collect();
    if !conflicted.is_empty() {
        let _ = writeln!(text, "  {:<15} {}", "conflict in", conflicted.join(", "));
    }
    if label_state.invalid > 0 {
        let _ = writeln!(
            text,
            "  warning: {} invalid label facts",
            label_state.invalid
        );
    }
    let predecessors: Vec<String> = doc["predecessors"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|sha| {
            let gone = discarded.iter().any(|d| d == sha);
            let mark = if gone { " (discarded)" } else { "" };
            format!("{}{mark}", short(sha))
        })
        .collect();
    if !predecessors.is_empty() {
        let _ = writeln!(text, "  {:<15} {}", "predecessors", predecessors.join(" "));
    }
    if let Some(branch) = doc["published"]["branch"].as_str() {
        let _ = writeln!(
            text,
            "  {:<15} {}/{} at {}",
            "published",
            display_text(doc["published"]["remote"].as_str().unwrap_or("")),
            display_text(branch),
            short(doc["published"]["sha"].as_str().unwrap_or(""))
        );
    }
    if change.status() == "landed" {
        if let Some(closed) = change.facts("closed").last() {
            match closed["review_evidence"]["votes"].as_array() {
                Some(votes) if votes.is_empty() => {
                    let _ = writeln!(text, "  {:<15} none used", "landing review");
                }
                Some(votes) => {
                    for vote in votes {
                        let reviewer = display_text(vote["reviewer"].as_str().unwrap_or("unknown"));
                        let ps = vote["patch_set"].as_u64().unwrap_or(0);
                        let chain = vote["chain"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(Value::as_u64)
                            .map(|n| n.to_string())
                            .collect::<Vec<_>>()
                            .join(" -> ");
                        let suffix = if chain.contains(" -> ") {
                            format!(" (carry {chain})")
                        } else {
                            String::new()
                        };
                        let _ = writeln!(
                            text,
                            "  {:<15} {reviewer} (patch set {ps}){suffix}",
                            "landing review"
                        );
                    }
                }
                None => {
                    let _ = writeln!(text, "  {:<15} not recorded", "landing review");
                }
            }
            match closed["checks"].as_array() {
                Some(checks) if checks.is_empty() => {
                    let _ = writeln!(text, "  {:<15} none run", "landing checks");
                }
                Some(checks) => {
                    for check in checks {
                        let _ = writeln!(
                            text,
                            "  {:<15} {} at {}",
                            "landing check",
                            display_text(check["command"].as_str().unwrap_or("")),
                            short(check["commit"].as_str().unwrap_or(""))
                        );
                    }
                }
                None => {
                    let _ = writeln!(text, "  {:<15} not recorded", "landing checks");
                }
            }
        }
    }
    if doc["unsaved_head"].is_string() {
        report.next(
            format!("stw change save {}", change.id),
            "record the new head",
        );
    }
    report.field("change", doc);
    Ok(report)
}
