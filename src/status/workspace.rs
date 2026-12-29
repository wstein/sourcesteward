//! Project the scan into the shared workspace model. The human report
//! keeps its display paths, ages and terminal escaping.
use super::*;
use stw_model::{repository as wire, Envelope, FilePath, Outcome, Repo, Time};

fn known(value: impl serde::Serialize) -> Value {
    json!({"state":"ok","value":value})
}

fn unavailable(why: &str) -> Value {
    json!({"state":"unknown","reason":why})
}

fn cause(class: crate::error::Class) -> &'static str {
    match class.word() {
        "unauthorized" => "unauthorized",
        "forbidden" => "forbidden",
        "rate-limited" => "rate-limited",
        "timeout" => "time-budget",
        _ => "failed",
    }
}

fn counters(c: &Counts, reason: &str, repo: Option<&RepoStatus>) -> Value {
    let source = |value: Source, key: &str, class: Option<crate::error::Class>| match value {
        Source::NoRemote => Value::Null,
        Source::NotRead => unavailable(reason),
        Source::Failed => unavailable(class.map_or("failed", cause)),
        Source::Read {
            open,
            sub,
            truncated,
        } => known(json!({"open":open,key:sub,"truncated":truncated})),
    };
    json!({"branches":{"local":c.branches_local,"remote":c.branches_remote},
        "worktrees":c.worktrees,"stashes":c.stash,
        "issues":source(c.issues,"bug",repo.map(|r|r.issue_error_class)),
        "pull_requests":source(c.prs,"bot",repo.map(|r|r.pr_error_class))})
}

fn hosting(s: &RepoStatus, reason: &str) -> (Value, Value, Value) {
    let Some(slug) = s.slug.as_deref() else {
        return (Value::Null, Value::Null, Value::Null);
    };
    let issues = if let Some(list) = &s.issue_list {
        let items=list.issues.iter().map(|issue|json!({
            "id":format!("{slug}#{}",issue.number),"number":issue.number,"title":issue.title,"url":issue.url,
            "updated":issue.updated_at,"labels":issue.labels,"assignees":issue.assignees
        })).collect::<Vec<_>>();
        known(json!({"items":items,"coverage":list.coverage}))
    } else if s.issue_error.is_some() {
        unavailable(cause(s.issue_error_class))
    } else {
        unavailable(reason)
    };
    let prs = if s.pr_read {
        let rows=s.prs.iter().map(|p|{
            let review=p.review.as_ref().map(|r|{
                let mut state=r.state.to_json();
                state["read_error"]=json!(r.problem);
                state
            });
            json!({"id":format!("{slug}!{}",p.number),"number":p.number,"title":p.title,
                "head":p.head,"base":(!p.base.is_empty()).then_some(&p.base),
                "draft":p.draft,"author":p.author,"merge_state":p.merge_state,
                "review":p.review.as_ref().map(|r|r.label()),"review_state":review,
                "hints":s.review_read.then(||status_review::hints(p)),
                "retarget":p.retarget.as_ref().map(|r|json!({"parent":r.parent,"target":r.target})),
                "retarget_reason":p.retarget_reason,"default_branch":(!p.default_branch.is_empty()).then_some(&p.default_branch)})
        }).collect::<Vec<_>>();
        known(
            json!({"items":rows,"review":s.review_read.then(||status_review::tally(&s.prs).json())}),
        )
    } else if s.pr_error.is_some() {
        unavailable(cause(s.pr_error_class))
    } else {
        unavailable(reason)
    };
    let ci = match &s.ci_main {
        Some(main) if main.class != "unknown" => {
            known(json!({"branch":main.branch,"commit":main.head,
            "class":main.class,"source":main.source}))
        }
        _ => {
            let why = s
                .ci_error
                .as_deref()
                .or_else(|| s.ci_main.as_ref()?.reason.as_deref());
            unavailable(match why {
                Some(e) if e.starts_with("forbidden") => "forbidden",
                Some(e) if e.contains("rate limit") => "rate-limited",
                Some(e) if e.contains("deadline") || e.contains("time budget") => "time-budget",
                Some(e) if e.contains("401") => "unauthorized",
                Some(_) => "failed",
                None => reason,
            })
        }
    };
    (issues, prs, ci)
}

fn files_error(s: &RepoStatus) -> Option<&'static str> {
    if s.error.is_some() || !s.changes.unreadable_submodules.is_empty() {
        Some("git-failed")
    } else if s.changes_unknown {
        Some("time-budget")
    } else {
        None
    }
}

fn files(s: &RepoStatus) -> Value {
    if let Some(reason) = files_error(s) {
        unavailable(reason)
    } else {
        known(
            json!({"staged":s.changes.staged,"unstaged":s.changes.unstaged,"untracked":s.changes.untracked,"conflicts":s.changes.conflicts}),
        )
    }
}

fn trees(s: &RepoStatus, main: &Path) -> Vec<Value> {
    let indexed = s
        .worktree_list
        .as_deref()
        .unwrap_or_default()
        .iter()
        .map(|w| (w.path.as_str(), w))
        .collect::<std::collections::BTreeMap<_, _>>();
    s.worktrees_report
        .as_array()
        .into_iter()
        .flatten()
        .map(|tree| {
            let mut item = tree["relative"].clone();
            let branch = tree["branch"].as_str();
            let kind = tree["kind"].as_str().unwrap_or("unknown");
            item["kind"] = json!(kind);
            item["change"] = tree["change_id"].clone();
            item["head"] = tree["head"].clone();
            item["branch"] = json!(branch.map(|b| format!("refs/heads/{b}")));
            item["detached"] = json!(branch.is_none() && !tree["head"].is_null());
            let listed = tree["path"].as_str().and_then(|path| indexed.get(path));
            item["files"] = if let Some(w) = listed {
                match w.dirty_count {
                    Some(n) => known(n),
                    None if w.unread => unavailable("time-budget"),
                    None => unavailable("unreadable"),
                }
            } else if let Some(n) = tree["dirty_count"].as_u64() {
                known(n)
            } else if kind == "main-checkout" {
                if s.checkout_path
                    .canonicalize()
                    .as_deref()
                    .unwrap_or(&s.checkout_path)
                    != main
                {
                    unavailable("not-read")
                } else if let Some(reason) = files_error(s) {
                    unavailable(reason)
                } else {
                    known(s.changes.dirty_paths + s.changes.untracked)
                }
            } else if kind == "missing" {
                unavailable("unreadable")
            } else if matches!(kind, "integration" | "unknown" | "change") {
                unavailable("time-budget")
            } else {
                unavailable("not-read")
            };
            item["unsaved"] = tree["unsaved"].clone();
            for field in ["last_used", "locked", "prunable"] {
                item[field] = tree[field].clone();
            }
            if let Some(w) = listed {
                item["locked"] = json!(w.locked);
                item["prunable"] = json!(w.prunable);
            }
            item
        })
        .collect()
}

fn hotspot(item: &Prediction) -> wire::Hotspot {
    let FilePath { path, path_bytes } = FilePath::from_bytes(&item.path);
    wire::Hotspot {
        path,
        path_bytes,
        count: item.count,
        kind: "predicted".into(),
        partial: item.partial,
    }
}

fn attention(s: &RepoStatus) -> Vec<String> {
    let mut result = Vec::new();
    for code in reasons(s) {
        let code = match code.as_str() {
            "changes-unknown" => "files-unknown",
            "edits-kept" => "unsaved",
            op if op.starts_with("operation:") => "operation",
            other => other,
        };
        if !result.iter().any(|r| r == code) {
            result.push(code.to_owned());
        }
    }
    result
}

/// The main checkout identifies the repository even when the caller
/// selected a linked checkout. Keep unreadable repository paths distinct.
pub fn checkout_key(path: &Path) -> PathBuf {
    main_path(repo::open(path).ok().as_ref(), path)
}

fn main_path(repo: Option<&gix::Repository>, path: &Path) -> PathBuf {
    repo.and_then(repo::worktrees::main_work_tree)
        .unwrap_or_else(|| path.canonicalize().unwrap_or_else(|_| path.to_path_buf()))
}

fn repo_row(
    s: &RepoStatus,
    root: &Path,
    reason: &str,
    notices: &mut Vec<stw_model::Notice>,
) -> crate::error::Result<wire::Repository> {
    let opened = repo::open(&s.checkout_path).ok();
    let main = main_path(opened.as_ref(), &s.checkout_path);
    let identity = FilePath::new(root, &main);
    let name = &identity.path;
    let branch = s.facts.branch.as_deref().map(|b| format!("refs/heads/{b}"));
    let default = opened.as_ref().and_then(|r| {
        s.facts.head?;
        if let Some(target) = repo::base_ref(r) {
            return Some(target.replacen("refs/remotes/origin/", "refs/heads/", 1));
        }
        ["refs/heads/main", "refs/heads/master"]
            .into_iter()
            .find(|rname| repo::resolve(r, rname).is_some())
            .map(str::to_owned)
    });
    let upstream = s.facts.upstream.full.as_ref().map(|target| {
        json!({"ref":target,"ahead":s.facts.ahead,"behind":s.facts.behind,"gone":s.facts.upstream.gone})
    });
    let open = &s.open_changes;
    let ids = open["items"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| row["id"].as_str())
        .collect::<Vec<_>>();
    let mut items = crate::change::local_review::status_items(
        &s.checkout_path,
        open["items"].as_array().map_or(&[][..], Vec::as_slice),
    );
    for id in ids {
        if !items.iter().any(|c| c.id.0 == id) {
            notices.push(stw_model::Notice {
                code: "unreadable-record".into(),
                source: "status".into(),
                repos: vec![Repo(name.clone())],
                changes: vec![stw_model::ChangeId(id.into())],
                count: Some(1),
                message: format!("cannot read Change {id}"),
            });
        }
    }
    set_change_repos(&mut items, &identity);
    let landed = if let Some(cause) = open["landed_unpushed_reason"].as_str() {
        unavailable(cause)
    } else if let Some(n) = open["landed_unpushed"].as_u64() {
        known(n)
    } else {
        unavailable("records-incomplete")
    };
    let (issues, prs, ci) = hosting(s, reason);
    let mut row = json!({
        "repo":name,"name":s.name,"state":if s.error.is_some(){"error"}else{"ok"},"error":s.error,"github":s.slug,
        "default_branch":default,"head":{"ref":branch,"commit":s.facts.head.map(|oid|oid.to_string())},"upstream":upstream,
        "files":files(s),"changes":{"total":open["count"],"phases":open["phases"].as_object().cloned().unwrap_or_default(),"items":items,"landed_unpushed":landed},
        "counts":counters(&counts_of(s),reason,Some(s)),"worktrees":trees(s,&main),
        "hotspots":s.hotspots.iter().map(hotspot).collect::<Vec<_>>(),
        "git_operation":s.op,"gitlink":s.pin.as_ref().map(|commit|json!({"commit":commit,"state":s.pinstate.unwrap_or("diverged-or-unknown")})),
        "fetch":s.fetch.json(),"oplog_hooks":s.oplog_hooks.as_ref().map(hooks_json),
        "broken_refs":s.broken_refs.iter().map(ref_health::Broken::json).collect::<Vec<_>>(),"cleared_refs":s.cleared_refs,
        "ci":ci,"issues":issues,"pull_requests":prs,"attention":attention(s),"edits":s.edits
    });
    if let Some(bytes) = &identity.path_bytes {
        row["repo_bytes"] = json!(bytes);
    }
    if let Some(stack) = &s.stack {
        row["stack"] = json!({"chain":stack.chain,"links":stack.links,"cycle_at":stack.cycle_at});
    }
    Ok(serde_json::from_value(row)?)
}

/// Construct the report before printing any JSON. Counts are read from the
/// same scan as the repository facts, including caught remote failures.
pub fn report(
    root: &str,
    gh: &GithubState,
    list: &[RepoStatus],
    notes: &[Notice],
    opts: &StatusOpts,
    stats: Option<Value>,
    mut rules: Value,
    rejected: Value,
    paths: &[PathBuf],
    scan: Option<&crate::status_all::ScanOpts>,
) -> Result<Envelope<wire::Workspace>> {
    let base = Path::new(root);
    let rel = |p: &Path| FilePath::new(base, p).path;
    let reason = if gh.note_code() == Some("no-token") {
        "github-no-token"
    } else {
        "not-read"
    };
    let mut notices = Vec::new();
    let mut repos = Vec::new();
    for s in list {
        let mut row = repo_row(s, base, reason, &mut notices)?;
        if !paths.is_empty() {
            row.kind = Some(if s.depth == 0 { "root" } else { "submodule" }.into());
            row.depth = Some(s.depth);
        }
        repos.push(row);
    }
    for n in notes {
        let keys = if let Some(path) = &n.repo_path {
            vec![Repo(FilePath::new(base, &checkout_key(path)).path)]
        } else {
            n.repos.iter().cloned().map(Repo).collect()
        };
        notices.push(stw_model::Notice {
            code: n.code.into(),
            message: n.message.clone(),
            source: n.source.into(),
            repos: keys,
            changes: vec![],
            count: Some(n.count as u64),
        });
    }
    let mut options = json!({"fetch":opts.fetch,"worktrees":opts.worktrees,"review":opts.review,
        "paths":paths.iter().map(|p|rel(&p.canonicalize().unwrap_or_else(|_|p.clone()))).collect::<Vec<_>>()});
    if let Some(scan) = scan {
        options["depth"] = json!(scan.depth);
        options["limit"] = json!(scan.limit);
        options["timeout"] = json!(scan.timeout_secs);
    }
    if let Some(path) = rules["path"].as_str() {
        rules["path"] = json!(rel(Path::new(path)));
    }
    let ago = rules["last_fetch_seconds_ago"].take();
    rules
        .as_object_mut()
        .expect("agent rules")
        .remove("last_fetch_seconds_ago");
    rules["last_fetch"] = json!(ago.as_i64().and_then(|secs| {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?
            .as_secs() as i64;
        Time::from_seconds(now.checked_sub(secs)?).ok()
    }));
    let data = wire::Workspace {
        root: root.into(),
        options: serde_json::from_value(options)?,
        engine: engine(),
        github: wire::Github {
            read: gh.client.is_some(),
            auth: gh.client.as_ref().map(|c| c.source.label().into()),
            note: gh.note.clone(),
        },
        summary: wire::Summary {
            total: list.len(),
            attention: repos.iter().filter(|r| !r.attention.is_empty()).count(),
        },
        totals: serde_json::from_value(counters(&totals(list), reason, None))?,
        repos,
        agent_rules: serde_json::from_value(rules)?,
        rejected_paths: serde_json::from_value(rejected)?,
        stats: stats.map(serde_json::from_value).transpose()?,
    };
    Ok(Envelope {
        schema_version: 5,
        command: "status".into(),
        outcome: Outcome::Shown,
        data: Some(data),
        writes: if opts.fetch && list.iter().any(|r| r.fetch.state == "ok") {
            vec!["local-ref".into()]
        } else {
            Vec::new()
        },
        operation: None,
        next: vec![],
        notices,
        error: None,
    })
}

fn set_change_repos(items: &mut [stw_model::change::ChangeItem], path: &FilePath) {
    for item in items {
        item.repo = Repo(path.path.clone());
        item.repo_bytes = path.path_bytes.clone();
    }
}

#[cfg(test)]
mod repo_identity_tests {
    use super::*;

    #[test]
    fn status_change_items_include_original_repository_bytes() {
        let fixture: Value =
            serde_json::from_str(include_str!("../../crates/stw-model/tests/change.json")).unwrap();
        let item: stw_model::change::ChangeItem =
            serde_json::from_value(fixture["data"]["change"].clone()).unwrap();
        let mut items = [item];
        set_change_repos(&mut items, &FilePath::from_bytes(b"repo-\xff"));
        let item = serde_json::to_value(&items[0]).unwrap();
        assert_eq!(item["repo"], "repo-�");
        assert_eq!(item["repo_bytes"], "cmVwby3/");
    }
}
