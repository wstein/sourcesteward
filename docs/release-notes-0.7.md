# SourceSteward 0.7.0

> **Legacy.** This release is no longer recommended. The install script and Homebrew command below no longer work.

The unit of work in 0.7 is the Change: a saved series of commits with its own worktree, local review and
landing, without a topic branch.

## Install

```sh
curl -fsSL https://wstein.github.io/sourcesteward/install.sh | sh
```

The script installs the latest release on macOS and Linux and checks the archive's SHA-256. With Homebrew, run
`brew install wstein/tap/stw`; the tap may follow the release with a delay. You can also download an archive from
the [0.7.0 release](https://github.com/wstein/sourcesteward/releases/tag/v0.7.0) and verify it against `SHA256SUMS`.

## Highlights

- **Changes** replace topic branches: own worktree, local review, fast-forward landing.
- **Stacks** replay as a whole; a conflict is kept and solved later.
- **Undo and redo** for `sync`, `tidy`, `restack` and Change operations.
- **Local review** with votes, findings and a changelog entry per Change.
- **Watch** local Changes without network access.

## Upgrade

From 0.6.0, check the breaking changes below. If you used a 0.7.0-dev build and share a journal or a review history
between clients, upgrade all of them to 0.7.0: older builds can miss operations or reject newer histories. See
[Cleanup and recovery](cleanup-and-recovery.md) and
[Review and watch](review-and-watch.md).

## Breaking changes since 0.6.0

- `stw absorb` is removed. Use `stw change absorb`, which also works on your own branch without a Change.
- The `workspace` command group is now `stw worktree`, without an alias. The former `worktree-{plan,apply}`
  commands are now `add-{plan,apply}`. JSON fields and error codes say `worktree` instead of
  `workspace`. The worktree JSON schema version rises from 1 to 2.

## New

### Changes

- **Changes.** `stw change start` creates a Change in a detached worktree under `.worktrees/`. `save`, `commit`,
  `absorb`, `rewrite reword`, `prepare`, `publish`, `land`, `abandon` and `reopen` cover its life cycle.
  `land` moves the local target fast-forward only and never pushes.
- **Stacks and conflicts that can wait.** A Change can follow another Change. `stw change rebase` and
  `stw change restack` record a conflict in the commits and go on; landing, publishing and review stay blocked
  until `stw change resolve` has solved it. `stw status` and `stw change show` name the files.
- **Whole-stack replay.** `stw change restack` replays the whole line of Changes, and one `stw undo` restores it.
  `stw change resolve` solves the oldest conflict of the line and replays the Changes above each solution.
- **Autostash.** `stw change rebase` and `stw change restack` carry staged and unstaged edits with `--autostash` or
  `rebase.autoStash`. When the edits do not fit the new head, a ref under `refs/stw/autostash/` keeps them and the
  output names it. The stash list is not used.
- When keeping a folder would undo a deletion, `stw change rebase` reports `blocked-deletion` in JSON.
  The stored conflict remains `modify-delete`.
- **Conflict reuse.** `stw change resolve` uses Git rerere on each conflict block. It reuses an earlier solution when
  the block matches, and leaves the remaining blocks for manual editing.
- `stw change recover ID --list` lists pinned autostash edits. `stw change recover ID REF` restores the selected
  edits in a new detached worktree. After saving them, use `stw change recover ID --drop REF` to remove only that
  pin. Both commands take the full ref from the list.
- `stw change restack ID --onto TARGET` moves the selected Change and its descendants to another Change or branch.
- `stw change land ID --stack` lands saved Changes bottom first. Each landing range needs CLEAR. The command
  skips auto-save.
- `stw change diff` escapes control characters for display. Use `--raw` for the exact patch and `stw change log`
  to inspect saved commits.
- Set `STW_ACTOR` to identify the caller before starting a Change. The deprecated `STW_AGENT` alias warns.
  JSON includes `actor` alongside the deprecated `agent` field.
- `stw change path ID` prints the worktree path. `stw change diff --since-review` compares with the last
  nonzero Code-Review vote, including a negative vote.
- `stw change land` and `abandon` move the whole worktree, ignored files included, to `.worktrees/.trash/`.
  `stw change purge` previews deletions and `--apply --plan-sum SUM` carries them out. By default abandoned entries
  are kept for 30 days and landed entries for 3 days, then the oldest go until the trash is within 2 GiB.
- Without a terminal, `stw change start`, `rebase` and `restack` require a caller (`STW_ACTOR`), previews included.
  `save`, `prepare` and `rewrite reword` require one when they would replace a head that has a current CLEAR.
- `stw change reconcile` closes open Changes whose work is on the target already. `stw sync` does this too.
- `stw change set` renames a Change (`--name`), postpones it (`--postponed`), and records a work item
  and a topic. `change list` filters by label, work item and topic and shows unsaved counts.
- `prepare`, `land` and `publish` save outstanding commits first and refuse when a save would leave commits out.
- Commits of a Change carry an `Stw-Id` trailer. `save` adds a missing one; `stw change hook install` sets up an
  optional `commit-msg` hook. `commit` and `prepare` warn about malformed subjects and missing changelog trailers.
- Commits written by `stw` are signed where Git is configured to sign.
- `stw change repair` fixes the stored predecessor links of a Change and discards a stray second head.
  `stw change repair --discard-head` prints a `git cherry-pick` command with the full discarded commit ID.
  It works after the backup ref expires as long as Git still has the commits.
- `stw change rebase` and `restack` keep the new base at names that two things need and record the other
  versions for resolution.
- `stw change resolve` lists the files that rerere wrote, the files that still need edits and the command that
  undoes a saved solution. `stw redo --help` lists the Change operations.
- `stw change backfill-records` adds missing commit lists to records of landed Changes.

### Undo and redo

- **Undo and redo.** `stw undo` takes back operations of `sync`, `tidy` and `restack`, and of `change commit`,
  `absorb`, `save`, `rebase`, `restack` and `resolve --done`. `stw redo` puts them back. A ref that moved in the
  meantime is refused. `stw oplog operations` lists the journal.
- `stw undo --autostash` carries staged and unstaged edits across worktree moves during undo.
  Undo also honors `rebase.autoStash`. Use `--no-autostash` to require clean tracked files.
- When undo or redo restores a parent Change with a new commit matching the tree of a child's base, it
  reconnects the child's linear commits to that parent and updates conflict records to follow the rewritten commits.

### Review and landing

- **Local review.** `stw review start`, `post`, `comment`, `resolve`, `status` and `inbox` review a Change in the
  repository. A CLEAR vote is bound to the exact head and carries over a proven pure rebase.
- **Changelog per Change.** `stw review start` can propose an entry (`--changelog`, `--changelog-skip`).
  `stw change land` takes, replaces or skips it and writes it with the review result to the public change record
  (`stw data read changes CHANGE`; `stw push --data` sends it).
- `stw change land --reviewed` accepts a carried CLEAR; `--expect-target` fast-forwards a checked-out target and
  refuses when local changes are touched.
- A reviewer can withdraw their own finding; the author of a follow-up Change can resolve a finding with
  `--by-change`.
- Review finding numbers continue across the patch sets of a Change.
- The help and notices of `stw message` say that only the rules of the reader's owner decide whether a message may
  assign work. A message is never an approval.
- The previews of `stw change land` and `reconcile` report when the public record would be refused.
- `stw topic plan` writes a plan for landing a topic branch on `main`. `stw topic apply` (owner only) pushes it
  fast-forward and then deletes the topic branch, on the remote and locally.

### Branches and worktrees

- `stw restack prepare`, `apply` and `undo` replay one local branch with a plan file.
- `stw worktree commit-plan` selects single hunks of the working tree without staging them.

### Sync, push and records

- `stw push` moves the default branch forward only. Preview outgoing commits with `stw push --plan`.
  The workspace settings file must authorize the origin before private records can be sent.
- `stw sync` fetches public records under `refs/stw/data` from origin. `stw push --data` sends the default branch
  first and then public records. With `--all`, projects go before the workspace.
- `stw repo bump` checks ancestry against origin and commits the updated submodule pointer locally.
- **Claims, messages and records.** `stw claim` shows who works on a Change. `stw message` passes short messages
  between agents. `stw data` stores records under `refs/stw/data`; records are pushed only on request.

### Status, watch and CI

- **Watch local Changes and GitHub.** New in 0.7, `stw watch --changes` reports local patch sets, reviews,
  claims, label changes, messages and landing without network access. To watch GitHub events in 0.6 and 0.7,
  select pull requests
  (`--prs`), reviews (`--reviews`), issues (`--issues`), failed workflow runs outside open PR head checks
  (`--workflows`), discussions
  (`--discussions`), wiki updates (`--wiki`) or branch tips (`--branch NAME`).
- `stw status` shows open Changes with phase, land blocker, changed files and predicted conflict hotspots, and
  lists forgotten or dirty worktrees. `--timeout` limits the whole run.
- `stw ci` lists CI runs and jobs of the tested commits of the default branch. `stw status` no longer reports the
  default branch as green while a run of its head is unfinished or failed.
- A watch stream says why it stopped.

### Tools

- `stw --version` includes the target operating system and architecture.
- `stw clone` clones a repository and fetches its records.
- `stw doctor records` checks the integrity of local records.
- A glossary is part of the documentation, and the command reference is generated from the CLI.

## Fixed

- Interrupts during `sync restore` no longer leave some refs or files only partly restored.
- `stw status` keeps open Changes when reading statistics is slow, counts commits faster in workspaces with many
  closed Changes, and keeps its columns aligned with long names.
- Unreadable or nested submodules no longer block unrelated paths or mark a clean checkout as dirty.
- Text output escapes control and invisible characters from names, paths, reasons and Git messages, and marks
  truncated text.
- Ancestry checks follow the commit graph even when commit dates are out of order.
- `stw watch --all` no longer reports switched-off discussions or wikis as errors.
