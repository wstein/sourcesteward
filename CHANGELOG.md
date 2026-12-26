# Changelog

## Unreleased

## 0.7.0

See the [0.7.0 release notes](docs/release-notes-0.7.md) for highlights, upgrade instructions and breaking changes.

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
- `stw undo --autostash` carries staged and unstaged edits across worktree moves during undo.
- **Conflict reuse.** `stw change resolve` uses Git rerere on each conflict block. It reuses an earlier solution when
  the block matches, and leaves the remaining blocks for manual editing.
- **Undo and redo.** `stw undo` takes back operations of `sync`, `tidy` and `restack`, and of `change commit`,
  `absorb`, `save`, `rebase`, `restack` and `resolve --done`. `stw redo` puts them back. A ref that moved in the
  meantime is refused. `stw oplog operations` lists the journal.
- When undo or redo restores a parent Change with a new commit matching the tree of a child's base, it
  reconnects the child's linear commits to that parent and updates conflict records to follow the rewritten commits.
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
- `stw push` moves the default branch forward only. Preview outgoing commits with `stw push --plan`.
  The workspace settings file must authorize the origin before private records can be sent.
- `stw sync` fetches public records under `refs/stw/data` from origin. `stw push --data` sends the default branch
  first and then public records. With `--all`, projects go before the workspace.
- `stw --version` includes the target operating system and architecture.
- `stw repo bump` checks ancestry against origin and commits the updated submodule pointer locally.
- **Watch local Changes and GitHub.** New in 0.7, `stw watch --changes` reports local patch sets, reviews,
  claims, label changes, messages and landing without network access. To watch GitHub events in 0.6 and 0.7,
  select pull requests
  (`--prs`), reviews (`--reviews`), issues (`--issues`), failed workflow runs outside open PR head checks
  (`--workflows`), discussions
  (`--discussions`), wiki updates (`--wiki`) or branch tips (`--branch NAME`).
- **Local review.** `stw review start`, `post`, `comment`, `resolve`, `status` and `inbox` review a Change in the
  repository. A CLEAR vote is bound to the exact head and carries over a proven pure rebase.
- **Changelog per Change.** `stw review start` can propose an entry (`--changelog`, `--changelog-skip`).
  `stw change land` takes, replaces or skips it and writes it with the review result to the public change record
  (`stw data read changes CHANGE`; `stw push --data` sends it).
- **Claims, messages and records.** `stw claim` shows who works on a Change. `stw message` passes short messages
  between agents. `stw data` stores records under `refs/stw/data`; records are pushed only on request.
- `stw change repair --discard-head` prints a `git cherry-pick` command with the full discarded commit ID.
  It works after the backup ref expires as long as Git still has the commits.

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
