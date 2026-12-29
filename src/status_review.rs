//! `stw status --review`: the review state of the open pull requests, read from their comments.
//!
//! One comment read per pull request (`github::reads` list read under the default `Budget`), at most
//! `MAX_PARALLEL` at a time and at most `REVIEW_LIMIT` pull requests per run (Go: the detail limit of 200), in
//! repository order, newest pull request first. The state is the M3 state (`review::evaluate_read`): a read that
//! failed, was denied, was cut by a bound or hit the `--timeout` is `unknown`, never a verdict. Trust: the
//! logins of the comments whose `author_association` is OWNER, MEMBER or COLLABORATOR (the trust rule of Go);
//! the comments of other authors are findings and never decide.
//!
//! Hints: `clear-not-ready` and `base-not-default` use the open pull request list.
//! `parent-merged-retarget` reads bounded closed pull requests for each stack parent branch.
//!
//! Text from the forge (logins, the cut line of a variant) is escaped before it is printed or put into JSON.
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

use crate::github::reads::{escape_untrusted, Budget, ClosedParent, Comment, Observed, Read};
use crate::github::{Client, OpenPr};
use crate::output::jopt;
use crate::repo::{par_map, MAX_PARALLEL};
use crate::review::{self, Evidence, Line, PrRef, ReviewState, Scope, Status, Verdict};
use crate::status::{escape_for_text, Notice, RepoStatus};

/// Hint: CLEAR (or carried) for the head, but the pull request is a draft (Go `clear-not-ready`).
pub const HINT_CLEAR_NOT_READY: &str = "clear-not-ready";
/// Hint: the target branch is not the default branch of the repository (Go `base-not-default`).
pub const HINT_BASE_NOT_DEFAULT: &str = "base-not-default";
/// Hint: the parent of a stacked PR merged; propose its target branch.
pub const HINT_PARENT_MERGED_RETARGET: &str = "parent-merged-retarget";

#[derive(Clone, Debug)]
pub struct Retarget {
    pub parent: u64,
    pub target: String,
}

fn stacked(p: &OpenPr) -> bool {
    !p.base.is_empty() && !p.default_branch.is_empty() && p.base != p.default_branch
}

fn open_parent(branch: &str, slug: &str, prs: &[OpenPr]) -> bool {
    prs.iter()
        .any(|other| other.head == branch && other.head_repo.eq_ignore_ascii_case(slug))
}

fn candidate(p: &OpenPr, slug: &str, prs: &[OpenPr]) -> bool {
    stacked(p) && !open_parent(&p.base, slug, prs)
}

/// Bound both the depth of a stack and the number of distinct closed-branch lists per repository.
const RETARGET_DEPTH: usize = 8;
const RETARGET_READ_LIMIT: usize = 32;

fn proposed_target(
    p: &OpenPr,
    slug: &str,
    prs: &[OpenPr],
    mut read: impl FnMut(&str) -> Read<ClosedParent>,
) -> Result<Option<Retarget>, String> {
    let mut branch = p.base.clone();
    let mut sha = p.base_sha.clone();
    let mut first_parent = None;
    let mut seen = BTreeSet::new();
    for _ in 0..RETARGET_DEPTH {
        if branch.is_empty() || branch == p.head || !seen.insert(branch.clone()) {
            return Err("merged parent chain has an empty target, self-reference or cycle".into());
        }
        if branch == p.default_branch || open_parent(&branch, slug, prs) {
            return Ok(first_parent.map(|parent| Retarget {
                parent,
                target: branch,
            }));
        }
        let Read::Observed(observed) = read(&branch) else {
            return Err("closed parent history could not be read".into());
        };
        // Partial history can support an exact commit match, but not a branch-only match.
        if !observed.is_complete() && !is_hex40(&sha) {
            return Err("partial parent history without a full base commit".into());
        }
        let same_branch = |parent: &&ClosedParent| {
            parent.head_ref == branch && parent.head_repo.eq_ignore_ascii_case(slug)
        };
        let merged = || {
            observed
                .items
                .iter()
                .filter(same_branch)
                .filter(|parent| parent.merged)
        };
        let mut matching = merged().filter(|parent| sha.is_empty() || parent.head_sha == sha);
        let Some(parent) = matching.next() else {
            if !observed.is_complete() {
                return Err("partial parent history: base commit match not established".into());
            }
            let mut candidates = merged();
            if let Some(parent) = candidates.next() {
                if candidates.next().is_none() {
                    if let Some(first) = first_parent {
                        return Err(format!(
                            "parent #{first} merged; ancestor #{} does not match the base commit",
                            parent.number
                        ));
                    }
                    return Err(format!(
                        "merged parent #{} does not match the base commit",
                        parent.number
                    ));
                }
                return Err("no merged parent matches the base commit".into());
            }
            // No evidence that this branch still exists. Do not propose it as a target.
            return Err(if first_parent.is_some() {
                "merged parent target is not a known open or default branch".into()
            } else {
                "no merged parent matches the base branch".into()
            });
        };
        if matching.next().is_some() {
            return Err("multiple merged parents match the base branch and commit".into());
        }
        if first_parent.is_none() {
            first_parent = Some(parent.number);
        }
        branch = parent.base_ref.clone();
        sha = parent.base_sha.clone();
        // The last permitted parent may point at an already known live target.
        if branch == p.default_branch && branch != p.head {
            return Ok(first_parent.map(|parent| Retarget {
                parent,
                target: branch,
            }));
        }
    }
    Err("merged parent chain exceeds the depth limit".into())
}

type RetargetOutcome = Result<Option<Retarget>, String>;

fn read_retargets(s: &RepoStatus, gh: &Client) -> (Vec<(usize, RetargetOutcome)>, Option<String>) {
    let Some(slug) = s.slug.as_deref().filter(|_| s.review_read) else {
        return (vec![], None);
    };
    let mut reads = BTreeMap::<String, Read<ClosedParent>>::new();
    let started = Instant::now();
    let budget = Budget::default();
    let mut problem = None;
    let mut targets = Vec::new();
    for (i, p) in s
        .prs
        .iter()
        .enumerate()
        .filter(|(_, p)| candidate(p, slug, &s.prs))
    {
        let target = proposed_target(p, slug, &s.prs, |branch| {
            if let Some(read) = reads.get(branch) {
                return read.clone();
            }
            let remaining = budget.time.saturating_sub(started.elapsed());
            let read = if remaining.is_zero() {
                Read::Failed("closed parent branch time budget reached".into())
            } else if reads.len() >= RETARGET_READ_LIMIT {
                Read::Failed("closed parent branch read limit reached".into())
            } else if gh.rate_limited() {
                Read::Failed("rate limit reached".into())
            } else {
                let branch_budget = Budget {
                    time: remaining,
                    ..budget.clone()
                };
                match gh.closed_parents(slug, branch, &branch_budget) {
                    Ok(read) => read,
                    Err(error) => Read::Failed(error.to_string()),
                }
            };
            if problem.is_none() {
                problem = match &read {
                    Read::NotFound => Some("closed pull requests not found (HTTP 404)".into()),
                    other => read_problem(other),
                };
            }
            if reads.len() < RETARGET_READ_LIMIT {
                reads.insert(branch.into(), read.clone());
            }
            read
        });
        targets.push((i, target));
    }
    (targets, problem)
}

pub fn retarget_json(p: &OpenPr) -> Value {
    p.retarget.as_ref().map_or(Value::Null, |r| {
        json!({
            "parent": r.parent, "target": esc_cut(&r.target, 200)
        })
    })
}

pub fn retarget_text(p: &OpenPr) -> Option<String> {
    p.retarget
        .as_ref()
        .map(|r| {
            format!(
                "hint {HINT_PARENT_MERGED_RETARGET}: parent #{} merged; proposed target {}",
                r.parent,
                esc_cut(&r.target, 200)
            )
        })
        .or_else(|| {
            p.retarget_reason
                .as_ref()
                .map(|reason| format!("retarget unavailable: {reason}"))
        })
}

/// Pull requests whose comments are read in one run (Go: `--limit` of the pulls cycle, default 200).
pub const REVIEW_LIMIT: usize = 200;

/// Findings shown per pull request in the `--long` text.
const SHOWN_FINDINGS: usize = 5;

/// The review state of one pull request and why its comment read was not complete.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrReview {
    pub state: ReviewState,
    /// None for a complete read; otherwise what was wrong (denied, not found, failed, cut, deadline).
    pub problem: Option<String>,
    /// The read was not started because GitHub had answered with a rate limit before (`problem` says so).
    pub skipped: bool,
}

impl PrReview {
    /// The status label of the JSON: `clear`, `clear-carried`, `findings`, `no-review`, `unverified-author`, `unknown`.
    pub fn label(&self) -> &'static str {
        self.state.status.label()
    }

    /// The label of the text: the same, `?` for `unknown`.
    pub fn text_label(&self) -> &'static str {
        match self.state.status {
            Status::Unknown => "?",
            s => s.label(),
        }
    }
}

fn trusted_logins(items: &[Comment]) -> Vec<&str> {
    items
        .iter()
        .filter(|c| matches!(c.association.as_str(), "OWNER" | "MEMBER" | "COLLABORATOR"))
        .map(|c| c.author.as_str())
        .collect()
}

fn read_problem<T>(read: &Read<T>) -> Option<String> {
    match read {
        Read::Observed(o) => o.incomplete.clone(),
        Read::Denied { message, .. } => Some(message.clone()),
        Read::NotFound => Some("the comments were not found (HTTP 404)".into()),
        Read::Failed(m) => Some(m.clone()),
    }
}

fn is_hex40(s: &str) -> bool {
    s.len() == 40 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The state of one pull request from the answer of its comment read.
pub fn evaluate(number: u64, head: &str, read: &Read<Comment>) -> PrReview {
    let trusted: Vec<&str> = match read {
        Read::Observed(o) => trusted_logins(&o.items),
        _ => vec![],
    };
    PrReview {
        state: review::evaluate_read(Scope::Pr(number), head, read, &trusted),
        problem: read_problem(read),
        skipped: false,
    }
}

/// The result of a read that was not started after a rate limit: `unknown`, never a verdict.
fn skipped(number: u64, head: &str) -> PrReview {
    let mut r = evaluate(number, head, &Read::Failed(RATE_LIMIT_SKIP.into()));
    r.skipped = true;
    r
}

const RATE_LIMIT_SKIP: &str =
    "not read: GitHub had reached the rate limit, no further comment read was started";

/// The hints of one pull request, in the order of Go (`reviewstate.Hints`), from data of the pull request list and its
/// review state and (when read) the merged parent. `clear-not-ready`: the state is `clear` or `clear-carried` and the pull request is a
/// draft. `base-not-default`: base and default branch are both known and differ (exact comparison, as in Go).
pub fn hints(p: &OpenPr) -> Vec<&'static str> {
    let mut v = Vec::new();
    let clear = p
        .review
        .as_ref()
        .is_some_and(|r| matches!(r.state.status, Status::Clear | Status::ClearCarried));
    if clear && p.draft {
        v.push(HINT_CLEAR_NOT_READY);
    }
    if stacked(p) {
        v.push(HINT_BASE_NOT_DEFAULT);
    }
    if p.retarget.is_some() {
        v.push(HINT_PARENT_MERGED_RETARGET);
    }
    v
}

/// The `--long` explanation of each hint, one line each; every branch name from the forge is escaped and cut.
pub fn hint_lines(p: &OpenPr) -> Vec<String> {
    hints(p)
        .into_iter()
        .filter(|h| *h != HINT_PARENT_MERGED_RETARGET)
        .map(|h| match h {
            HINT_CLEAR_NOT_READY => {
                format!(
                    "hint {h}: the review is CLEAR for the head, but the pull request is a draft"
                )
            }
            _ => format!(
                "hint {h}: the base is {}, the default branch is {}",
                esc_cut(&p.base, 100),
                esc_cut(&p.default_branch, 100)
            ),
        })
        .chain(retarget_text(p))
        .collect()
}

struct Job {
    repo: usize,
    pr: usize,
    slug: String,
    number: u64,
    head: String,
}

/// Read the review state of the open pull requests of `list` (the repositories whose pull request list was read).
/// Pull requests beyond `REVIEW_LIMIT` keep `review: None` (not read).
pub fn read_reviews(list: Vec<RepoStatus>, gh: &Client) -> Vec<RepoStatus> {
    let mut list = list;
    let mut jobs: Vec<Job> = Vec::new();
    for (ri, s) in list.iter_mut().enumerate() {
        let Some(slug) = s.slug.clone().filter(|_| s.error.is_none() && s.pr_read) else {
            continue;
        };
        s.review_read = true;
        for (pi, p) in s.prs.iter().enumerate() {
            if jobs.len() < REVIEW_LIMIT {
                jobs.push(Job {
                    repo: ri,
                    pr: pi,
                    slug: slug.clone(),
                    number: p.number,
                    head: p.head_sha.clone(),
                });
            }
        }
    }
    let results = par_map(&jobs, MAX_PARALLEL, |j| read_one(gh, j));
    for (j, r) in jobs.iter().zip(results) {
        list[j.repo].prs[j.pr].review = Some(r);
    }
    let targets = par_map(&list, MAX_PARALLEL, |s| read_retargets(s, gh));
    for (s, (targets, problem)) in list.iter_mut().zip(targets) {
        s.retarget_error = problem;
        for (i, target) in targets {
            match target {
                Ok(target) => s.prs[i].retarget = target,
                Err(reason) => s.prs[i].retarget_reason = Some(reason),
            }
        }
    }
    list
}

/// Read both sources so a failed or truncated source cannot hide a later verdict.
pub(crate) fn read_evidence(gh: &Client, slug: &str, number: u64) -> Read<Comment> {
    let budget = Budget::default();
    let mut comments = match gh.issue_comments(slug, number, &budget) {
        Ok(Read::Observed(comments)) if comments.is_complete() => comments,
        Ok(other) => return other,
        Err(error) => return Read::Failed(error.to_string()),
    };
    if gh.rate_limited() {
        return Read::Failed("GitHub reviews not read: rate limit reached".into());
    }
    let reviews = match gh.pr_reviews(slug, number, &budget) {
        Ok(Read::Observed(reviews)) => reviews,
        Ok(other) => return Read::Failed(format!("GitHub reviews not read: {}", other.state())),
        Err(error) => return Read::Failed(error.to_string()),
    };
    comments
        .items
        .extend(reviews.items.into_iter().filter_map(|review| {
            if !matches!(
                review.state.as_str(),
                "COMMENTED" | "APPROVED" | "CHANGES_REQUESTED"
            ) {
                return None;
            }
            let body = review::unescape(&review.body)?;
            let parsed = review::parse_body(&body, review.body_truncated);
            // GitHub binds a submission to its commit. Carry-over is attached to its destination.
            let claimed = match &parsed {
                review::Parsed::Line(review::Line::Review { head, .. }) => Some(head.as_str()),
                review::Parsed::Line(review::Line::Carried { to, .. }) => Some(to.as_str()),
                review::Parsed::Variant(_) => None,
                review::Parsed::NotReview => return None,
            };
            let commit = review.commit_id.as_deref()?;
            if claimed.is_some_and(|claimed| claimed != commit) {
                return None;
            }
            let submitted_at = review.submitted_at.unwrap_or_default();
            Some(Comment {
                submitted_review: true,
                id: review.id,
                author: review.author,
                author_type: review.author_type,
                association: review.association,
                created_at: submitted_at.clone(),
                updated_at: submitted_at,
                body: review.body,
                body_truncated: review.body_truncated,
            })
        }));
    Read::Observed(Observed {
        items: comments.items,
        pages: comments.pages + reviews.pages,
        incomplete: reviews.incomplete,
    })
}

fn read_one(gh: &Client, j: &Job) -> PrReview {
    // after a rate limit (any repository, any source) no further read starts; reads in flight end on their own
    if gh.rate_limited() {
        return skipped(j.number, &j.head);
    }
    if !is_hex40(&j.head) {
        return evaluate(
            j.number,
            &j.head,
            &Read::Failed("the head of the pull request is not a full lower-case commit id".into()),
        );
    }
    evaluate(j.number, &j.head, &read_evidence(gh, &j.slug, j.number))
}

/// The counts of the review states of the pull requests of one repository.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tally {
    pub clear: usize,
    pub clear_carried: usize,
    pub findings: usize,
    pub no_review: usize,
    pub unverified_author: usize,
    pub unknown: usize,
    pub not_read: usize,
    /// Pull requests with the hint `clear-not-ready`.
    pub clear_not_ready: usize,
    /// Pull requests with the hint `base-not-default`.
    pub base_not_default: usize,
    pub parent_merged_retarget: usize,
}

pub fn tally(prs: &[OpenPr]) -> Tally {
    let mut t = Tally::default();
    for p in prs {
        match p.review.as_ref().map(|r| r.state.status) {
            Some(Status::Clear) => t.clear += 1,
            Some(Status::ClearCarried) => t.clear_carried += 1,
            Some(Status::Findings) => t.findings += 1,
            Some(Status::NoReview) => t.no_review += 1,
            Some(Status::UnverifiedAuthor) => t.unverified_author += 1,
            Some(Status::Unknown) => t.unknown += 1,
            None => t.not_read += 1,
        }
        for h in hints(p) {
            match h {
                HINT_CLEAR_NOT_READY => t.clear_not_ready += 1,
                HINT_BASE_NOT_DEFAULT => t.base_not_default += 1,
                _ => t.parent_merged_retarget += 1,
            }
        }
    }
    t
}

impl Tally {
    pub fn json(&self) -> Value {
        json!({"states": {"clear": self.clear, "clear_carried": self.clear_carried, "findings": self.findings,
                          "no_review": self.no_review, "unverified_author": self.unverified_author,
                          "unknown": self.unknown},
               "hints": {"clear_not_ready": self.clear_not_ready, "base_not_default": self.base_not_default, "parent_merged_retarget": self.parent_merged_retarget},
               "not_read": self.not_read, "limit": REVIEW_LIMIT})
    }

    /// `reviews: 1 clear, 2 no-review, 1 ?, 3 not read (hints: 1 clear-not-ready)`; None without pull requests.
    pub fn text(&self) -> Option<String> {
        let parts: Vec<String> = [
            (self.clear, "clear"),
            (self.clear_carried, "clear-carried"),
            (self.findings, "findings"),
            (self.no_review, "no-review"),
            (self.unverified_author, "unverified-author"),
            (self.unknown, "?"),
            (self.not_read, "not read"),
        ]
        .iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, l)| format!("{n} {l}"))
        .collect();
        let hints: Vec<String> = [
            (self.clear_not_ready, HINT_CLEAR_NOT_READY),
            (self.base_not_default, HINT_BASE_NOT_DEFAULT),
            (self.parent_merged_retarget, HINT_PARENT_MERGED_RETARGET),
        ]
        .iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, l)| format!("{n} {l}"))
        .collect();
        let hints = if hints.is_empty() {
            String::new()
        } else {
            format!(" (hints: {})", hints.join(", "))
        };
        (!parts.is_empty()).then(|| format!("reviews: {}{hints}", parts.join(", ")))
    }
}

/// `escape_untrusted` cut at `max` characters, with a visible truncation marker.
fn esc_cut(s: &str, max: usize) -> String {
    let (mut text, truncated) = escape_untrusted(s, max);
    if truncated {
        text.push('…');
    }
    text
}

/// A branch name for the JSON: escaped and cut without a display marker, null when empty.
pub fn esc_opt_cut(s: &str, max: usize) -> Value {
    if s.is_empty() {
        Value::Null
    } else {
        Value::String(escape_untrusted(s, max).0)
    }
}

/// The JSON of `pull_requests.open[].hints`: the hint names, null when the review state was not asked for.
pub fn hints_json(p: &OpenPr, review_read: bool) -> Value {
    if review_read {
        json!(hints(p))
    } else {
        Value::Null
    }
}

/// The JSON of `pull_requests.open[].review_state`: the M3 state (version 1) with the text of the forge escaped and
/// cut, and `read_error` (null for a complete read).
pub fn state_json(r: &PrReview) -> Value {
    let mut v = r.state.to_json();
    if let Some(Value::Array(fs)) = v.get_mut("findings") {
        for f in fs {
            if let Some(d) = f["detail"].as_str().map(|d| esc_cut(d, 120)) {
                f["detail"] = Value::String(d);
            }
        }
    }
    if let Value::Object(m) = &mut v {
        m.insert(
            "read_error".into(),
            jopt(r.problem.as_deref().map(|p| esc_cut(p, 300))),
        );
    }
    v
}

fn pr_text(p: PrRef) -> String {
    match p {
        PrRef::Number(n) => n.to_string(),
        PrRef::None => "none".into(),
    }
}

/// The parsed line as it reads in the comment (every field is validated hex or a number).
fn line_text(l: &Line) -> String {
    match l {
        Line::Review {
            verdict,
            head,
            patch_id,
            pr,
        } => format!(
            "Review: {} head={head} patch-id={patch_id} pr={}",
            match verdict {
                Verdict::Clear => "CLEAR",
                Verdict::Findings => "FINDINGS",
            },
            pr_text(*pr)
        ),
        Line::Carried {
            from,
            to,
            patch_id,
            pr,
        } => format!(
            "Carried-over: from={from} to={to} patch-id={patch_id} pr={}",
            pr_text(*pr)
        ),
    }
}

fn evidence_text(e: &Evidence) -> String {
    format!(
        "{} {} of {} at {}{}: {}",
        if e.submitted_review {
            "GitHub review"
        } else {
            "comment"
        },
        e.comment_id,
        // The forge reader already escapes and bounds these identity fields.
        e.author,
        e.created_at,
        if e.edited { ", edited" } else { "" },
        esc_cut(&line_text(&e.line), 200)
    )
}

/// The evidence of a state, one line each (`--long`): the decisive comment with its line, the chain of a carry-over,
/// the findings (at most `SHOWN_FINDINGS`) and why a state is `?`.
pub fn evidence_lines(r: &PrReview) -> Vec<String> {
    let st = &r.state;
    let mut v = Vec::new();
    if let Some(d) = &st.decisive {
        v.push(format!("decided by {}", evidence_text(d)));
    }
    if st.chain.len() > 1 {
        v.push(format!(
            "carried through {} link{}, from {}",
            st.chain.len() - 1,
            if st.chain.len() == 2 { "" } else { "s" },
            evidence_text(&st.chain[0])
        ));
    }
    for f in st.findings.iter().take(SHOWN_FINDINGS) {
        let detail = if f.detail.is_empty() {
            String::new()
        } else {
            format!(": {}", esc_cut(&f.detail, 120))
        };
        v.push(format!(
            "finding {}: {} {} of {}{detail}",
            f.kind.label(),
            if f.submitted_review {
                "GitHub review"
            } else {
                "comment"
            },
            f.comment_id,
            f.author
        ));
    }
    if st.findings.len() > SHOWN_FINDINGS {
        v.push(format!(
            "and {} more findings",
            st.findings.len() - SHOWN_FINDINGS
        ));
    }
    for why in &st.reasons {
        v.push(format!("unknown because: {}", esc_cut(why, 200)));
    }
    v
}

/// The notice of the whole run for the reads that were not started after a rate limit.
pub fn rate_limit_notice(list: &[RepoStatus]) -> Option<Notice> {
    let n = list
        .iter()
        .flat_map(|s| &s.prs)
        .filter(|p| p.review.as_ref().is_some_and(|r| r.skipped))
        .count();
    (n > 0).then(|| Notice {
        code: "rate-limited",
        source: "reviews",
        repos: Vec::new(),
        repo_path: None,
        message: format!(
            "rate limit reached, {n} read{} skipped (review state ?)",
            if n == 1 { "" } else { "s" }
        ),
        count: n,
    })
}

/// The notices of one repository: pull requests whose comments could not be read completely and pull requests
/// beyond the limit.
pub fn notices(s: &RepoStatus) -> Vec<Notice> {
    let mut out = Vec::new();
    if !s.review_read {
        return out;
    }
    let name = escape_for_text(&s.name);
    if let Some(why) = &s.retarget_error {
        out.push(Notice {
            code: "retarget-not-read",
            source: "reviews",
            repos: vec![name.clone()],
            repo_path: Some(s.checkout_path().to_path_buf()),
            message: format!(
                "{name}: merged stack parents not fully read ({})",
                esc_cut(why, 200)
            ),
            count: 1,
        });
    }
    let bad: Vec<(&OpenPr, &str)> = s
        .prs
        .iter()
        .filter_map(|p| {
            let r = p.review.as_ref()?;
            (!r.skipped).then_some((p, r.problem.as_deref()?))
        })
        .collect();
    if let Some((p, why)) = bad.first() {
        out.push(Notice {
            code: "review-not-read",
            source: "reviews",
            repos: vec![name.clone()],
            repo_path: Some(s.checkout_path().to_path_buf()),
            message: format!(
                "{name}: review state not read for {} pull request{} (#{}: {})",
                bad.len(),
                if bad.len() == 1 { "" } else { "s" },
                p.number,
                esc_cut(why, 200)
            ),
            count: bad.len(),
        });
    }
    let t = tally(&s.prs);
    if t.not_read > 0 {
        out.push(Notice {
            code: "review-limit",
            source: "reviews",
            repos: vec![name.clone()],
            repo_path: Some(s.checkout_path().to_path_buf()),
            message: format!(
                "{name}: review state not read for {} pull request{} beyond the limit of {REVIEW_LIMIT} per run",
                t.not_read,
                if t.not_read == 1 { "" } else { "s" }
            ),
            count: t.not_read,
        });
    }
    out
}

#[cfg(test)]
mod retarget_reason_tests {
    use super::*;

    const SLUG: &str = "test/fixture";
    const FIRST: &str = "1111111111111111111111111111111111111111";
    const SECOND: &str = "2222222222222222222222222222222222222222";
    const THIRD: &str = "3333333333333333333333333333333333333333";

    fn child() -> OpenPr {
        OpenPr {
            number: 1,
            title: "Child".into(),
            head: "child".into(),
            head_sha: THIRD.into(),
            head_repo: SLUG.into(),
            base: "parent".into(),
            base_sha: FIRST.into(),
            retarget: None,
            retarget_reason: None,
            default_branch: "main".into(),
            draft: false,
            author: "author".into(),
            bot: false,
            review: None,
            merge_state: None,
        }
    }

    fn merged_parent(number: u64, head: &str, head_sha: &str, base: &str) -> ClosedParent {
        ClosedParent {
            number,
            head_ref: head.into(),
            head_sha: head_sha.into(),
            head_repo: SLUG.into(),
            base_ref: base.into(),
            base_sha: SECOND.into(),
            merged: true,
        }
    }

    #[test]
    fn retarget_reason_identifies_a_later_hop() {
        let reason = proposed_target(&child(), SLUG, &[], |branch| {
            let item = match branch {
                "parent" => merged_parent(2, "parent", FIRST, "grandparent"),
                "grandparent" => merged_parent(3, "grandparent", THIRD, "main"),
                _ => panic!("unexpected branch {branch}"),
            };
            Read::Observed(Observed {
                items: vec![item],
                pages: 1,
                incomplete: None,
            })
        })
        .unwrap_err();
        assert_eq!(
            reason,
            "parent #2 merged; ancestor #3 does not match the base commit"
        );
    }

    #[test]
    fn retarget_reason_distinguishes_incomplete_parent_history() {
        let reason = proposed_target(&child(), SLUG, &[], |_| {
            Read::Observed(Observed {
                items: Vec::new(),
                pages: 1,
                incomplete: Some("read interrupted".into()),
            })
        })
        .unwrap_err();
        assert_eq!(
            reason,
            "partial parent history: base commit match not established"
        );
    }
}
