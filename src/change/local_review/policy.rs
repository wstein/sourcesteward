use std::collections::{BTreeMap, BTreeSet};

use gix::ObjectId;
use serde_json::{Value, json};

use super::{
    Issue, Result,
    store::{self, text},
    versions::{PatchSet, Subject},
};
use crate::change::store::Ctx;

#[derive(Clone)]
pub(super) struct ReviewVote {
    pub value: i64,
    pub model: String,
    pub carried: bool,
    pub independent: bool,
    sequence: u64,
    depth: usize,
}

#[derive(Clone, Default)]
pub(super) struct Assessment {
    pub verdict: &'static str,
    pub author: String,
    pub model: String,
    pub verified: i64,
    pub depth: usize,
    pub votes: BTreeMap<String, ReviewVote>,
    pub informational: BTreeMap<String, ReviewVote>,
}

impl Assessment {
    pub fn selected_vote(&self) -> Option<(&String, &ReviewVote)> {
        self.votes.iter().min_by_key(|(_, vote)| {
            (
                if vote.value < 0 {
                    vote.value
                } else {
                    10 - vote.value
                },
                vote.carried,
                std::cmp::Reverse(vote.sequence),
            )
        })
    }
}

pub(super) struct PatchReview<'a> {
    pub rows: Vec<&'a Value>,
    pub assessment: Assessment,
    pub findings: Vec<Value>,
    pub state: String,
    pub owner: String,
    pub reviewers: Vec<String>,
    pub last_reviewer: String,
    pub has_request: bool,
    pub since: String,
    pub request_model: String,
}

pub(super) fn clean(value: &str, max: usize) -> String {
    value
        .chars()
        .take(max)
        .map(|c| {
            if (c.is_control() && !matches!(c, '\n' | '\t'))
                || crate::github::reads::is_invisible(c)
            {
                '�'
            } else {
                c
            }
        })
        .collect()
}

pub(super) fn title(value: &str) -> String {
    clean(value, 120)
        .replace(['\n', '\t'], " ")
        .trim()
        .to_owned()
}

fn score(
    rows: &[&Value],
    owner: &str,
    legacy_owner: &str,
    previous: &BTreeMap<String, Assessment>,
) -> Assessment {
    let mut result = Assessment {
        verdict: "no-review",
        ..Assessment::default()
    };
    let mut exhausted = false;
    let mut request_owner = legacy_owner;
    for row in rows {
        let kind = text(row, "kind");
        let author = text(row, "author");
        let sequence = row["seq"].as_u64().unwrap_or_default();
        if kind == "request" && row["inherited_from"].is_null() {
            request_owner = author;
        }
        if kind == "carry" {
            if let Some(old) = previous.get(text(row, "from")) {
                if old.depth >= crate::review::MAX_LINKS {
                    exhausted = true;
                } else if matches!(old.verdict, "clear" | "clear-carried")
                    && !result
                        .votes
                        .get(&old.author)
                        .is_some_and(|vote| !vote.carried)
                {
                    exhausted = false;
                    if old.verified == 1 && row["votes"]["Verified"] == 1 {
                        result.verified = 1;
                    }
                    result.votes.insert(
                        old.author.clone(),
                        ReviewVote {
                            value: 2,
                            model: old.model.clone(),
                            carried: true,
                            independent: true,
                            sequence,
                            depth: old.depth + 1,
                        },
                    );
                }
            }
            continue;
        }
        if !matches!(kind, "review" | "vote") {
            continue;
        }
        if let Some(vote) = row["votes"]["Verified"].as_i64() {
            result.verified = vote;
        }
        let Some(value) = row["votes"]["Code-Review"].as_i64() else {
            continue;
        };
        // New actions preserve independence at write time. Old records had no
        // such field; use their request owner and the current claim conservatively.
        let independent = row["independent"]
            .as_bool()
            .unwrap_or(author != owner && author != request_owner)
            && author != "unknown";
        // A positive approval requires its exact CLEAR protocol. A stored
        // independent negative is a veto even in a legacy action without a line.
        let independent = independent
            && (value != 2
                || text(row, "line")
                    == format!(
                        "Review: CLEAR head={} patch-id={} pr=none",
                        text(row, "head"),
                        text(row, "patch_id")
                    ));
        let vote = ReviewVote {
            value,
            model: text(row, "model").into(),
            carried: false,
            independent,
            sequence,
            depth: 0,
        };
        if independent {
            if value == 2 || value < 0 {
                exhausted = false;
            }
            result.votes.insert(author.into(), vote);
        } else {
            result.informational.insert(author.into(), vote);
        }
    }
    if exhausted {
        result.verdict = "unknown";
    } else if let Some((author, vote)) = result.selected_vote() {
        let (author, vote) = (author.clone(), vote.clone());
        result.verdict = match vote.value {
            -2..=-1 => "findings",
            2 if vote.carried => "clear-carried",
            2 => "clear",
            _ => "no-review",
        };
        result.author = author;
        result.model = vote.model;
        result.depth = vote.depth;
    }
    if result.verdict == "no-review" {
        if let Some((author, vote)) = result
            .informational
            .iter()
            .filter(|(_, vote)| vote.value == 2)
            .max_by_key(|(_, vote)| vote.sequence)
        {
            result.verdict = "unverified-author";
            result.author = author.clone();
            result.model = vote.model.clone();
        }
    }
    result
}

fn open_findings(rows: &[&Value], ps: usize) -> Vec<Value> {
    let mut findings: BTreeMap<_, Value> = BTreeMap::new();
    for row in rows {
        match text(row, "kind") {
            "comment" if row["parent"].is_null() => {
                let mut finding = (*row).clone();
                finding["state"] = json!("open");
                finding["carried_from_ps"] = json!(ps);
                findings.insert(text(row, "id"), finding);
            }
            "resolve" if row["authorized"] == true => {
                if let Some(finding) = findings.get_mut(text(row, "target")) {
                    finding["state"] = row["state"].clone();
                }
            }
            _ => {}
        }
    }
    findings
        .into_values()
        .filter(|row| row["state"] == "open")
        .collect()
}

pub(super) struct Review<'a> {
    pub subject: &'a Subject,
    pub history: &'a [Value],
    pub claimant: Option<String>,
}

impl<'a> Review<'a> {
    pub fn from_subject(ctx: &Ctx, subject: &'a Subject, history: &'a [Value]) -> Result<Self> {
        let key = crate::change::claim::claim_change_ref(&subject.change.id)
            .map_err(|error| Issue::incomplete(error.to_string()))?;
        let claimant = crate::change::claim::read_claim(&ctx.repo, &key)
            .map_err(|error| Issue::incomplete(error.to_string()))?
            .map(|(_, record)| record.agent().to_owned());
        Ok(Self {
            subject,
            history,
            claimant,
        })
    }

    pub fn rows(&self, head: ObjectId) -> Vec<&'a Value> {
        let oid = head.to_string();
        self.history
            .iter()
            .filter(|entry| text(entry, "head") == oid)
            .collect()
    }

    pub fn overview(&self, ps: PatchSet) -> PatchReview<'a> {
        let active: BTreeSet<_> = self
            .subject
            .versions
            .iter()
            .filter(|version| version.number <= ps.number)
            .map(|version| version.head.to_string())
            .collect();
        let latest_request = self.history.iter().rev().find(|row| {
            row["kind"] == "request"
                && row["inherited_from"].is_null()
                && active.contains(text(row, "head"))
        });
        let owner = self
            .claimant
            .clone()
            .or_else(|| {
                self.history
                    .iter()
                    .rev()
                    .find(|row| {
                        row["kind"] == "request"
                            && row["inherited_from"].is_null()
                            && active.contains(text(row, "head"))
                    })
                    .map(|row| text(row, "author").to_owned())
            })
            .unwrap_or_default();
        let mut state = String::new();
        let mut state_ps = 0;
        let mut prior = BTreeMap::new();
        let mut findings = Vec::new();
        let mut last_reviewer = String::new();
        let mut legacy_owner = "";
        for version in self
            .subject
            .versions
            .iter()
            .take_while(|version| version.number <= ps.number)
        {
            let rows = self.rows(version.head);
            for row in &rows {
                if matches!(text(row, "kind"), "request" | "state") {
                    state = text(row, "state").into();
                    state_ps = version.number;
                }
            }
            findings.extend(open_findings(&rows, version.number));
            let assessment = score(&rows, &owner, legacy_owner, &prior);
            if let Some(request) = rows
                .iter()
                .rev()
                .find(|row| row["kind"] == "request" && row["inherited_from"].is_null())
            {
                legacy_owner = text(request, "author");
            }
            if version.number < ps.number
                && matches!(assessment.verdict, "findings" | "clear" | "clear-carried")
            {
                last_reviewer = assessment.author.clone();
            }
            prior.insert(version.head.to_string(), assessment);
        }
        if self.subject.change.closed {
            state = if self.subject.change.status() == "landed" {
                "merged"
            } else {
                "abandoned"
            }
            .into();
        } else if state == "abandoned" && state_ps < ps.number {
            state = "open".into();
        }
        let notification = latest_request.unwrap_or(&Value::Null);
        let reviewers = notification["reviewers"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect();
        PatchReview {
            rows: self.rows(ps.head),
            assessment: prior.remove(&ps.head.to_string()).unwrap_or_default(),
            findings,
            state,
            owner,
            reviewers,
            last_reviewer,
            has_request: latest_request.is_some(),
            since: text(notification, "created").into(),
            request_model: text(notification, "model").into(),
        }
    }

    pub fn title(&self) -> String {
        let name = self.subject.change.name();
        let snapshot = self
            .history
            .iter()
            .rev()
            .find(|row| row["kind"] == "request");
        title(if name.is_empty() {
            snapshot.map_or("", |row| text(row, "title"))
        } else {
            name
        })
    }

    pub fn effective_base(&self, ps: PatchSet) -> Option<ObjectId> {
        self.rows(ps.head)
            .first()
            .and_then(|row| store::oid(text(row, "base")))
            .or(ps.base)
    }

    pub fn orphaned(&self) -> Vec<Value> {
        let known: BTreeSet<_> = self
            .subject
            .versions
            .iter()
            .map(|version| version.head.to_string())
            .collect();
        let mut seen = BTreeSet::new();
        self.history
            .iter()
            .map(|row| text(row, "head"))
            .filter(|&head| !known.contains(head) && seen.insert(head))
            .map(|head| json!({"head":head, "state":"orphaned"}))
            .collect()
    }
}

impl PatchReview<'_> {
    pub fn blocking(&self) -> bool {
        self.findings
            .iter()
            .any(|row| row["severity"] == "blocking")
    }
    pub fn ready(&self, verification_required: bool) -> bool {
        self.state == "open"
            && matches!(self.assessment.verdict, "clear" | "clear-carried")
            && !self.blocking()
            && (!verification_required || self.assessment.verified == 1)
    }
}

pub(super) fn patch_id(ctx: &Ctx, base: ObjectId, head: ObjectId) -> Result<String> {
    let expectation =
        crate::lint_files::expectation(Some(&ctx.top), &base.to_string(), &head.to_string())
            .map_err(|error| Issue::incomplete(error.to_string()))?;
    if store::oid(&expectation.patch_id).is_none() {
        return Err(Issue::new(
            1,
            "empty-review-range",
            "review range has no patch ID",
        ));
    }
    Ok(expectation.patch_id)
}

pub(super) fn compare(
    ctx: &Ctx,
    old: PatchSet,
    old_base: ObjectId,
    new: PatchSet,
    new_base: ObjectId,
) -> Result<String> {
    for (base, head) in [(old_base, old.head), (new_base, new.head)] {
        let common = ctx.repo.merge_base(base, head)?.map(|mb| mb.detach());
        if common != Some(base) {
            return Err(Issue::new(
                1,
                "invalid-base",
                "each base must be an ancestor of its patch set",
            ));
        }
        let mut current = head;
        for i in 0..=200 {
            if current == base {
                break;
            }
            let commit = ctx.repo.find_commit(current)?;
            let parents: Vec<_> = commit.parent_ids().map(|parent| parent.detach()).collect();
            if parents.len() != 1 {
                return Err(Issue::new(
                    1,
                    "merge-commits",
                    "carry ranges must have no merges",
                ));
            }
            if i == 200 {
                return Err(Issue::new(
                    1,
                    "range-length",
                    "carry ranges are limited to 200 commits",
                ));
            }
            current = parents[0];
        }
    }
    let evidence = crate::carryover::check(
        &crate::carryover::RepoGit::new(&ctx.top, crate::git_runner::shared()),
        &crate::carryover::Request {
            pr: crate::review::PrRef::None,
            fetch: false,
            old_base: old_base.to_string(),
            old_head: old.head.to_string(),
            new_base: new_base.to_string(),
            new_head: new.head.to_string(),
        },
    );
    if !evidence.read_errors.is_empty() {
        return Err(Issue::incomplete("could not compare saved review ranges"));
    }
    if !evidence.carry_over {
        let code = evidence
            .reasons
            .first()
            .map_or("range-diff-not-equal", |reason| reason.label());
        return Err(Issue::new(1, code, "carry proof did not match"));
    }
    let old_id = patch_id(ctx, old_base, old.head)?;
    let new_id = patch_id(ctx, new_base, new.head)?;
    if old_id != new_id {
        return Err(Issue::new(
            1,
            "patch-id-differs",
            "canonical Git patch IDs differ",
        ));
    }
    Ok(new_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_carry_cannot_replace_the_same_reviewers_current_negative_vote() {
        let clear = json!({"kind":"review", "author":"sol-1", "head":"old", "patch_id":"patch",
            "line":"Review: CLEAR head=old patch-id=patch pr=none", "votes":{"Code-Review":2}});
        let source = score(&[&clear], "terra", "terra", &BTreeMap::new());
        assert_eq!(source.verdict, "clear");
        let previous = BTreeMap::from([("old".to_owned(), source)]);
        let negative = json!({"kind":"review", "author":"sol-1", "head":"new", "patch_id":"patch",
            "line":"Review: FINDINGS head=new patch-id=patch pr=none", "votes":{"Code-Review":-1}});
        let carry =
            json!({"kind":"carry", "author":"sol-2", "from":"old", "votes":{"Code-Review":2}});
        let result = score(&[&negative, &carry], "terra", "terra", &previous);
        assert_eq!(result.verdict, "findings");
        assert_eq!(result.selected_vote().unwrap().1.value, -1);
    }

    #[test]
    fn legacy_independent_negative_without_a_protocol_line_still_vetoes() {
        let negative = json!({"kind":"review", "author":"sol-1", "votes":{"Code-Review":-1}});
        let result = score(&[&negative], "terra", "terra", &BTreeMap::new());
        assert_eq!(result.verdict, "findings");
    }

    #[test]
    fn legacy_request_owner_negative_remains_informational_after_claim_transfer() {
        let request = json!({"kind":"request", "author":"terra-1"});
        let negative = json!({"kind":"review", "author":"terra-1", "head":"head", "patch_id":"patch",
            "line":"Review: FINDINGS head=head patch-id=patch pr=none", "votes":{"Code-Review":-2}});
        let result = score(&[&request, &negative], "terra-2", "", &BTreeMap::new());
        assert_eq!(result.verdict, "no-review");
        assert!(result.selected_vote().is_none());
        assert_eq!(result.informational["terra-1"].value, -2);
    }
}
