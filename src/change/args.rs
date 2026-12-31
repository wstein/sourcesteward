//! Command arguments for the Change entry point.
use super::*;

const ABSORB_HELP: &str = "\
New in stw (no Go counterpart); limits: docs/worktrees-and-handoff.md, section `stw change absorb`. Without --apply,
computes the PLAN of folding the staged changes into the commits that own the changed lines (the method of
git-absorb: the newest commit of the stack whose changes do not commute with the hunk) and writes nothing. --apply
folds that plan, and only when --plan-sum is the plan's checksum: an op log backup ref is written first. The way back
is `stw undo ID` (named in the output; index and files are not touched). Git only: a jj or GitButler checkout is
refused.

Where it works:
  in the detached worktree of an open change: the stack is the base of the change up to HEAD (no --base and no
  --max-stack); run `stw change save` afterwards
  on a branch without a change: the stack is your own commits on the branch that no remote-tracking branch and
  no other local branch contains, up to a merge commit or a foreign commit (--base, --max-stack)
A landed commit is never a target. It refuses on a default branch (main, master, init.defaultBranch, the branch a remote's HEAD names),
on a branch that changes were landed in, during a merge, rebase, cherry-pick or revert, with a detached HEAD outside
a change and in the worktree of a closed change.

Exit codes:
  0  a plan was produced (also when every hunk is skipped), or --apply folded the plan
  1  a started operation or required read failed
  2  a usage error or precondition was refused before writing";

#[derive(Args)]
pub(crate) struct ChangeArgs {
    #[command(subcommand)]
    pub(super) command: Option<ChangeCommand>,
    /// Also list closed changes
    #[arg(long)]
    pub(super) all: bool,
    #[command(flatten)]
    pub(super) place: Place,
}

/// Which repository, and the output form.
#[derive(Args)]
pub(super) struct Place {
    /// Print one JSON object instead of text
    #[arg(long, global = true)]
    pub(super) json: bool,
    /// Run as if stw had been started in PATH
    #[arg(short = 'C', value_name = "PATH", global = true)]
    pub(super) directory: Option<PathBuf>,
    /// Repository of the workspace (name as printed by stw) [default: that of the current directory]
    #[arg(long, value_name = "NAME", global = true)]
    pub(super) repo: Option<String>,
    /// Workspace root [default: repository or superproject of the current directory, else $STW_ROOT]
    #[arg(long, value_name = "PATH", global = true)]
    pub(super) root: Option<PathBuf>,
}

#[derive(Subcommand)]
pub(super) enum ChangeCommand {
    /// Changes the repository: a new change and its detached worktree in .worktrees/
    ///
    /// Set STW_ACTOR to the agent, person or script name. At a terminal the default is human.
    Start {
        /// What the change is for (required, not blank)
        #[arg(long, value_name = "TEXT")]
        name: Option<String>,
        /// Where the change starts [default: HEAD on a durable branch or in a Change, else the tip of the default branch]. Elsewhere HEAD means that tip too
        #[arg(long, value_name = "REV")]
        base: Option<String>,
        /// Work item of the change: WI-<digits> (backlog entry) or <owner>/<repo>#<n> (GitHub issue)
        #[arg(long, value_name = "ID")]
        wi: Option<String>,
        /// Topic that groups several changes: a short slug such as stack-1
        #[arg(long, value_name = "NAME")]
        topic: Option<String>,
        /// Show what would happen and write nothing
        #[arg(long)]
        dry_run: bool,
    },
    /// Changes a change: set its name, postpone it, or set or remove its work item and topic (an empty value removes these two)
    Set {
        /// Change id or a unique prefix of at least 4 characters
        id: String,
        /// New name: what the change is for (not blank); head, commits and reviews stay
        #[arg(long, value_name = "TEXT")]
        name: Option<String>,
        /// Work item: WI-<digits> or <owner>/<repo>#<n>; one per change
        #[arg(long, value_name = "ID")]
        wi: Option<String>,
        /// Topic: a short slug such as stack-1
        #[arg(long, value_name = "NAME")]
        topic: Option<String>,
        #[arg(long, hide = true, value_name = "BRANCH|ID")]
        follows: Option<String>,
        /// Postpone the change, with a short reason; save, rewrite reword, review start and land refuse it until --no-postponed
        #[arg(long, value_name = "REASON", conflicts_with = "no_postponed")]
        postponed: Option<String>,
        /// End the postponed state
        #[arg(long)]
        no_postponed: bool,
        /// Show what would be recorded and write nothing
        #[arg(long)]
        dry_run: bool,
    },
    /// Changes a change: record the head of its worktree (commit, amend, rebase, rewrite); a pure rebase carries the CLEAR
    Save {
        /// Change id or a unique prefix of at least 4 characters [default: that of the current worktree]
        id: Option<String>,
        /// Refuse unless the recorded head is this full commit id
        #[arg(long, value_name = "SHA")]
        expect_head: Option<String>,
        /// Also record this commit as the base (after a rebase with conflicts); the commits from REV to the head must all be the change's own
        #[arg(long, value_name = "REV")]
        base: Option<String>,
        /// Show what would be recorded and write nothing
        #[arg(long)]
        dry_run: bool,
    },
    /// Changes a change: check rewrite edges and repair an unambiguous base link after a manual rebase and save
    Repair {
        /// Change id or a unique prefix of at least 4 characters [default: that of the current worktree]
        id: Option<String>,
        /// Discard this stray work head (full or short commit id); only the owner of the change. Its commits stay in a backup ref
        #[arg(long, value_name = "SHA")]
        discard_head: Option<String>,
        /// Show what would be recorded and write nothing
        #[arg(long)]
        dry_run: bool,
    },
    /// Manage the optional commit-msg hook that adds Stw-Id in a Change worktree
    Hook {
        #[command(subcommand)]
        action: HookCommand,
    },
    /// Changes the worktree: commit tracked edits and intent-to-add files with the Change's Stw-Id trailer
    Commit {
        /// Change id or unique prefix [default: that of the current worktree]
        id: Option<String>,
        /// Commit message (subject and optional body)
        #[arg(short, long, value_name = "TEXT")]
        message: String,
        /// Replace the tip with all tracked edits unless paths limit them. For the message alone use change rewrite reword.
        #[arg(long)]
        amend: bool,
        /// Leave unknown new files out this time. Name missing files explicitly to confirm their removal.
        #[arg(long)]
        tracked: bool,
        /// Commit only these files relative to the worktree root. Name new files or mark them with git add -N. Staged edits must match the worktree.
        #[arg(last = true, value_name = "PATH")]
        paths: Vec<String>,
    },
    /// Changes the worktree or your own branch: fold the staged changes into your own commits (a plan; --apply folds)
    #[command(after_help = ABSORB_HELP)]
    Absorb {
        /// The plan is the default; accepted so that `--apply --plan-sum SUM` reads the same way
        #[arg(long)]
        plan: bool,
        /// Fold the staged changes of the plan. Requires `--plan-sum`. Writes a backup ref first.
        #[arg(long)]
        apply: bool,
        /// SHA-256 `plan_sum` of the plan this fold must match
        #[arg(long, value_name = "SUM", requires = "apply")]
        plan_sum: Option<String>,
        /// A hunk whose lines come from several commits goes to the newest of them instead of being skipped as ambiguous
        #[arg(long)]
        ambiguous_newest: bool,
        /// Branch without a change only: the stack is REV..HEAD (REV an ancestor of HEAD) and the limit does not apply; commits
        /// of the default branch stay out
        #[arg(long, value_name = "REV")]
        base: Option<String>,
        /// Branch without a change only: at most N commits in the stack, without --base [default: 10]
        #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..=100_000))]
        max_stack: Option<u32>,
        /// Print the human list (the default)
        #[arg(long, conflicts_with = "json")]
        human: bool,
    },
    /// Changes the worktree: change the commits of an open Change (a plan; --apply carries it out)
    Rewrite {
        #[command(subcommand)]
        op: RewriteCommand,
    },
    /// Reads the worktree: verify Change trailers above an exact base and print the review head
    Check {
        /// Change id or unique prefix [default: that of the current worktree]
        id: Option<String>,
        /// Full commit id of the excluded base
        #[arg(long, value_name = "SHA")]
        base: String,
    },
    /// Reads the open changes (the same as `stw change`)
    List {
        /// Also list closed changes
        #[arg(long)]
        all: bool,
        /// Require this local label (repeatable, all values must match)
        #[arg(long = "label", value_name = "LABEL")]
        labels: Vec<String>,
        /// Only changes with this work item
        #[arg(long, value_name = "ID")]
        wi: Option<String>,
        /// Only changes with this topic
        #[arg(long, value_name = "NAME")]
        topic: Option<String>,
    },
    /// Rebase and save a Change for review without moving the target; a pure rebase carries the CLEAR
    Prepare {
        /// Change id or a unique prefix of at least 4 characters
        id: String,
        /// Full target branch ref
        #[arg(long, value_name = "REF")]
        into: String,
        /// Exact saved Change head
        #[arg(long, value_name = "SHA")]
        expect_head: String,
        /// Exact current target commit
        #[arg(long, value_name = "SHA")]
        expect_target: String,
    },
    /// Changes the repository: replay the whole linear stack, bottom first, keeping conflicts and one undo
    ///
    /// Without a terminal, set STW_ACTOR before running this command, including --dry-run.
    Restack {
        #[command(flatten)]
        local: super::autostash::Options,
        /// Any Change of the stack or its unique prefix
        id: String,
        /// Move this Change and its successors onto an open Change or branch and record the new base
        #[arg(long, value_name = "ID|BRANCH")]
        onto: Option<String>,
        /// Preview the moves, new link and conflicts without changing refs or files
        #[arg(long)]
        dry_run: bool,
    },
    /// Changes the repository: replay the saved commits of a change onto what it follows; a conflict is kept and does not stop it. A blocked-deletion conflict keeps a file that would return with its folder
    ///
    /// Without a terminal, set STW_ACTOR before running this command, including --dry-run.
    Rebase {
        #[command(flatten)]
        local: super::autostash::Options,
        /// Change id or a unique prefix of at least 4 characters
        id: String,
        /// Branch to rebase onto instead of the branch or Change it follows
        #[arg(long, value_name = "BRANCH")]
        onto: Option<String>,
        /// Show the plan; write nothing
        #[arg(long)]
        dry_run: bool,
    },
    /// Changes the repository: recover pinned autostash edits in a new detached worktree, keeping the pin
    Recover {
        /// Change id or unique prefix, or full undo or sync ID from stw edits list
        id: String,
        /// Full recovery ref from --list [default: newest pin, if unique]
        #[arg(conflicts_with_all = ["list", "drop"])]
        pin: Option<String>,
        /// Show this Change's recovery refs, newest first, without writing
        #[arg(long, conflicts_with = "drop")]
        list: bool,
        /// Remove only this full recovery ref, leaving all worktrees alone
        #[arg(long, value_name = "REF")]
        drop: Option<String>,
    },
    /// Changes the repository: resolve the oldest conflict with Git rerere when every block matches, or open it in its owner’s worktree
    Resolve {
        /// Change id or a unique prefix of at least 4 characters
        id: String,
        /// The files are solved. Name every file that has no marker blocks: it is taken as it is now, or as deleted
        #[arg(long, value_name = "PATH", num_args = 0.., conflicts_with = "abort")]
        done: Option<Vec<String>>,
        /// Leave the conflict open; what was edited is kept in a commit
        #[arg(long)]
        abort: bool,
    },
    /// Changes the repository: fast-forward the target and close the change in place. Its worktree stays until stw tidy apply
    Land {
        /// Land this Change and all open Changes below it bottom first, requiring CLEAR on every exact range
        #[arg(long, conflicts_with_all = ["reviewed", "check", "changelog", "changelog_skip"])]
        stack: bool,
        #[command(flatten)]
        changelog: super::changelog::ChangelogOptions,
        /// Change id or a unique prefix of at least 4 characters
        id: String,
        /// Target branch or full ref [default: main, else master]; a remote-tracking branch is only proved
        #[arg(long, value_name = "BRANCH")]
        into: Option<String>,
        /// Run this shell command in the worktree on the exact head before the move (repeatable)
        #[arg(long, value_name = "CMD")]
        check: Vec<String>,
        /// The reviewed head in full; refuses any other and never rebases; a head that the target has closes the change, other saved heads stay in refs/stw/recovery
        #[arg(long, value_name = "SHA")]
        expect_head: Option<String>,
        /// The target commit in full; requires --expect-head and --into with a full ref name
        #[arg(long, value_name = "SHA", requires_all = ["expect_head", "into"])]
        expect_target: Option<String>,
        /// Require an independent CLEAR for the exact leased landing range: direct, or carried by stw over a pure rebase
        #[arg(long, requires_all = ["expect_head", "expect_target"])]
        reviewed: bool,
        /// How long the closed change is kept
        #[arg(long, value_name = "N", default_value_t = close::DEFAULT_EXPIRY_DAYS)]
        expires_days: u64,
        /// Show what would happen and write nothing
        #[arg(long)]
        dry_run: bool,
    },
    /// Changes the repository: close the open changes whose work reached the target without land (a ff merge, a rebase merge)
    #[command(after_help = help::RECONCILE_HELP)]
    Reconcile {
        /// Change ids or unique prefixes of at least 4 characters [default: every open change]
        ids: Vec<String>,
        /// The target of the Change or a remote-tracking copy of it, which is only proved [default: both]
        #[arg(long, value_name = "BRANCH")]
        into: Option<String>,
        /// Show what would be closed and write nothing
        #[arg(long)]
        dry_run: bool,
    },
    /// Changes the repository with --apply: the list of commits that records of landed changes lack
    #[command(name = "backfill-records", after_help = help::BACKFILL_HELP)]
    BackfillRecords {
        /// Target for a record that names none: branch or full ref
        #[arg(long, value_name = "BRANCH")]
        into: Option<String>,
        /// Changes the repository: write the lists into the records, marked as derived (`stw undo` takes them back)
        #[arg(long)]
        apply: bool,
        /// Write only while the plan has this sum, as a run without --apply prints it
        #[arg(long, value_name = "SUM", requires = "apply")]
        plan_sum: Option<String>,
    },
    /// Changes GitHub or another remote: push the saved head of an open or landed change with an independent CLEAR to a branch of it (no undo)
    Publish {
        /// Change id or a unique prefix of at least 4 characters
        id: String,
        /// Explicit branch name on the remote (required; refs/stw stays local)
        #[arg(long, value_name = "NAME")]
        branch: Option<String>,
        /// Remote [default: the one published last, else origin]
        #[arg(long, value_name = "NAME")]
        remote: Option<String>,
        /// Update the branch only while it is at this commit (40 lower-case hex digits; sets the lease)
        #[arg(long, value_name = "SHA")]
        expect: Option<String>,
        /// Show what would happen; write and send nothing
        #[arg(long)]
        dry_run: bool,
    },
    /// Reads or modifies repository-local Change labels
    Label {
        /// Change id or a unique prefix of at least 4 characters
        id: String,
        #[command(subcommand)]
        action: Option<label::Action>,
        /// Agent ID [default: STW_ACTOR, then human at a terminal, else unknown]
        #[arg(long, alias = "as", global = true)]
        agent: Option<String>,
        /// Preview a label change without writing
        #[arg(long, global = true)]
        dry_run: bool,
    },
    /// Changes the repository: close a change without landing it and remove its worktree
    Abandon {
        /// Change id or a unique prefix of at least 4 characters
        id: String,
        /// How long the closed change is kept
        #[arg(long, value_name = "N", default_value_t = close::DEFAULT_EXPIRY_DAYS)]
        expires_days: u64,
        /// Why the change is given up (optional; at most 240 characters, no control character; blank means none)
        #[arg(long, value_name = "TEXT")]
        reason: Option<String>,
        /// Also close over changed, staged and untracked files (only the owner of the change): they move to the trash with the worktree. `reopen` is the way back until `stw change purge --apply` deletes the trash entry
        #[arg(long)]
        discard: bool,
        /// Show what would happen and write nothing
        #[arg(long)]
        dry_run: bool,
    },
    /// Changes the repository: bring a closed change back into a worktree (the way back of abandon and land)
    Reopen {
        /// Change id or a unique prefix of at least 4 characters
        id: String,
        /// Make a clean worktree at the recorded head instead of the one in the trash (its ignored files are not restored)
        #[arg(long)]
        fresh: bool,
        /// Show what would happen and write nothing
        #[arg(long)]
        dry_run: bool,
    },
    /// Changes the repository: delete old or large entries of the trash of closed worktrees (a plan; --apply deletes)
    Purge {
        /// Delete entries closed at least this long ago, as days (30d); replaces the defaults of 30 days for an abandoned and 3 days for a landed Change (30 when the kind is unknown)
        #[arg(long, value_name = "Nd")]
        older_than: Option<String>,
        /// Then delete the oldest entries until the trash is at most this large (2GiB, 500MiB); kept entries count, a hard link once per link, a sparse file at its apparent size
        #[arg(long, value_name = "SIZE", default_value = trash::DEFAULT_MAX_SIZE)]
        max_size: String,
        /// Delete what the plan names; needs --plan-sum
        #[arg(long)]
        apply: bool,
        /// The plan_sum of the plan to apply
        #[arg(long, value_name = "SUM")]
        plan_sum: Option<String>,
    },
    /// Print the saved patch from base to head, optionally limited to literal repository paths
    Diff {
        /// Change id or prefix [default: current Change worktree]
        id: Option<String>,
        /// Compare with the last reviewed head, refusing an incompatible base
        #[arg(long)]
        since_review: bool,
        /// Send an exact, unescaped binary-capable patch to a pipe or file (refused on a terminal)
        #[arg(long, conflicts_with = "json")]
        raw: bool,
        /// Literal paths from the repository root
        #[arg(last = true)]
        paths: Vec<String>,
    },
    /// Print the local worktree path alone
    Path {
        /// Change id or a unique prefix of at least 4 characters
        id: String,
    },
    /// List saved commits from base to head, newest first
    Log {
        /// Change id or prefix [default: current Change worktree]
        id: Option<String>,
    },
    /// Reads one change with its history, by its id or by one of its commits
    Show {
        /// Change id (or a unique prefix of at least 4 characters) or commit hash (full or abbreviated, at
        /// least 4 hex digits)
        #[arg(value_name = "ID_OR_HASH")]
        id: String,
    },
}

#[derive(Subcommand)]
pub(super) enum RewriteCommand {
    /// Give one commit of an open Change a new message, also an older one (a plan; --apply rewrites and saves)
    #[command(after_help = REWORD_HELP)]
    Reword {
        /// The commit, between the base and the saved head of its Change
        commit: String,
        /// The whole new message; the Stw-Id trailer is added when it lacks
        #[arg(short, long, value_name = "TEXT", allow_hyphen_values = true)]
        message: String,
        /// The plan is the default; accepted so that `--apply --plan-sum SUM` reads the same way
        #[arg(long, conflicts_with = "apply")]
        plan: bool,
        /// Rewrite, move HEAD and save. Requires `--plan-sum`. Writes a backup ref first.
        #[arg(long)]
        apply: bool,
        /// SHA-256 `plan_sum` of the plan this reword must match
        #[arg(long, value_name = "SUM", requires = "apply")]
        plan_sum: Option<String>,
    },
}

const REWORD_HELP: &str = "Only the message changes: the commit and the ones above it get new ids with the same files and authors, \
and the index and the files of the worktree are not touched. The worktree must be at the saved head. A CLEAR is carried \
over. `stw undo` in the worktree takes the reword back.";

#[derive(Subcommand)]
pub(super) enum HookCommand {
    /// Read the repository: show the state of the commit-msg hook
    Status,
    /// Change the repository: install the hook once for this clone
    Install {
        /// Run the existing executable hook first and restore it on removal
        #[arg(long)]
        chain: bool,
    },
    /// Change the repository: remove the unmodified hook and restore any hook it calls
    Remove,
}
