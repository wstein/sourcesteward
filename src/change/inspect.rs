//! Read the recorded Change independently of unsaved worktree edits.
use super::*;

pub mod inspection;

fn saved(ctx: &Ctx, id: Option<&str>) -> Result<Change> {
    let cid = match id {
        Some(id) => ctx.resolve(id)?,
        None => current_id(ctx)?,
    };
    ctx.load(&cid)
}

fn require_recorded_head(change: &Change) -> Result<()> {
    if change.moved_outside() {
        return Err(Refusal::new(
            "moved-since",
            format!("the head ref of {} moved outside stw", change.id),
            format!(
                "stw change save {} --expect-head {}",
                change.id, change.head
            ),
        ));
    }
    Ok(())
}

pub(super) fn path(ctx: &Ctx, id: &str) -> Result<Report> {
    let change = saved(ctx, Some(id))?;
    let Worktree::Ok { path, .. } = ctx.worktree_state(&change) else {
        return Err(Refusal::new(
            "missing-worktree",
            "no verified local worktree",
            format!("stw change show {}", change.id),
        ));
    };
    let path = path
        .to_str()
        .ok_or_else(|| Refusal::failed("worktree path is not UTF-8"))?;
    let mut report = Report::new("shown");
    report.field("id", json!(change.id));
    report.field("path", json!(path));
    report.text = format!("{path}\n");
    Ok(report)
}

pub(super) fn log(ctx: &Ctx, id: Option<&str>) -> Result<Report> {
    let change = saved(ctx, id)?;
    require_recorded_head(&change)?;
    let base = change.base()?;
    let mut report = Report::new("shown");
    let mut commits = Vec::new();
    for oid in crate::repo::range_commits(&ctx.repo, change.head, base)? {
        let commit = ctx.repo.find_commit(oid)?;
        let subject = commit.message()?.summary().to_string();
        report
            .text
            .push_str(&format!("{} {}\n", oid, display_text(&subject)));
        commits.push(json!({"oid":oid.to_string(),"subject":subject}));
    }
    report.field("id", json!(change.id));
    report.field("commits", json!(commits));
    Ok(report)
}

pub(super) fn diff(
    ctx: &Ctx,
    id: Option<&str>,
    since_review: bool,
    raw: bool,
    paths: Vec<String>,
) -> Result<Report> {
    let change = match id.map(address::parse).transpose()?.flatten() {
        Some(address) => address::read(ctx, &address)?,
        None => match id.map(|s| address::branch(ctx, s)).transpose()?.flatten() {
            Some(head) => {
                let found = lookup::locate(ctx, &head.to_string())?;
                let mut change = ctx.load(&found.change)?;
                require_recorded_head(&change)?;
                if !found.via.contains(&"record") {
                    return Err(Refusal::new(
                        "no-change",
                        "the branch head is not recorded as work of a Change",
                        "stw change list",
                    ));
                }
                change.head = head;
                change
            }
            None => {
                let change = saved(ctx, id)?;
                require_recorded_head(&change)?;
                change
            }
        },
    };
    use std::io::IsTerminal;
    if raw && std::io::stdout().is_terminal() {
        return Err(Refusal::usage(
            "raw-terminal",
            "raw patch bytes can contain terminal commands; redirect stdout to a file",
            format!("stw change diff {}", change.id),
        ));
    }
    let base = if since_review {
        local_review::reviewed_head(ctx, &change)?
    } else {
        change.base()?
    };
    let hex = |oid: ObjectId| {
        Hex40::parse(&oid.to_string())
            .ok_or_else(|| Refusal::failed("only SHA-1 repositories are supported"))
    };
    let output = git_runner::shared()
        .run(
            &ctx.top,
            Op::ChangeDiff {
                base: hex(base)?,
                head: hex(change.head)?,
                paths,
            },
        )
        .map_err(|error| Refusal::failed(error.to_string()))?;
    let mut report = Report::new("shown");
    if raw {
        report.patch = Some(output.stdout);
        return Ok(report);
    }
    let patch = String::from_utf8_lossy(&output.stdout);
    match &patch {
        std::borrow::Cow::Borrowed(text) => {
            report.field("encoding", json!("utf-8"));
            report.field("diff", json!(text));
        }
        std::borrow::Cow::Owned(_) => {
            use base64::Engine;
            report.field("encoding", json!("base64"));
            let encoded = base64::engine::general_purpose::STANDARD.encode(&output.stdout);
            report.field("diff", Value::String(encoded));
        }
    }
    // A pipe can feed a pager. Only the explicit raw mode bypasses display escaping.
    for ch in patch.chars() {
        if (ch.is_control() && !matches!(ch, '\n' | '\t')) || crate::github::reads::is_invisible(ch)
        {
            report.text.extend(ch.escape_default());
        } else {
            report.text.push(ch);
        }
    }
    report.field("id", json!(change.id));
    report.field("from", json!(base.to_string()));
    report.field("head", json!(change.head.to_string()));
    Ok(report)
}
