//! Read the recorded Change independently of unsaved worktree edits.
use super::*;

fn saved(ctx: &Ctx, id: Option<&str>) -> Result<Change> {
    let cid = match id {
        Some(id) => ctx.resolve(id)?,
        None => current_id(ctx)?,
    };
    ctx.load(&cid)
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
    paths: Vec<String>,
) -> Result<Report> {
    let change = saved(ctx, id)?;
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
    report.text = String::from_utf8_lossy(&output.stdout).into_owned();
    report.field("id", json!(change.id));
    report.field("from", json!(base.to_string()));
    report.field("head", json!(change.head.to_string()));
    report.field("diff", json!(report.text));
    Ok(report)
}
