//! Public long help for the Change command.
pub(crate) const HELP: &str = "\
A change is an id, a base, a current head, its predecessors and a status, kept below refs/stw/changes/.
The list marks conflicts at the saved head, including inherited ones. JSON lists their paths in `conflicts`.
It works in a detached worktree in .worktrees/, so no branch is blocked and none is created.
`land` closes a change whose work the target has (ancestor, patch ids or the changed paths), else it
moves the local target to it, fast-forward only, after a rebase when the target moved on; a conflict
changes nothing: run `save` before a rebase by hand that may conflict. It never pushes. `publish` pushes
one work head to an explicitly named remote branch (--branch NAME) and creates no local branch;
refs/stw/ stays local.
Use `restack ID --onto ID|BRANCH --dry-run` to preview a new lower change or branch and conflicts.
Without `--dry-run`, the target stays put. One undo restores both the old link and the commits.
`repair ID` can correct a stale link after a manual rebase and save. Multiple matches stop the repair.
`restack ID` moves the line of Changes below and above ID onto its branch, bottom first. Name a leaf at a fork.
It names siblings left behind before moving the stack. `--dry-run` previews it. One `stw undo` takes the stack back.
`rebase ID` replays the saved commits onto the branch or Change it follows. `--onto BRANCH` overrides that for one run.
A conflict does not stop it:
a text file holds marker blocks, any other holds the version of the new base and the output says where yours is. The
conflict is recorded and blocks `land`, also after an amend or a squash; `resolve` lifts it. It refuses unsaved
work, a base that is not on the target, a Change that holds an open conflict, and a conflict that would lose a version;
`--dry-run` shows the plan. `stw undo` takes a rebase back.
For `rebase` and `restack`, use `--autostash` to carry staged and unstaged edits or set rebase.autoStash.
`--no-autostash` requires a clean worktree. Move untracked files in the way aside. If the edits cannot be
put back, run the printed `stw change recover ID REF` to restore both layers in a new detached worktree.
`recover ID --list` lists the pins, newest first. `recover ID` takes the newest if unique. Use the full ref
to choose a pin. `recover ID --drop REF` removes only that pin. For undo or sync, copy ID from the ref in
`stw edits list` between `autostash/` and the next slash, including any worktree suffix.
`resolve ID` opens the oldest conflict in its owner's worktree. After a restack, ID can name any member of the
selected line.
Git rerere can finish a resolution when every block matches. Edit the remaining markers after a partial match.
After `stw undo` the same conflict opens for manual editing. `resolved_by_rerere` counts paths with reused answers.
`--done` replays the Changes above the solution. Replace every marker block, then run
`resolve ID --done`; name every file without marker blocks after `--done`, and it is taken as it is then, or as deleted.
The commits that follow are computed again, and the next conflict is named. `--abort` leaves the conflict open and keeps
what was edited in a commit. While a resolve is open, nothing saves, rebases, lands or undoes this change. `stw undo`
takes a `--done` back. A conflict commit that was rewritten by hand can only be undone.
Opening the pull request is left to you. Neither runs a git
hook: a pre-push hook does not stop `publish`, and no merge or checkout hook runs on `land`. `abandon` closes a change without landing it; `--reason TEXT` records why (`show` prints it). It refuses
uncommitted or untracked work; `--discard` closes anyway, and that work goes to the trash with the worktree (`reopen`
brings it back). `repair ID --discard-head SHA` drops a stray second work head (only the owner; `--dry-run` names the
commits; they stay in a backup ref). `show` takes a commit hash as well as an id:
it names the change that lists the commit (an earlier commit, too, so an old hash leads to the current head); a
trailer `Stw-Id: ID` in the last paragraph of the message names a change for a commit that no record lists.
`hook install` sets up commit-msg for this clone. A normal git commit in the detached worktree of an open Change gets
its Stw-Id before Git writes the commit. `hook status` shows the setup and `hook remove` undoes it. With an existing
hook, inspect it first: only `hook install --chain` calls it. A configured core.hooksPath blocks installation.
Use `commit` to author commits with that trailer and `check --base SHA` to verify the exact review range.
`save` adds a missing trailer to the commits of the open change (a message-only rewrite, with a backup ref; a CLEAR carries over it); `prepare` and `land` refuse a commit of the change without one or with another change's.
Use `label ID add|rm|list` for local categories; `list --label LABEL` filters Changes.
`start --wi ID --topic NAME` and `set ID --wi ID --topic NAME` record the work item (`WI-<digits>`, leading zeros removed, or `<owner>/<repo>#<n>`) and a topic slug of a change (an empty value removes);
`list --wi ID --topic NAME` filters. Both are facts of the record, never a commit trailer.
A change follows what it sits on: a default branch or the change below it. `start` records it, `restack ID --onto ID|BRANCH`
moves this change and its successors and updates the link in one operation, and `show` and `list --json` give it as `follows`; `(derived)`
marks what no record says and was read from the base.
`set ID --name TEXT` renames an open change (checked like `start --name`; never empty). Head, commits, CLEAR and votes
stay; `show` lists the earlier names. `stw undo` does not take back a `set`: it takes the newest operation before it,
which it names. Set the earlier name to go back.
`set ID --postponed REASON` rests an open change and `--no-postponed` ends that. A postponed change stays open for older
versions, is shown as `postponed` at the end of `list` and is not counted as open; `save` of new commits or a new base,
`rewrite reword`, `absorb --apply`, `publish`, `review start`, `review check`, `prepare` and `land` refuse it (`postponed`).
`absorb` folds the staged hunks into your own commits; a plan by default, `--apply --plan-sum SUM` folds it. In the worktree of
a change the stack is its base up to the worktree HEAD (a hunk of an older commit is skipped as `outside-change`; no --base, no
--max-stack); it moves the detached HEAD and leaves the record alone: run `save` afterwards. On a branch without a change
the stack is your unpublished commits of the branch; it never runs on a default branch or a branch that changes land in.
`rewrite reword COMMIT -m TEXT` gives a commit of an open Change a new message; a plan by default, `--apply --plan-sum SUM`
rewrites it and the commits above it, saves the head and carries a CLEAR; `stw undo` in the worktree takes it back.
`reopen` is the way back of
`abandon` and `land`; a target that `land` moved stays where it is. A closed change is kept below
refs/stw/recovery/ with its expiry date (nothing deletes it yet). Landing keeps the folder in place. Abandon moves the whole worktree, ignored
files included, to .worktrees/.trash/<id>-<UTC date> with `git worktree move`; nothing is copied or deleted,
and `reopen` moves it back. `purge` shows which trash entries are older than 30 days (abandoned) or 3 days
(landed; --older-than Nd replaces both) or beyond 2 GiB in all (--max-size, oldest first);
`purge --apply --plan-sum SUM` deletes them.

Exit codes:
  0  done, also when there was nothing to do; a --dry-run that would go through
  1  a started operation or required read failed; the output names a code and next command
  2  a usage error or precondition was refused before writing
  130  interrupted

--json prints one JSON object with \"schema_version\", \"command\", \"outcome\", \"writes\" and \"next\".";

/// Long help of `stw change backfill-records`.
pub(crate) const BACKFILL_HELP: &str = "\
A change that an older `stw` landed has no list of the commits that it put on the target; `land` and `reconcile`
write one now. This command shows which closed records would get one, and with which commits; --apply writes those
lists, marked as derived. The target is the one the record names, else --into; nothing is guessed. The bases are
tried from the newest to the oldest.

By `trailer`: the commits of the target above a base of the record whose only `Stw-Id` line names the change. Commits
of the work without a line are not listed then; those that no other record has are named.

By `content`, only when no commit of the target names the change: each commit of the work of the record is on the
target itself, or has one commit there with the same patch, author and author time. All of them are found and no
other change has one by line or record, else nothing is listed. Merges and empty commits are never taken, and subjects
are not compared. What the record says HEAD only moved to is not its work. A fast-forward of the target in the worktree
that no save saw by itself cannot be told from own work, so a row counts the commits without a line that it takes from
the target themselves: check them. While a record cannot be read, nothing is found by content.

A record is skipped with the reason `has-list`, `not-landed`, `no-target`, `target-gone`, `no-commit-names-it`,
`no-commits`, `origin-unknown`, `other-record-unreadable`, `merge-or-empty`, `claimed-by-other`, `content-missing`,
`ambiguous-content` or `unreadable-record`. Without --apply nothing is written.

With --apply each record that the plan says `fill` gets its list, with `why: derived` and the source; no commit and no
branch changes. All records are written in one operation, all or none, which `stw undo` takes back in the same work
tree. Commits that a row names beside its list are not written. Read the plan first: a list by `content` may hold
commits of the target that are not work of the change. --plan-sum writes only while the plan still has that sum.
Nothing is written while another command changes one of the records (`change-busy`) or after one has moved
(`moved-since`).";

/// Long help of `stw change reconcile`.
pub(crate) const RECONCILE_HELP: &str = "\
A change that reached its target without `stw change land` (a fast-forward merge in another work tree, a
rebase merge on GitHub) stays open in the record. `reconcile` closes it as landed when the target has its
work, by one of two proofs that are checked on their own: (a) the saved head is an ancestor of the target
tip; (b) every commit of the change (base to head) has a commit with the same `Stw-Id` trailer and the same
patch on the target. A change with only some commits there is not landed. The target is --into, else the
branch that origin/HEAD names (the local branch of that name, then the remote-tracking one); without
origin/HEAD nothing is guessed. The record is written as `land` writes it, with `via: reconcile`, the target
ref, the evidence and the target tip; the worktree stays in place. Nothing is pushed or moved.
Not reconciled, with a warning: an abandoned change (ignored), a change with commits that the record lacks
(`unsaved-work`, run `save`), a worktree with uncommitted files, and a target that cannot be read.
`stw sync` runs the same check for the
open changes and prints `reconciled N changes`.";
