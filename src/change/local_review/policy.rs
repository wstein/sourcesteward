use std::collections::{BTreeMap, BTreeSet};

use gix::objs::tree::EntryKind;
use gix::ObjectId;
use serde_json::{json, Value};

use super::{
    store::{self, text},
    versions::{PatchSet, Subject},
    Issue, Result,
};
use crate::change::store::Ctx;

#[derive(Clone)]
pub(super) struct ReviewVote {
    pub value: i64,
    pub model: String,
    pub carried: bool,
    pub independent: bool,
    pub(super) sequence: u64,
    depth: usize,
}

#[derive(Clone, Default)]
pub(super) struct Assessment {
    pub verdict: &'static str,
    pub author: String,
    pub model: String,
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
    /// The authors of the blocking findings of this patch set that were closed (resolved, skipped or withdrawn).
    pub closed_blocking: BTreeSet<String>,
    pub state: String,
    /// The owner to show: the owner of the request, else the holder of the claim.
    pub owner: String,
    /// Everyone who owns the work: the owner of the request and the owner named by the claim. A vote
    /// of one of them is never independent.
    pub owners: BTreeSet<String>,
    pub reviewers: Vec<String>,
    pub previous_reviewers: BTreeSet<String>,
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

/// When the target of `change` last became another one; `None` if it never did. A fact that only confirms the
/// target, or one that stw filled in, changes nothing.
fn target_changed_at(change: &crate::change::store::Change) -> Option<i64> {
    let mut previous = None;
    let mut changed = None;
    for fact in change.facts("target") {
        // the first target, chosen at start or filled in, changes nothing
        let chosen = previous.is_some() || fact["why"] == "rebase";
        if fact["why"] != "assumed" && chosen && previous != Some(&fact["v"]) {
            changed = fact["at"].as_i64();
        }
        previous = Some(&fact["v"]);
    }
    changed
}

fn score(
    rows: &[&Value],
    owners: &BTreeSet<String>,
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
        let Some(value) = row["votes"]["Code-Review"].as_i64() else {
            continue;
        };
        // New actions preserve independence at write time. Old records had no
        // such field; use their request owner and the current claim conservatively.
        let independent = row["independent"]
            .as_bool()
            .unwrap_or(!owners.contains(author) && author != request_owner)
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

/// The authors of the blocking findings of these rows that a resolution closed (resolved, skipped or withdrawn).
fn closed_blocking(rows: &[&Value]) -> BTreeSet<String> {
    let mut blocking: BTreeMap<&str, (&str, bool)> = BTreeMap::new();
    for row in rows {
        match text(row, "kind") {
            "comment" if row["parent"].is_null() && row["severity"] == "blocking" => {
                blocking.insert(text(row, "id"), (text(row, "author"), false));
            }
            "resolve" if row["authorized"] == true => {
                if let Some(entry) = blocking.get_mut(text(row, "target")) {
                    entry.1 = row["state"] != "open";
                }
            }
            _ => {}
        }
    }
    blocking
        .values()
        .filter(|(_, closed)| *closed)
        .map(|(author, _)| (*author).to_owned())
        .collect()
}

/// The owner a request recorded (the owner of the work when it started, kept even if the claim is
/// gone), else the agent that started it.
pub(super) fn request_owner_of(row: &Value) -> &str {
    Some(text(row, "owner"))
        .filter(|owner| !owner.is_empty())
        .unwrap_or_else(|| text(row, "author"))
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
            .and_then(|(_, record)| record.work_owner().map(str::to_owned));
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
            .filter(|version| {
                version.position <= ps.position && (!version.discarded || version.head == ps.head)
            })
            .map(|version| version.head.to_string())
            .collect();
        let latest_request = self.history.iter().rev().find(|row| {
            row["kind"] == "request"
                && row["inherited_from"].is_null()
                && active.contains(text(row, "head"))
        });
        let request_owner = latest_request
            .map(|row| request_owner_of(row).to_owned())
            .filter(|owner| !owner.is_empty());
        let owners: BTreeSet<String> = request_owner
            .iter()
            .chain(self.claimant.iter())
            .cloned()
            .collect();
        let owner = request_owner
            .or_else(|| self.claimant.clone())
            .unwrap_or_default();
        let mut state = String::new();
        let mut state_ps = 0;
        let mut prior = BTreeMap::new();
        let mut findings = Vec::new();
        let mut previous_reviewers = BTreeSet::new();
        let mut legacy_owner = "";
        // a vote counts only for the target it was given for
        let retargeted = target_changed_at(&self.subject.change);
        for version in self
            .subject
            .versions
            .iter()
            .take_while(|version| version.position <= ps.position)
        {
            let rows = self.rows(version.head);
            findings.extend(open_findings(&rows, version.number));
            if version.discarded && version.head != ps.head {
                continue;
            }
            for row in &rows {
                if matches!(text(row, "kind"), "request" | "state") {
                    state = text(row, "state").into();
                    state_ps = version.number;
                }
            }
            let applicable: Vec<_> = rows
                .iter()
                .copied()
                .filter(|row| {
                    let votes = row["kind"] == "carry" || row["votes"]["Code-Review"].is_i64();
                    !votes || crate::github::parse_utc(text(row, "created")) >= retargeted
                })
                .collect();
            let assessment = score(&applicable, &owners, legacy_owner, &prior);
            if let Some(request) = rows
                .iter()
                .rev()
                .find(|row| row["kind"] == "request" && row["inherited_from"].is_null())
            {
                legacy_owner = text(request, "author");
            }
            if version.position < ps.position {
                previous_reviewers.extend(
                    assessment
                        .votes
                        .iter()
                        .filter(|(_, vote)| vote.value < 0 || vote.value == 2)
                        .map(|(author, _)| author.clone()),
                );
            }
            prior.insert(version.head.to_string(), assessment);
        }
        if ps.discarded {
            state = "discarded".into();
        } else if self.subject.change.closed {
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
            closed_blocking: closed_blocking(&self.rows(ps.head)),
            rows: self.rows(ps.head),
            assessment: prior.remove(&ps.head.to_string()).unwrap_or_default(),
            findings,
            state,
            owner,
            owners,
            reviewers,
            previous_reviewers,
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
    pub fn is_owner(&self, agent: &str) -> bool {
        self.owners.contains(agent)
    }

    pub fn blocking(&self) -> bool {
        self.findings
            .iter()
            .any(|row| row["severity"] == "blocking")
    }
    /// The -1 or -2 of `author` stays (D-20261218-06), but the author closed a blocking finding of this patch set and has
    /// none open: the author has to vote again.
    pub fn revote_for(&self, author: &str) -> bool {
        self.closed_blocking.contains(author)
            && !self
                .findings
                .iter()
                .any(|row| row["severity"] == "blocking" && text(row, "author") == author)
    }
    /// Every -1 or -2 that is left asks for a new vote of its author (and at least one is left, so the verdict is
    /// `findings`), and no blocking finding of any reviewer is open.
    pub fn revote_needed(&self) -> bool {
        let mut negative = self
            .assessment
            .votes
            .iter()
            .filter(|(_, vote)| vote.value < 0)
            .peekable();
        negative.peek().is_some()
            && !self.blocking()
            && negative.all(|(author, _)| self.revote_for(author))
    }
    /// A vote of the current patch set exists, but none of them blocks or makes a valid CLEAR:
    /// a +1, or a CLEAR of the author or owner.
    pub fn awaiting_clear(&self) -> bool {
        !self.ready()
            && !self.blocking()
            && matches!(self.assessment.verdict, "no-review" | "unverified-author")
            && (!self.assessment.votes.is_empty() || !self.assessment.informational.is_empty())
    }
    pub fn ready(&self) -> bool {
        self.state == "open"
            && matches!(self.assessment.verdict, "clear" | "clear-carried")
            && !self.blocking()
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

/// Every header but the signature ones stays. A signature of the rewritten commit covers a new object: one of a known
/// kind says nothing about the content, whether it was renewed or newly added. A rewritten commit without one keeps the
/// CLEAR only where the old one had none, or where the rewrite may drop it (`may_drop`: the stamp of `save`, which signs
/// only where Git is set to sign). This is structural comparison, not signature validation.
fn same_extra_headers(
    a: &gix::objs::CommitRef<'_>,
    b: &gix::objs::CommitRef<'_>,
    may_drop: bool,
) -> bool {
    let signed = |key: &[u8]| matches!(key, b"gpgsig" | b"gpgsig-sha256");
    let others = |commit: &gix::objs::CommitRef<'_>| -> Vec<(Vec<u8>, Vec<u8>)> {
        commit
            .extra_headers
            .iter()
            .filter(|header| !signed(header.0.as_ref()))
            .map(|header| {
                let key: &[u8] = header.0.as_ref();
                (key.to_vec(), header.1.to_vec())
            })
            .collect()
    };
    let signatures = |commit: &gix::objs::CommitRef<'_>| -> Vec<(Vec<u8>, bool)> {
        commit
            .extra_headers
            .iter()
            .filter(|header| signed(header.0.as_ref()))
            .map(|header| {
                let key: &[u8] = header.0.as_ref();
                (
                    key.to_vec(),
                    crate::commit_write::signature_block(header.1.as_ref()).is_some(),
                )
            })
            .collect()
    };
    let (old, new) = (signatures(a), signatures(b));
    // whole blocks only, and each signature header once
    let sound = new
        .iter()
        .enumerate()
        .all(|(n, (name, whole))| *whole && new[..n].iter().all(|(n, _)| n != name));
    others(a) == others(b) && sound && (!new.is_empty() || old.is_empty() || may_drop)
}

/// A message-only rewrite has the same ordered snapshots and parent mapping.
/// Exact parent trees and commit trees prove the same per-commit patches.
/// The committer timestamp may change when Git creates the rewritten object.
pub(super) fn compare_msg_only(
    ctx: &Ctx,
    cid: &str,
    old: PatchSet,
    old_base: ObjectId,
    new: PatchSet,
    new_base: ObjectId,
    stamp: bool,
    unsigned: bool,
) -> Result<String> {
    let refuse = |message| Issue::new(1, "msg-only-unproved", message);
    if old_base != new_base {
        return Err(refuse(
            "message-only carry requires the same recorded exact base",
        ));
    }
    let (mut before, mut after) = (old.head, new.head);
    for _ in 0..200 {
        if before == old_base || after == new_base {
            break;
        }
        let a = ctx.repo.find_commit(before)?;
        let b = ctx.repo.find_commit(after)?;
        let (a_info, b_info) = (a.decode()?, b.decode()?);
        let (a_writer, b_writer) = (a.committer()?, b.committer()?);
        if a_info.tree != b_info.tree
            || a_info.author != b_info.author
            || a_writer.name != b_writer.name
            || a_writer.email != b_writer.email
            || a_info.encoding != b_info.encoding
            // a commit below the first rewritten one is the same object, signed or not
            || !(before == after || same_extra_headers(&a_info, &b_info, unsigned))
        {
            return Err(refuse(
                "message-only carry changed a tree or commit metadata",
            ));
        }
        let (mut a_parents, mut b_parents) = (a.parent_ids(), b.parent_ids());
        let (Some(a_parent), Some(b_parent)) = (a_parents.next(), b_parents.next()) else {
            return Err(refuse("message-only carry requires a linear range"));
        };
        if a_parents.next().is_some() || b_parents.next().is_some() {
            return Err(refuse("message-only carry requires a linear range"));
        }
        if stamp {
            // the save added the line: the new commit has the canonical trailer, and its message is the old one with
            // that line appended (or the old one unchanged); the old commit needs no trailer
            let ok = crate::change::trailer::verify(ctx, cid, after).is_ok() && {
                let (old_text, new_text): (&[u8], &[u8]) =
                    (a_info.message.as_ref(), b_info.message.as_ref());
                old_text == new_text || {
                    let trimmed = &old_text[..old_text
                        .iter()
                        .rposition(|b| *b != b'\n')
                        .map_or(0, |last| last + 1)];
                    crate::change::trailer::lacks_trailer(ctx, before).unwrap_or(false)
                        && crate::change::trailer::prepared_message(ctx, cid, trimmed).is_ok_and(
                            |mut text| {
                                text.push(b'\n');
                                text == new_text
                            },
                        )
                }
            };
            if !ok {
                return Err(refuse(
                    "stamp carry requires the new message to be the old one plus the Stw-Id line of the Change",
                ));
            }
        } else {
            for oid in [before, after] {
                crate::change::trailer::verify(ctx, cid, oid).map_err(|_| {
                    refuse("message-only carry requires unchanged canonical Stw-Id trailers")
                })?;
            }
        }
        let message = std::str::from_utf8(b_info.message.as_ref())
            .map_err(|_| refuse("message-only carry requires a readable commit message"))?;
        if message.lines().any(|line| {
            let Some((key, _)) = line.split_once(':') else {
                return false;
            };
            matches!(
                key.trim().to_ascii_lowercase().as_str(),
                "review"
                    | "carried-over"
                    | "review action"
                    | "refs-finding"
                    | "code-review"
                    | "verified"
                    | "stw-protocol-line"
                    | "stw-review-format"
                    | "stw-action"
                    | "stw-carry-proof"
                    | "stw-patch-id"
            )
        }) {
            return Err(refuse(
                "message-only carry refuses review protocol or Refs-Finding text",
            ));
        }
        before = a_parent.detach();
        after = b_parent.detach();
    }
    if before != old_base || after != new_base {
        return Err(refuse(
            "message-only carry requires equal complete ranges of at most 200 commits",
        ));
    }
    let old_id = patch_id(ctx, old_base, old.head)?;
    let new_id = patch_id(ctx, new_base, new.head)?;
    if old_id != new_id {
        return Err(refuse("canonical patch IDs differ"));
    }
    Ok(new_id)
}

/// Does a three-way merge of `old` onto the parent of `new` give exactly the tree of `new`? Path by path, without the
/// configuration and attributes of the repository and without rename detection; nothing is written. A conflict, a
/// rename by the other side or a binary file that both changed is a no.
fn replays_to(ctx: &Ctx, old: ObjectId, new: ObjectId) -> Result<bool> {
    let trees = |id: ObjectId| -> Result<_> {
        let commit = ctx.repo.find_commit(id)?;
        let parent = commit.parent_ids().next().map(|p| p.detach());
        let Some(parent) = parent else {
            return Err(Issue::incomplete("a root commit cannot be replayed"));
        };
        Ok((ctx.repo.find_commit(parent)?.tree()?, commit.tree()?))
    };
    let ((old_parent, old_tree), (new_parent, new_tree)) = (trees(old)?, trees(new)?);
    let mut paths = BTreeSet::new();
    for (from, to) in [(&old_parent, &old_tree), (&new_parent, &new_tree)] {
        let changed = crate::patch_id::changed_files(&ctx.repo, from, to)
            .map_err(|error| Issue::incomplete(error.to_string()))?;
        paths.extend(changed.into_iter().map(|file| file.path));
    }
    for path in paths {
        let entry = |tree: &gix::Tree<'_>| -> Result<Option<(EntryKind, ObjectId)>> {
            let found = tree.lookup_entry(path.split(|byte| *byte == b'/'))?;
            Ok(found.map(|e| (e.mode().kind(), e.object_id())))
        };
        let (base, theirs) = (entry(&old_parent)?, entry(&old_tree)?);
        let (ours, got) = (entry(&new_parent)?, entry(&new_tree)?);
        let holds = if ours == base {
            got == theirs
        } else if theirs == base || theirs == ours {
            got == ours
        } else {
            merges_to(ctx, [base, ours, theirs, got])?
        };
        if !holds {
            return Ok(false);
        }
    }
    Ok(true)
}

/// `replays_to` for one file that both sides changed: regular text files only. Where lines repeat, one diff algorithm
/// can put a change at another place without a conflict, so the histogram and the Myers merge must both give the new
/// content.
fn merges_to(ctx: &Ctx, entries: [Option<(EntryKind, ObjectId)>; 4]) -> Result<bool> {
    let [Some(base), Some(ours), Some(theirs), Some(got)] = entries else {
        return Ok(false);
    };
    let regular = |kind| matches!(kind, EntryKind::Blob | EntryKind::BlobExecutable);
    if ![base, ours, theirs, got].iter().all(|e| regular(e.0)) {
        return Ok(false);
    }
    let mode = if ours.0 == base.0 { theirs.0 } else { ours.0 };
    if got.0 != mode || (theirs.0 != base.0 && theirs.0 != mode) {
        return Ok(false);
    }
    let data = |id: ObjectId| -> Result<Vec<u8>> { Ok(ctx.repo.find_blob(id)?.data.clone()) };
    let (base, ours, theirs) = (data(base.1)?, data(ours.1)?, data(theirs.1)?);
    if [&base, &ours, &theirs]
        .iter()
        .any(|content| crate::patch_id::is_binary(content))
    {
        return Ok(false);
    }
    let got = data(got.1)?;
    let algorithms = [
        gix::diff::blob::Algorithm::Histogram,
        gix::diff::blob::Algorithm::Myers,
    ];
    Ok(algorithms.into_iter().all(|diff_algorithm| {
        let mut merged = Vec::new();
        let resolution = gix::merge::blob::builtin_driver::text(
            &mut merged,
            &mut gix::diff::blob::InternedInput::default(),
            Default::default(),
            &ours,
            &base,
            &theirs,
            gix::merge::blob::builtin_driver::text::Options {
                diff_algorithm,
                conflict: Default::default(),
            },
        );
        resolution == gix::merge::blob::Resolution::Complete && merged == got
    }))
}

/// `git range-diff` is the only check that said no: the one case in which `same_commits` may carry.
fn only_range_diff(reasons: &[crate::carryover::Reason]) -> bool {
    reasons == [crate::carryover::Reason::RangeDiffNotEqual]
}

/// The commits of two ranges, pair by pair: each has a patch ID, the same one, and the same message, author and
/// changed lines, and the old one replays to the tree of the new one. `git range-diff` also marks a pair that differs
/// only in the context of its hunks (the heading line); this is what still carries then.
fn same_commits(ctx: &Ctx, old: &[ObjectId], new: &[ObjectId]) -> Result<bool> {
    if old.len() != new.len() {
        return Ok(false);
    }
    for (&before, &after) in old.iter().zip(new) {
        let (Some(a_changes), Some(b_changes)) = (
            crate::patch_id::commit_changes(&ctx.repo, before)
                .map_err(|error| Issue::incomplete(error.to_string()))?,
            crate::patch_id::commit_changes(&ctx.repo, after)
                .map_err(|error| Issue::incomplete(error.to_string()))?,
        ) else {
            return Ok(false);
        };
        let (a, b) = (ctx.repo.find_commit(before)?, ctx.repo.find_commit(after)?);
        let (a_author, b_author) = (a.author()?, b.author()?);
        if a_changes != b_changes
            || a.message_raw_sloppy() != b.message_raw_sloppy()
            || a_author.name != b_author.name
            || a_author.email != b_author.email
            || !replays_to(ctx, before, after)?
        {
            return Ok(false);
        }
    }
    Ok(true)
}

pub(super) fn compare(
    ctx: &Ctx,
    old: PatchSet,
    old_base: ObjectId,
    new: PatchSet,
    new_base: ObjectId,
) -> Result<String> {
    let mut ranges = [Vec::new(), Vec::new()];
    for ((base, head), range) in [(old_base, old.head), (new_base, new.head)]
        .into_iter()
        .zip(&mut ranges)
    {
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
            range.push(current);
            current = parents[0];
        }
        // oldest first, as `git range-diff` numbers them
        range.reverse();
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
    // only the range-diff said no: the patch ID of the whole range is equal and there is no merge. What cannot be
    // read or replayed does not carry
    let context_only = only_range_diff(&evidence.reasons)
        && same_commits(ctx, &ranges[0], &ranges[1]).unwrap_or(false);
    if !evidence.carry_over && !context_only {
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
    fn only_a_lone_range_diff_refusal_opens_the_context_only_carry() {
        use crate::carryover::Reason;
        assert!(only_range_diff(&[Reason::RangeDiffNotEqual]));
        assert!(!only_range_diff(&[]));
        assert!(!only_range_diff(&[
            Reason::PatchIdDiffers,
            Reason::RangeDiffNotEqual
        ]));
        assert!(!only_range_diff(&[Reason::PatchIdDiffers]));
    }

    #[test]
    fn a_merge_that_only_the_myers_diff_reproduces_is_not_accepted() {
        let dir = tempfile::tempdir().unwrap();
        gix::init(dir.path()).unwrap();
        let ctx = Ctx::open(dir.path()).ok().unwrap();
        let blob = |content: &str| {
            let id = ctx.repo.write_blob(content.as_bytes()).unwrap().detach();
            Some((EntryKind::Blob, id))
        };
        // Repeated lines: the Myers merge of the two sides is clean, the histogram merge conflicts.
        let base = blob("b\na\na\na\n");
        let ours = blob("a\na\nb\n");
        let theirs = blob("a\nb\na\n");
        let myers = blob("a\nb\na\nb\n");
        assert!(matches!(
            merges_to(&ctx, [base, ours, theirs, myers]),
            Ok(false)
        ));
    }

    #[test]
    fn a_new_or_renewed_signature_keeps_a_message_only_carry() {
        let raw = |headers: &str| {
            format!(
                "tree 1111111111111111111111111111111111111111\nauthor A <a@example.test> 1 +0000\ncommitter A <a@example.test> 1 +0000\n{headers}\nMessage\n"
            )
        };
        let block = |kind: &str, content: &str| {
            format!("gpgsig -----BEGIN {kind}-----\n {content}\n -----END {kind}-----\n")
        };
        let ssh = raw(&block("SSH SIGNATURE", "old"));
        let regenerated = raw(&block("SSH SIGNATURE", "new"));
        let pgp = raw(&block("PGP SIGNATURE", "new"));
        let unsigned = raw("");
        let other = raw(&format!(
            "{}custom-header extra\n",
            block("SSH SIGNATURE", "new")
        ));
        fn decode(bytes: &[u8]) -> gix::objs::CommitRef<'_> {
            gix::objs::CommitRef::from_bytes(bytes, gix::hash::Kind::Sha1).unwrap()
        }
        let source = decode(ssh.as_bytes());
        let none = decode(unsigned.as_bytes());
        for new in [&regenerated, &pgp] {
            assert!(
                same_extra_headers(&source, &decode(new.as_bytes()), false),
                "{new}"
            );
            assert!(
                same_extra_headers(&none, &decode(new.as_bytes()), false),
                "{new}"
            );
        }
        // a signature is dropped only by a rewrite that may drop it
        assert!(!same_extra_headers(&source, &none, false));
        assert!(same_extra_headers(&source, &none, true));
        assert!(same_extra_headers(&none, &none, false));
        // every other header stays
        for may_drop in [false, true] {
            assert!(!same_extra_headers(
                &source,
                &decode(other.as_bytes()),
                may_drop
            ));
        }
        // a signature header holds one whole block of a known kind and nothing else
        let whole = block("SSH SIGNATURE", "new");
        for junk in [
            "gpgsig not a signature\n".to_string(),
            "gpgsig -----BEGIN SSH SIGNATURE-----\n new\n".to_string(),
            "gpgsig -----BEGIN SSH SIGNATURE-----\n -----END SSH SIGNATURE-----\n".to_string(),
            "gpgsig -----BEGIN SSH SIGNATURE-----\n new\n -----END PGP SIGNATURE-----\n"
                .to_string(),
            format!("{} trailing\n", whole),
            format!("{} {}", whole, whole.trim_start_matches("gpgsig ")),
            format!("{whole}{whole}"),
        ] {
            let junk = raw(&junk);
            assert!(
                !same_extra_headers(&source, &decode(junk.as_bytes()), false),
                "{junk}"
            );
        }
    }

    #[test]
    fn legacy_carry_cannot_replace_the_same_reviewers_current_negative_vote() {
        let clear = json!({"kind":"review", "author":"sol-1", "head":"old", "patch_id":"patch",
            "line":"Review: CLEAR head=old patch-id=patch pr=none", "votes":{"Code-Review":2}});
        let source = score(
            &[&clear],
            &BTreeSet::from(["terra".to_owned()]),
            "terra",
            &BTreeMap::new(),
        );
        assert_eq!(source.verdict, "clear");
        let previous = BTreeMap::from([("old".to_owned(), source)]);
        let negative = json!({"kind":"review", "author":"sol-1", "head":"new", "patch_id":"patch",
            "line":"Review: FINDINGS head=new patch-id=patch pr=none", "votes":{"Code-Review":-1}});
        let carry =
            json!({"kind":"carry", "author":"sol-2", "from":"old", "votes":{"Code-Review":2}});
        let result = score(
            &[&negative, &carry],
            &BTreeSet::from(["terra".to_owned()]),
            "terra",
            &previous,
        );
        assert_eq!(result.verdict, "findings");
        assert_eq!(result.selected_vote().unwrap().1.value, -1);
    }

    #[test]
    fn legacy_independent_negative_without_a_protocol_line_still_vetoes() {
        let negative = json!({"kind":"review", "author":"sol-1", "votes":{"Code-Review":-1}});
        let result = score(
            &[&negative],
            &BTreeSet::from(["terra".to_owned()]),
            "terra",
            &BTreeMap::new(),
        );
        assert_eq!(result.verdict, "findings");
    }

    #[test]
    fn legacy_request_owner_negative_remains_informational_after_claim_transfer() {
        let request = json!({"kind":"request", "author":"terra-1"});
        let negative = json!({"kind":"review", "author":"terra-1", "head":"head", "patch_id":"patch",
            "line":"Review: FINDINGS head=head patch-id=patch pr=none", "votes":{"Code-Review":-2}});
        let result = score(
            &[&request, &negative],
            &BTreeSet::from(["terra-2".to_owned()]),
            "",
            &BTreeMap::new(),
        );
        assert_eq!(result.verdict, "no-review");
        assert!(result.selected_vote().is_none());
        assert_eq!(result.informational["terra-1"].value, -2);
    }
}
