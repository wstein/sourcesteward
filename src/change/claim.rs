//! Repository-local claims, in the v1 layout of the accepted MoonBit spike.
use std::fmt::Write as _;
use std::fs::{File, OpenOptions};
use std::io::{self, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};

use clap::Args;
use gix::{ObjectId, Repository};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::{
    current_id, id, open_place, render_report, require_open, Ctx, Place, Refusal, Report, Result,
    Worktree,
};
use crate::error;

const PREFIX: &str = "refs/stw/claim/";
const MAX_RECORD: u64 = 16 * 1024;
const MAX_FIELD: usize = 200;
const MAX_MARKER: u64 = 4096;
const MAX_CLAIMS: usize = 1000;
const STALE_AFTER: i64 = 7 * 24 * 60 * 60;
const HELP: &str = "stw claim --help";

mod life;
pub(crate) use life::{
    claim_json, finish_review, forget, handover, restore, take, work_owner_of, Who,
};

#[derive(Args)]
pub(crate) struct ClaimArgs {
    /// Local branch, full Change ID, or change:ID [default: the current branch or Change]
    target: Option<String>,
    /// Show repository-local claims. Claims older than seven days are marked stale.
    #[arg(long, conflicts_with_all = ["target", "release", "steal", "check", "task", "reference"])]
    list: bool,
    /// Ask whether the target has a different owner. Writes nothing.
    #[arg(long, conflicts_with_all = ["release", "steal", "task", "reference"])]
    check: bool,
    /// Report that the check was overridden, even if a different owner holds the claim
    #[arg(long, requires = "check")]
    force: bool,
    /// Release a claim held by this agent
    #[arg(long, conflicts_with_all = ["steal", "task", "reference"])]
    release: bool,
    /// Take over a claim and record its previous owner
    #[arg(long, requires = "target")]
    steal: bool,
    /// Release the claims of landed and abandoned Changes and name each one; open Changes are kept
    #[arg(long, conflicts_with_all = ["target", "list", "check", "force", "release", "steal", "task", "reference", "role"])]
    prune: bool,
    /// With --prune: show what would be released and write nothing
    #[arg(long, requires = "prune")]
    dry_run: bool,
    /// Work the claim records [default: human for the agent human, else author]
    #[arg(long, value_enum)]
    role: Option<Role>,
    /// Agent ID [default: STW_ACTOR, then human at a terminal, else unknown]
    #[arg(long = "as", value_name = "AGENT")]
    agent: Option<String>,
    /// Optional model label for display [default: STW_MODEL]
    #[arg(long, value_name = "MODEL")]
    model: Option<String>,
    /// A short description of the work
    #[arg(long, value_name = "TEXT")]
    task: Option<String>,
    /// A local reference for the work, such as a ticket identifier
    #[arg(long = "ref", value_name = "TEXT")]
    reference: Option<String>,
    #[command(flatten)]
    place: Place,
}

/// What the claim holder does with the Change. A record from before the field has none.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Role {
    Author,
    Reviewer,
    Lander,
    Human,
}

impl Role {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Author => "author",
            Self::Reviewer => "reviewer",
            Self::Lander => "lander",
            Self::Human => "human",
        }
    }
}

/// A role this version does not know reads as absent: the record stays readable.
fn lenient_role<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Option<Role>, D::Error> {
    let value = Option::<String>::deserialize(deserializer)?;
    Ok(value.and_then(|value| match value.as_str() {
        "author" => Some(Role::Author),
        "reviewer" => Some(Role::Reviewer),
        "lander" => Some(Role::Lander),
        "human" => Some(Role::Human),
        _ => None,
    }))
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Owner {
    agent: String,
    created: String,
}

#[derive(Debug, Deserialize, Serialize)]
pub(crate) struct Claim {
    v: u32,
    subject: String,
    branch: String,
    #[serde(flatten)]
    owner: Owner,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    model: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_role"
    )]
    role: Option<Role>,
    /// The agent that owns the work while a reviewer or a lander holds the claim (the owner of the
    /// claim that was handed over). The review policy keeps this agent as the owner of the Change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    work_owner: Option<String>,
    /// `git config user.name`, read when the agent is `human`, so a display can name the person.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    git_name: Option<String>,
    session: String,
    task: String,
    #[serde(rename = "ref")]
    reference: String,
    #[serde(deserialize_with = "claim_epoch")]
    epoch: i64,
    head_at_claim: String,
    previous: Option<Owner>,
}

fn claim_epoch<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<i64, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Epoch {
        Number(i64),
        // The native MoonBit spike serializes Int64 as a decimal JSON string.
        Decimal(String),
    }
    match Epoch::deserialize(deserializer)? {
        Epoch::Number(epoch) => Ok(epoch),
        Epoch::Decimal(epoch) => epoch.parse().map_err(serde::de::Error::custom),
    }
}

struct Target {
    subject: String,
    branch: String,
    key: String,
    head: ObjectId,
    marker: Option<PathBuf>,
}

pub(crate) fn valid_agent(agent: &str) -> bool {
    (1..=40).contains(&agent.len())
        && agent
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"._-".contains(&c))
}

/// All command paths, including owner-only commands, resolve the same caller.
pub(crate) fn actor_env() -> Option<std::ffi::OsString> {
    std::env::var_os("STW_ACTOR").or_else(|| std::env::var_os("STW_AGENT"))
}

pub(crate) fn claim_agent(explicit: Option<&str>) -> error::Result<String> {
    let agent = match explicit {
        Some(agent) => agent.to_owned(),
        None => match actor_env() {
            Some(agent) => agent
                .into_string()
                .map_err(|_| error::Error::usage("STW_ACTOR is not valid UTF-8"))?,
            None => if io::stdin().is_terminal() {
                "human"
            } else {
                "unknown"
            }
            .to_owned(),
        },
    };
    if valid_agent(&agent) {
        Ok(agent)
    } else {
        Err(error::Error::usage(
            "agent ID must be 1–40 characters from a–z, 0–9, . _ -",
        ))
    }
}

pub(crate) fn valid_model(model: &str) -> bool {
    model.encode_utf16().count() <= 160
        && model.chars().count() <= 80
        && model.trim() == model
        && clean(model) == model
}

pub(crate) fn claim_model(explicit: Option<&str>) -> error::Result<Option<String>> {
    let model = match explicit {
        Some(model) => model.to_owned(),
        None => match std::env::var("STW_MODEL") {
            Ok(model) => model,
            Err(std::env::VarError::NotPresent) => return Ok(None),
            Err(_) => return Err(error::Error::usage("STW_MODEL is not valid UTF-8")),
        },
    };
    if !valid_model(&model) {
        return Err(error::Error::usage(
            "model labels must be at most 80 characters without surrounding whitespace or controls",
        ));
    }
    Ok((!model.is_empty()).then_some(model))
}

pub(crate) fn claim_change_ref(change_id: &str) -> error::Result<String> {
    if !id::is_canonical(change_id) {
        return Err(error::Error::usage(
            "claim lookup requires a full canonical Change ID",
        ));
    }
    Ok(format!("{PREFIX}changes/{change_id}"))
}

impl Claim {
    /// Keep the persisted record unchanged. Version 0.7 prints both names to clients.
    fn response(&self) -> Result<Value> {
        let mut value = serde_json::to_value(self)?;
        value["actor"] = json!(self.owner.agent);
        if let Some(previous) = &self.previous {
            value["previous"]["actor"] = json!(previous.agent);
        }
        Ok(value)
    }

    pub(crate) fn agent(&self) -> &str {
        &self.owner.agent
    }

    /// When the claim was taken or last renewed, in seconds since the epoch.
    pub(crate) fn epoch(&self) -> i64 {
        self.epoch
    }

    /// Whether the claim is older than seven days at `now` (seconds since the epoch).
    pub(crate) fn stale_at(&self, now: i64) -> bool {
        now.saturating_sub(self.epoch) > STALE_AFTER
    }

    /// The recorded role. A record without one is `human` when the agent is `human` (that ID is only
    /// set by the terminal rule or by hand) and `unknown` otherwise: a claim cannot tell an author
    /// from a reviewer after the fact, and a guess would show the wrong person at work.
    pub(crate) fn role_name(&self) -> &'static str {
        match self.role {
            Some(role) => role.name(),
            None if self.owner.agent == "human" => "human",
            None => "unknown",
        }
    }

    /// Whether the holder owns the work. A reviewer or a lander holds the Change only for a step,
    /// so the review policy keeps the author as the owner while such a claim stands.
    pub(crate) fn owns_work(&self) -> bool {
        !matches!(self.role, Some(Role::Reviewer | Role::Lander))
    }

    /// The agent that owns the work: the holder, or for a reviewer or lander the one it was taken from.
    pub(crate) fn work_owner(&self) -> Option<&str> {
        if self.owns_work() {
            Some(&self.owner.agent)
        } else {
            self.work_owner.as_deref()
        }
    }
}

pub(crate) fn read_claim(repo: &Repository, key: &str) -> error::Result<Option<(ObjectId, Claim)>> {
    let Some(reference) = repo.try_find_reference(key)? else {
        return Ok(None);
    };
    let invalid = || error::Error::repository(format!("invalid claim record at {}", clean(key)));
    let oid = reference.try_id().ok_or_else(invalid)?.detach();
    read_claim_object(repo, key, oid).map(|claim| Some((oid, claim)))
}

fn read_claim_object(repo: &Repository, key: &str, oid: ObjectId) -> error::Result<Claim> {
    let invalid = || error::Error::repository(format!("invalid claim record at {}", clean(key)));
    let header = repo.find_header(oid)?;
    if header.kind() != gix::object::Kind::Blob || header.size() > MAX_RECORD {
        return Err(invalid());
    }
    let claim: Claim = serde_json::from_slice(&repo.find_blob(oid)?.data)?;
    validate_claim(key, claim)
}

/// The claim schema, also used by the bounded doctor reader.
pub(super) fn validate_claim(key: &str, mut claim: Claim) -> error::Result<Claim> {
    let invalid = || error::Error::repository(format!("invalid claim record at {}", clean(key)));
    let expected = if let Some(branch) = claim.subject.strip_prefix("branch:") {
        if branch != claim.branch || branch.is_empty() || clean(branch) != branch {
            return Err(invalid());
        }
        format!("{PREFIX}branches/{branch}")
    } else if let Some(id) = claim.subject.strip_prefix("change:") {
        if !self::id::is_canonical(id) || !claim.branch.is_empty() {
            return Err(invalid());
        }
        claim_change_ref(id)?
    } else {
        return Err(invalid());
    };
    if claim.v != 1
        || expected != key
        || !valid_agent(&claim.owner.agent)
        || claim
            .previous
            .as_ref()
            .is_some_and(|owner| !valid_agent(&owner.agent))
        || ObjectId::from_hex(claim.head_at_claim.as_bytes())
            .ok()
            .is_none_or(|head| head != claim.head_at_claim)
    {
        return Err(invalid());
    }
    claim.model = claim
        .model
        .filter(|model| !model.is_empty() && valid_model(model));
    claim.task = clean(&claim.task);
    claim.reference = clean(&claim.reference);
    claim.session = clean(&claim.session);
    claim.git_name = claim
        .git_name
        .map(|name| clean(&name))
        .filter(|name| !name.is_empty());
    claim.owner.created = clean(&claim.owner.created);
    if let Some(previous) = &mut claim.previous {
        previous.created = clean(&previous.created);
    }
    Ok(claim)
}

fn clean(value: &str) -> String {
    crate::absorb::sanitize(&value.replace(['\n', '\t'], " "))
}

fn input_field(value: &str) -> Result<String> {
    if value.chars().count() > MAX_FIELD {
        return Err(Refusal::usage(
            "field-too-long",
            "claim fields have a 200-character limit",
            HELP,
        ));
    }
    Ok(clean(value))
}

fn incomplete(message: impl Into<String>) -> Refusal {
    let mut failure = Refusal::new("incomplete", clean(&message.into()), HELP);
    failure.exit = 3;
    failure
}

fn target(ctx: &Ctx, typed: Option<&str>) -> Result<Target> {
    let implicit;
    let branch = ctx.repo.head_name()?;
    let implicit_detached = typed.is_none() && branch.is_none();
    let typed = if let Some(typed) = typed {
        typed
    } else if let Some(full) = &branch {
        implicit = full.as_bstr().to_string();
        &implicit
    } else {
        implicit = current_id(ctx).map_err(|_| {
            Refusal::new(
                "not-a-change",
                "detached HEAD is not in a registered Change worktree",
                HELP,
            )
        })?;
        &implicit
    };

    let cid = typed.strip_prefix("change:").unwrap_or(typed);
    if id::is_canonical(cid) {
        let change = ctx.load(cid).map_err(|err| {
            if err.code == "not-found" {
                Refusal::new("not-a-change", format!("no open Change {cid}"), HELP)
            } else {
                err
            }
        })?;
        require_open(&change)?;
        let marker = match ctx.worktree_state(&change) {
            Worktree::Ok { path, admin } if ctx.head_of(&admin)?.1.is_none() => {
                if implicit_detached && path.canonicalize()? != ctx.top {
                    return Err(Refusal::new(
                        "not-a-change",
                        "the current worktree does not belong to this Change",
                        HELP,
                    ));
                }
                Some(admin.join("owner-agent"))
            }
            Worktree::None if !implicit_detached => None,
            _ => {
                return Err(incomplete(
                    "the Change worktree registration is not verified",
                ));
            }
        };
        return Ok(Target {
            subject: format!("change:{cid}"),
            branch: String::new(),
            key: claim_change_ref(cid)?,
            head: change.head,
            marker,
        });
    }
    if typed.starts_with("change:") {
        return Err(Refusal::usage(
            "bad-id",
            "use a full canonical Change ID",
            HELP,
        ));
    }
    let name = typed.strip_prefix("refs/heads/").unwrap_or(typed);
    let branch_ref = format!("refs/heads/{name}");
    gix::refs::FullName::try_from(branch_ref.as_str())
        .map_err(|_| Refusal::usage("bad-branch", "invalid local branch name", HELP))?;
    if name.is_empty() || name.chars().count() > MAX_FIELD || clean(name) != name {
        return Err(Refusal::usage(
            "bad-branch",
            "invalid local branch name",
            HELP,
        ));
    }
    let head = ctx
        .reference(&branch_ref)?
        .ok_or_else(|| Refusal::new("unknown-branch", "local branch not found", HELP))?;
    ctx.repo.find_commit(head)?;
    let worktrees = crate::repo::worktrees::scan(&ctx.repo)?;
    let mut matches = worktrees.in_use.iter().filter(|(branch, _)| branch == name);
    let worktree = matches.next().map(|(_, path)| path);
    if matches.next().is_some() {
        return Err(Refusal::new(
            "ambiguous",
            "multiple worktrees check out this branch",
            HELP,
        ));
    }
    let marker = worktree
        .map(|path| {
            if path.canonicalize()? == ctx.main {
                Ok(ctx.common.join("owner-agent"))
            } else {
                ctx.admin_dir(path)
                    .map(|admin| admin.join("owner-agent"))
                    .ok_or_else(|| incomplete("the branch's worktree registration is not verified"))
            }
        })
        .transpose()?;
    Ok(Target {
        subject: format!("branch:{name}"),
        branch: name.to_owned(),
        key: format!("{PREFIX}branches/{name}"),
        head,
        marker,
    })
}

fn legacy_owner(target: &Target) -> Result<Option<Owner>> {
    let Some(path) = &target.marker else {
        return Ok(None);
    };
    let file = match crate::git_runner::open_owner_marker(path) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(incomplete(format!("cannot read {}: {err}", path.display()))),
    };
    if !file.metadata()?.is_file() {
        return Err(incomplete("worktree owner marker is not a regular file"));
    }
    let mut text = String::new();
    file.take(MAX_MARKER + 1)
        .read_to_string(&mut text)
        .map_err(|err| incomplete(format!("cannot read worktree owner marker: {err}")))?;
    if text.len() as u64 > MAX_MARKER {
        return Err(incomplete("worktree owner marker exceeds its read limit"));
    }
    if text
        .lines()
        .any(|line| line.strip_prefix("claim-ref=") == Some(&target.key))
    {
        return Ok(None);
    }
    let Some(agent) = text
        .lines()
        .find_map(|line| line.strip_prefix("author="))
        .filter(|agent| !agent.trim().is_empty())
    else {
        return Err(incomplete("worktree owner marker has no author"));
    };
    let created = text
        .lines()
        .find_map(|line| line.strip_prefix("created="))
        .unwrap_or("");
    Ok(Some(Owner {
        agent: clean(agent),
        created: clean(created),
    }))
}

fn write_marker(ctx: &Ctx, target: &Target, claim: &Claim) -> Result<bool> {
    let Some(path) = &target.marker else {
        return Ok(false);
    };
    let admin = path
        .parent()
        .expect("owner marker is inside the Git admin directory");
    let (_, branch) = ctx.head_of(admin)?;
    let still_matches = if let Some(cid) = target.subject.strip_prefix("change:") {
        let change = ctx.load(cid)?;
        !change.closed && branch.is_none() && ctx.marker_names(admin, &change)
    } else {
        branch.as_deref() == Some(format!("refs/heads/{}", target.branch).as_str())
    };
    if !still_matches {
        return Ok(false);
    }
    // O_EXCL refuses both a filesystem link and any marker installed by another owner.
    let mut file: File = match OpenOptions::new().write(true).create_new(true).open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => return Ok(false),
        Err(err) => return Err(err.into()),
    };
    write!(
        file,
        "task={}\nauthor={}\ncreated={}\nref={}\nclaim-ref={}\n",
        claim.task, claim.owner.agent, claim.owner.created, claim.reference, target.key
    )?;
    Ok(true)
}

fn foreign(owner: &Owner) -> Refusal {
    Refusal::new(
        "claimed-by-other",
        format!("claimed by {} since {}", owner.agent, owner.created),
        HELP,
    )
}

fn list(ctx: &Ctx) -> Result<Report> {
    let now = gix::date::Time::now_utc().seconds;
    let mut claims = Vec::new();
    let mut report = Report::new("shown");
    for reference in ctx.repo.references()?.prefixed(PREFIX)? {
        let reference = reference.map_err(|err| incomplete(err.to_string()))?;
        if claims.len() == MAX_CLAIMS {
            return Err(incomplete("claim list exceeds 1,000 records"));
        }
        let name = reference.name().as_bstr().to_string();
        let (_, claim) = read_claim(&ctx.repo, &name)
            .map_err(|err| incomplete(err.to_string()))?
            .ok_or_else(|| incomplete("a claim changed while it was being read"))?;
        let stale = now.saturating_sub(claim.epoch) > STALE_AFTER;
        let _ = writeln!(
            report.text,
            "{}  {}  {}  {}{}",
            claim.subject,
            claim.owner.agent,
            claim.role_name(),
            claim.owner.created,
            if stale { "  stale?" } else { "" }
        );
        let role = claim.role_name();
        let mut value = claim.response()?;
        value["role"] = json!(role);
        value["stale"] = json!(stale);
        claims.push(value);
    }
    if claims.is_empty() {
        report.text = "No local claims.\n".into();
    }
    report.field("claims", json!(claims));
    Ok(report)
}

pub(crate) fn run(
    args: ClaimArgs,
    repository: impl FnOnce(Option<&Path>, &str) -> error::Result<PathBuf>,
) -> u8 {
    let json = args.place.json;
    let result = execute(args, repository);
    render_report("claim", json, result)
}

fn execute(
    args: ClaimArgs,
    repository: impl FnOnce(Option<&Path>, &str) -> error::Result<PathBuf>,
) -> Result<Report> {
    let agent = claim_agent(args.agent.as_deref())?;
    let model = claim_model(args.model.as_deref())
        .map_err(|err| Refusal::usage("invalid-model", err.to_string(), HELP))?;
    let ctx = open_place(args.place, "stw claim", repository)?;
    if args.list {
        return list(&ctx);
    }
    if args.prune {
        return life::prune(&ctx, args.dry_run);
    }
    let target = target(&ctx, args.target.as_deref())?;
    let held = read_claim(&ctx.repo, &target.key).map_err(|err| incomplete(err.to_string()))?;
    let other = held
        .as_ref()
        .filter(|(_, claim)| claim.agent() != agent)
        .map(|(_, claim)| &claim.owner);
    if args.check {
        let legacy = legacy_owner(&target)?;
        let other = other.or(legacy.as_ref().filter(|own| own.agent != agent));
        let forced = args.force && other.is_some();
        if let Some(other) = other.filter(|_| !forced) {
            return Err(foreign(other));
        }
        let mut report = Report::new("shown");
        report.field("allowed", json!(true));
        report.field("override", json!(forced));
        report.field(
            "claim",
            held.as_ref()
                .map(|(_, claim)| claim.response())
                .transpose()?
                .unwrap_or(Value::Null),
        );
        report.text = if let Some(owner) = other {
            format!(
                "Override: {} is claimed by {} since {}.\n",
                target.subject, owner.agent, owner.created
            )
        } else {
            format!("Allowed: {}.\n", target.subject)
        };
        return Ok(report);
    }
    if let Some(other) = other.filter(|_| !args.steal) {
        return Err(foreign(other));
    }
    let expected = held.as_ref().map(|(oid, _)| *oid);
    if args.release {
        let mut report = Report::new("done");
        if expected.is_some() {
            update_claim(&ctx, (target.key, expected, None))?;
            report.writes = vec!["local-refs"];
        }
        report.field("released", json!(expected.is_some()));
        report.text = format!(
            "{}: {}.\n",
            if expected.is_some() {
                "Released"
            } else {
                "No claim"
            },
            target.subject
        );
        return Ok(report);
    }
    if let Some((_, claim)) = &held {
        if !args.steal {
            return claim_report(claim, Vec::new());
        }
    }
    if held.is_none() {
        if let Some(legacy) = legacy_owner(&target)?.filter(|owner| owner.agent != agent) {
            return Err(foreign(&legacy));
        }
    }
    let role = args.role.unwrap_or(if agent == "human" {
        Role::Human
    } else {
        Role::Author
    });
    // a reviewer or lander holds the Change for a step: it needs an owner of the work to give it back to
    let work_owner = held
        .as_ref()
        .and_then(|(_, claim)| claim.work_owner().map(str::to_owned));
    if matches!(role, Role::Reviewer | Role::Lander) && work_owner.is_none() {
        return Err(Refusal::usage(
            "no-owner",
            "a reviewer or lander claim needs a claim that names the owner of the work",
            HELP,
        ));
    }
    let who = Who {
        agent: agent.clone(),
        model,
        role,
    };
    let mut claim = life::compose(
        &ctx,
        &target.subject,
        &target.branch,
        target.head,
        &who,
        held.map(|(_, claim)| claim.owner),
    );
    if matches!(role, Role::Reviewer | Role::Lander) {
        claim.work_owner = work_owner;
    }
    claim.session = input_field(&std::env::var("STW_SESSION").unwrap_or_default())?;
    claim.task = input_field(args.task.as_deref().unwrap_or_default())?;
    claim.reference = input_field(args.reference.as_deref().unwrap_or_default())?;
    let oid = ctx.write_record(&serde_json::to_value(&claim)?)?;
    if let Err(mut refusal) = update_claim(&ctx, (target.key.clone(), expected, Some(oid))) {
        if let Some((_, winner)) =
            read_claim(&ctx.repo, &target.key).map_err(|err| incomplete(err.to_string()))?
        {
            if winner.owner.agent != agent {
                refusal = foreign(&winner.owner);
            }
        }
        refusal.writes = vec!["objects"];
        return Err(refusal);
    }
    let mut writes = vec!["objects", "local-refs"];
    match write_marker(&ctx, &target, &claim) {
        Ok(true) => writes.push("worktree-owner-marker"),
        Ok(false) => {}
        Err(err) => {
            let mut refusal = Refusal::new(
                "marker-write-failed",
                format!(
                    "claim saved, but could not write the worktree marker: {}",
                    err.message
                ),
                HELP,
            );
            refusal.writes = writes;
            return Err(refusal);
        }
    }
    claim_report(&claim, writes)
}

fn claim_report(claim: &Claim, writes: Vec<&'static str>) -> Result<Report> {
    let mut report = Report::new("done");
    report.field("claim", claim.response()?);
    report.writes = writes;
    report.text = format!("{} claimed by {}.\n", claim.subject, claim.owner.agent);
    Ok(report)
}

/// A concurrent packed-refs.lock can make gix try to delete an absent
/// packed-refs file before it removes the loose claim. Retry that single
/// deletion only while the original lease holds. Never replay a publication
/// that could have written a new claim or appended its reflog.
fn update_claim(ctx: &Ctx, update: super::store::RefUpdate) -> Result<()> {
    use std::time::{Duration, Instant};

    let started = Instant::now();
    loop {
        let refusal = match ctx.prepare_updates(std::slice::from_ref(&update), "claim", None) {
            Ok(publish) => match publish() {
                Err(err)
                    if update.2.is_none()
                        && err
                            .message
                            .ends_with("Could not commit packed-ref transaction")
                        && matches!(ctx.common.join("packed-refs").try_exists(), Ok(false)) =>
                {
                    err
                }
                result => return result,
            },
            Err(err) => err,
        };
        if refusal.code != "moved-since"
            || started.elapsed() >= Duration::from_secs(3)
            || ctx.reference(&update.0)? != update.1
        {
            return Err(refusal);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}
