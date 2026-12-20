# Changelog

## Unreleased

> Frozen release-draft input: keep the existing entries, but do not add or edit this block. Future release notes are drafted from commit trailers.

- **`stw change start` refuses an empty name.** `--name` is required and must contain more than blanks: a missing,
  empty or blank name is refused with the new code `name-required` (exit 2, next
  `stw change start --name "<what the change does>"`), also with `--dry-run`; no record, ref or worktree is written.
  Records that already have an empty name are read and shown as before.
- **`stw change prepare` and `stw change save` carry a CLEAR over a pure rebase.** After the rewrite they run the proof of
  `stw review carry` for the new head and write the `Carried-over:` action when the patch ID of the range and of every
  commit are equal (same order, no merge), the directly preceding patch set has an open request and an effective CLEAR
  of an independent reviewer who is neither the carrying agent nor the owner, and no `FINDINGS` or open blocker stands.
  Otherwise nothing is written. JSON `carry` in both commands; no new option. `land --reviewed` still needs a direct CLEAR.
  A base change that alters what the diff leaves alone does not stop the carry (rule of the patch ID);
  see "Carry over a pure rebase by itself" in `docs/review-and-watch.md`.
- **`stw change publish` works for a landed Change.** Landed and published are independent facts: the gate (independent
  CLEAR on the stored head), the lease, `--expect` and the push are as for an open Change, the fact `published` is written
  into the closed record and shown by `stw change show`, and the status stays `landed`. A landed Change has no worktree,
  so there is no `unsaved-commits` check. An abandoned Change is refused with the new code `change-abandoned`
  (next: `stw change reopen`); the code `change-closed` remains for other closed states.
- **`stw change absorb`.** Folds the staged hunks into the commits of the current Change only: the stack is the base of
  the Change up to the HEAD of its worktree (no `--base`, no `--max-stack`), a hunk whose lines come from a commit outside
  it is skipped as `outside-change`. Plan by default, `--apply --plan-sum SUM` folds it with the backup ref and op log
  of `stw absorb`; the detached HEAD moves, and the way back is `git reset --soft OLD` (`stw undo` moves branches only). Run `stw change save` afterwards (the save reads the fold as a
  rewrite that replaces the old head). Outside a Change worktree it refuses with `not-a-change`. `stw absorb` is unchanged.
- **Breaking: "workspace" names the workspace repository only.** The checkout of a Change is a worktree, and the
  command group `stw workspace` is `stw worktree`, with no alias for the old name. `worktree-plan` and
  `worktree-apply` are `add-plan` and `add-apply`; the other subcommands keep their names. JSON of `stw change`
  (`schema_version` 3): `workspace` is `worktree`, `workspace_state` is `worktree_state`, `workspaces` is `worktrees`,
  `workspace_removed` is `worktree_removed`. JSON of `stw worktree` (`schema_version` 2): `command` reads
  `worktree <subcommand>`. Error codes `workspace-*` are `worktree-*`, `no-workspace` is `no-worktree`,
  `caller-in-workspace` is `caller-in-worktree`, `change-workspace-required` is `change-worktree-required`. The
  local record of a Change (`<common>/stw/changes/<id>.json`) names its checkout `worktree`; a record that still has
  the key `workspace` is read as `worktree` and written as `worktree`; a record without a key uses `.worktrees/<id>`.
  Commits of this rename are marked `!`; this entry is their breaking-change note. The stored checkpoint format `stw-workspace-v1` is unchanged.
- **Breaking: closing a Change moves its worktree to a trash.** `stw change land` and `stw change abandon` move the whole
  worktree, ignored files included, to `<repo>/.worktrees/.trash/<id>-<UTC date>` with `git worktree move` instead of
  copying the ignored files to `<git dir>/stw/changes/<id>.ignored/` and removing the worktree. The 64 MiB limit, the
  error `large-ignored`, the options `--force`/`--discard-large` of `land` and `abandon`, the `nested-repository`
  refusal, the finding `stale-temp-archive` and the `leftover` folder of an interrupted close are gone. JSON of
  `abandon` and `land`: `removed_ignored`, `not_archived`, `archive` and `leftover` are `trash` (the new folder or
  null). `stw change reopen ID` moves the newest trash entry back (JSON `from`, `trash`; `--fresh` makes a clean
  worktree when it is gone, error `trash-missing`); a copy of an older version is still restored. New: `stw change purge`
  (plan by default; an abandoned Change stays 30 days, a landed one 3 days, 30 when the kind is unknown; `--older-than Nd`
  replaces both; `--max-size SIZE`, default 2GiB, oldest first; `--apply --plan-sum SUM`). `stw status` leaves the
  worktrees in the trash out of its count and list.
- **`stw undo`.** Takes back the newest operation of the current worktree, or the operation named by its id:
  `sync`, `tidy`, `absorb` and `restack` write each ref change into a journal (`<git dir>/stw/journal`, 30 days,
  at least 50 operations; `stw oplog operations` lists it). A ref that moved since is refused; an operation of
  another worktree needs `--force`; `--dry-run` shows the plan. An interrupted undo is finished by the next
  `stw undo`. The way back of `absorb` works with a staged change left over (#69). Not covered yet:
  `change land`, `change abandon`, `commit`, the worktrees `tidy` removes.
- **`stw redo`.** Puts back what `stw undo` took back: the newest undo of the current worktree that was not redone, or
  the undo named by its id. A ref that moved since is refused and never overwritten; `--dry-run` shows the plan; an
  interrupted redo is finished by the next `stw redo` or closed with `--abort`. Afterwards `stw undo` offers the
  operation again. The journal keeps an operation and its undo while a kept undo or redo names them.
- **`stw redo` refuses after a later operation.** A `sync`, `tidy`, `absorb` or `restack` that moved a ref after the undo
  ends the redo (`moved-since`), with or without an ID. A `sync` redo refuses when an untracked or ignored file is in
  the way (`file-in-the-way`). `--abort` completes an interrupted undo or redo whose refs stand at their values.
- The test-only switch `STW_JOURNAL_NO_FSYNC` is now `STW_TEST_JOURNAL_NO_FSYNC`.

## Draft of 0.7.0

> Drafted from the `User-visible:` trailers of the commits since v0.6.0. The entries of `Unreleased` above also belong
> to 0.7.0. The owner merges both blocks and sets the version when the release is made.

### New

- **Claims name a role.** `stw claim` records a role and the Git name of a human, and `stw claim --prune` releases the
  claims of landed and abandoned Changes. `stw` shows who works on a Change (agent, model, role) in the Change and
  status JSON, and `review start`, `land`, `publish` and `abandon` release the claim.
- **Review.** `stw review post` accepts an optional Change ID and refuses a head that does not belong to it with
  `head-not-in-change`. The author of a follow-up Change can close a review finding with
  `stw review resolve --by-change`.
- **Landing.** `stw change land --reviewed` accepts a CLEAR that `stw` carried over a pure rebase, and
  `stw change land --expect-target` fast-forwards a checked-out target itself and refuses with
  `target-worktree-dirty` when local changes are touched.
- **Status.** `stw status` shows the changed files of each open Change, lists forgotten or dirty worktrees per
  repository, shows `awaiting-clear` for a Change that has a vote but still needs an independent CLEAR, reports a
  Change that `land` would refuse as `blocked` with the land code, and says why its commit and line counts are unknown.
  A repository with unsaved, blocked, ready or change-requested Changes counts as needing attention. Predicted
  conflict hotspots of overlapping saved open Changes are reported, and `stw status --json` lists base and worktree for
  each open Change.
- **`stw change repair [ID]`** sets `supersedes` from false to true on edges that today's rules prove to be a
  replacement, so `land` no longer sees a second work head.
- **`stw change abandon --reason TEXT`**, and `stw change show` prints the reason.
- **`stw change commit --amend`** adds a missing `Stw-Id` trailer to the head commit instead of refusing it.
- **Command reference.** The Markdown of the command reference is generated directly with `--write PATH`.

### Fixed

- `stw change save` no longer keeps the fixup commit of a `rebase --autosquash` as a second work head, and keeps the
  work of a rebase that was quit or dropped as before.
- `stw change land` accepts a Change whose record keeps a commit that the head already contains in substance.
- `stw review carry` refuses a patch set that is not directly preceding, and `stw change land --reviewed` refuses a
  carried CLEAR whose chain passes over `FINDINGS`.
- A CLEAR is carried over a rebase when the commit moves a file that the new base changed.
- `stw change save` no longer suggests a base when the commit titles of the Change are not unique.

## 0.6.0

### New since 0.5.0

- **Watch branch pushes.** `stw watch --all` includes each repository's default
  branch. Repeat `--branch NAME` to select named branches, or use `--all-branches`
  to watch every branch.
- **Customize watch output per event.** Define templates in `watch.toml`, load a
  separate TOML file with `--template`, or override individual events with
  `--template-string KIND=TEXT`. JSON Lines remains the default and the
  JSON journal retains all events when templates are enabled.
- **Install without Homebrew.** The release installer checks the archive's
  SHA-256 before installing `stw` into a user-writable directory on macOS
  and Linux.
- **Find guides and agent instructions.** The documentation site has dedicated
  guides, and CLI help links to the agent guide.
