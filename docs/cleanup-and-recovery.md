# Branch cleanup and recovery

[Source Steward 101](examples.md) · [Command reference](https://wstein.github.io/sourcesteward/reference/) · [Remote kinds and the git runner](development.md#remote-kinds-and-the-git-runner)

## Worktrees after landing

`stw tidy plan --offline` lists each landed worktree in place, its size in bytes and any reason to keep it.
`stw tidy apply --offline` moves eligible worktrees, including ignored files, to `.worktrees/.trash/`.
Leave the folder first. A lock, unsaved work, a different head or a process detected inside keeps the folder.
The process check uses working directories under `/proc` where available. Open files alone do not count.
The operation checks the folder again under the Change and repository locks. Use `stw change reopen ID` to
bring it back before `stw change purge --apply` deletes the entry. `stw tidy restore` restores branches only.

The plan and apply JSON use schema version 3. A repository with landed folders has `landed_worktrees`.
Each plan entry names `id`, `path`, `bytes`, `head`, `record` and `blocker` (null when eligible).
Apply reports `path`, `action` and `reason`. Both commands include `ignored_count` and the first ten paths in
`ignored_paths`. Purge can delete ignored files after three days, or sooner under the size limit.
When landed folders are present, plan counts eligible moves in `summary.landed_to_trash` and apply counts completed
moves in `summary.trashed`. Skips and failures include these folders. A saved plan without a matching id, path, head and closing record
leaves the folder in place.

## A ref that cannot be read

Do not commit while `stw status` says `ref unreadable`: the commit could have no parent. Read the ref again first
(`git rev-parse REF`); a stale cache of a shared volume may pass. stw writes no ref value here. It clears one state
itself (below); for everything else it prints a command only
when `packed-refs` and the reflog know one value (or only one of them knows it) and the object is there:
`git -C DIR update-ref REF SHA OLD`. OLD is the value Git must find (zeros for a ref that does not exist), so a command
pasted after the ref is readable again changes nothing. When Git refuses to update over the broken file (empty, no
object name, no permission, link loop), `mv` of that file out of `refs/` stands in front, only if Git still cannot read
the ref. `packed-refs` alone may hold an older value: check the SHA
against what you know. When the two differ, no command is printed.

Git itself takes the value of `packed-refs` only when `stat` of the loose file says "no such file". When `stat`
succeeds and opening fails, Git retries and gives up without that fallback
([`refs/files-backend.c`, v2.47.3](https://github.com/git/git/blob/v2.47.3/refs/files-backend.c)).

### The stale entry stw clears

On a volume shared between macOS and a Linux machine, deleting a loose ref on the Mac (`git pack-refs`) can leave a
stale entry in Linux: `lstat` finds a regular file, `open` says "no such file", the directory does not list the name.
Renaming that name fails with "no such file" and drops the entry. `stw status`, `sync` (not `--plan`) and the
`stw change` commands that check refs (`start` from HEAD, also with `--dry-run`, `commit`, `save`, `prepare`, `land`,
also `land --dry-run`) do this for the refs of `packed-refs` (at most 20 000 looked at and 4096 stale ones handled per
run), when all of this holds:

- the refs are files (not reftable), and `packed-refs` has a value for the name whose object is there;
- the reflog of the ref, if it has entries, ends at that value;
- Git's lock of the ref (`<ref>.lock`) is free; the conditions are read again under it.

The name is renamed to a free name below `<git dir>/stw/stale-refs/`, never unlinked. When the rename works, the file
was real: it is put back without writing over anything (or stays below `stale-refs/` when a newer file took its
place). No ref value is written and `packed-refs` is not changed. Afterwards `git rev-parse --verify` must give the
packed value (a ref on a blob or tree: the name must be gone). One line on stderr names the refs; `status --json` adds
`data.repos[].cleared_refs`. A ref that fails a condition is left as it is and the line says why, unless Git can read it
by then.

A run that is interrupted between the rename and the way back leaves the file below `stale-refs/` and the lock. Git
then reads the older value of `packed-refs` once the lock is gone, so do not delete the lock by itself. `stw status`
reports such a file with the command that puts it back; the commands above refuse when it belongs to a ref they need.
stw does not put it back itself. A stale entry whose
folder the Mac removed as well has not been tried on a real volume.

## One repository on a shared volume

The `flock` locks of stw do not work between macOS and Linux on a shared volume: each side locks for itself, and no
error is reported. Run the stw commands that write on one side only; reading works on both. Commits made with Git on
the other side (from an IDE, for example) go through Git, not through stw. `git config maintenance.auto false` and
`git config gc.packRefs false` in such a repository make stale entries less likely; this is a recommendation, stw
does not check it.

## `stw undo`

`sync`, `tidy apply`, `restack apply`, `commit`, `amend`, `reword`, `change absorb --apply` and `change rewrite reword --apply` write an operation
record before they change a ref (`<git dir>/stw/journal/<id>.json`, for the `HEAD` of a Change worktree
`<id>.head.json` with holds below `refs/stw/op-head/`; see below). For a ref entry with an old value (`Some(before)`),
`refs/stw/op/<id>/<n>` holds that value. A completed entry with a new value (`Some(after)`)
has `refs/stw/op/<id>/<n>-after`; a deletion has no after hold ref.
`<n>` is the ref entry number.
New journal operation IDs have a 12-digit lowercase hex suffix. Readers accept both four and twelve digits. Sync's
derived journal IDs keep their existing four-digit suffix. All clients sharing a journal need to read both forms.
Source Steward added support in `f020b2b` during development of 0.7.0. Earlier builds can miss newer operations
when choosing what to undo. The 0.7.0 release is retained for historical reference only.

`stw undo` takes back the newest operation of the current worktree, `stw undo ID` a named one; `stw oplog operations`
lists them. Records older than 30 days go, but the newest 50 stay.

With `--json`, these commands and `stw redo` use schema 5. Operations are in `data.items` by ID after
selecting the newest records. Text lists them oldest first. JSON `at` includes recorded microseconds when the two stored timestamps agree on the second. Unreadable records count toward `data.total` and appear in `notices`.
A recorded undo reason describes journal evidence. Undo checks the live refs again before writing.
Undo and redo report their target and ref changes in `data.items`. Check `writes` and `operation`
even on failure, since journal preparation can precede a failed ref update.

`stw undo --autostash [ID]` carries tracked edits across worktree moves, including all members
of a restacked line. Set `rebase.autoStash=true` to enable it by default. `--no-autostash`
overrides the setting. The last flag wins. A dry run checks the paths and writes no stash.
Ref-only moves and stands with the same files leave local work in place. Move untracked and
ignored files that block a checkout aside first. Conflicted indexes still block undo.

Before cleaning any worktree, stw pins both the staged and unstaged edits of every dirty member
under `refs/stw/autostash/`. It leaves the Git stash list alone. If the edits conflict with the
restored files, the undo finishes and keeps the pin. Run the printed command from the repository
to create a separate worktree at the pre-undo head and apply both layers there. In JSON, see
`autostash[].restored`, `autostash[].kept` and `next[].command`. After an interruption,
`stw change recover ID --list` lists the pins of that Change. For a branch undo, copy the ID from
the ref in `stw edits list` between `autostash/` and the next slash. The main checkout uses `undo`
and a linked worktree uses `undo-<hex>`. Include the entire suffix.
Earlier versions also used `undo` for linked worktrees. A ref without a suffix selects the main checkout.
Check the path in `stw edits restore REF --dry-run` first. If it differs from the original checkout,
use `stw change recover undo REF` to inspect the edits in a separate worktree.
`stw change recover ID` recovers the newest pin in a new detached worktree at the pre-undo head.
Pass the full ref as `stw change recover ID REF` to choose another pin or break a tie.
After verifying and saving the edits, `stw change recover ID --drop REF` removes that pin only.
See [Recover tracked edits](worktrees-and-handoff.md#carry-local-edits-across-a-rebase-or-restack).

- A moved ref normally stops undo with `moved-since`. When `restack --onto` changed only the parent link,
  undo keeps later additions such as labels if the record only grew and the link, base and saved head stayed
  in place. Redo still requires the record the undo left behind.
- An operation of another worktree is `foreign-operation`; `--force` overrides only that. A branch checked out in
  another worktree is `checked-out-elsewhere`; `--force` does not override it.
- Only the ref moves back, unless the operation moved index and files too (`sync`): then `git reset --keep` runs and a
  changed tracked file is `dirty-worktree` unless autostash is enabled. A staged change that `absorb` left over does not matter.
- An undo that was killed leaves a record that the next `stw undo` finishes; nothing is lost, both values stay held.
  When a ref moved and nothing of it was done, it is closed as failed; `stw undo --abort` closes it in any case.
- Not undone: ignored files of a worktree that `tidy` removed (the output names them), anything on a remote.
  `change land`, `change abandon` and plain `git commit` or `git rebase` are not covered. `change save` is covered; see
  "A saved stand".

### The HEAD of a Change worktree

`stw change rewrite reword --apply` moves the detached `HEAD` and saves at once, so `stw undo` takes both back with the
save record (see "A saved stand"); its `HEAD` record alone is used only when a run was cut off before the save.

`stw commit`, `stw amend` and `stw change absorb --apply` move the detached `HEAD` of the worktree. `stw undo`
moves only that `HEAD` back, `stw redo` puts it forward again; index and files stay, so the content of an undone commit is
staged afterwards. The next `stw commit` accepts the staged content if it still matches the worktree. Undo and redo are refused in these cases:

- `saved-since`: `change save` recorded the stand and no save record takes it back: the first saved stand of a change,
  a stand that an older `stw` saved, or an operation named by its ID. Commit the correction on top.
- `foreign-operation`: the command runs in another worktree; `--force` does not override this one.
- `moved-since`, `operation-in-progress`, `worktree-on-branch`: the HEAD moved, a Git operation runs or the worktree is
  on a branch.

The reflog entries are `undo: stw undo` and `redo: stw redo`: `change save` drops the undone step, so it is no second
work head. A record of the `HEAD` of one worktree stops no `undo` or `redo` in another one, also not of a branch; in its
own worktree a later `commit`, `amend` or `change absorb` ends the redo, as other operations do. A branch operation in
another worktree still ends the redo of a Change worktree. An older `stw` does not know the `.head.json` records and leaves them and their holds alone; a `save` of an
older `stw` after an undo keeps the undone commit. `stw oplog undo` moves local branches only.

In a Task worktree `stw commit`, `stw amend` and `stw reword` are undone the same way. After `undo` of an `amend`
or `reword`, the Record that was replaced is the last Record of the Task again.

### A saved stand

`change save` (also the save that `review start`, `prepare`, `land` and `publish` run first) and the rebase of
`prepare` and `land` write a record (`<id>.stand.json`) of the move of the saved head. `stw undo` in the worktree of the
change brings the stand before back, and `stw redo` the one that was taken back. The content returns as a new commit
(same tree, author and message, usually the same parents) that is saved as the next patch set, and HEAD and the files of the worktree
(both stands with the same files, as after `change rewrite reword`: only HEAD moves, changed and staged files stay and
are no reason to refuse)
move with it. Nothing is deleted: the earlier heads stay predecessors of the change, and a vote stays with the head it
was given for, so the new head needs its own review.

When the restored parent has the same tree as the child's saved base, undo and redo reconnect the child's
linear commits to the fresh parent. An empty child takes that head directly. This includes children outside
the original operation and their descendants, even when only the parent was saved or rebased. The worktrees
move together. A missing child worktree, unsaved commits, a pending review or an open conflict resolution
in the child can stop the undo. Later work on the child can also stop redo. Local edits stay when the files match.
A child based on an earlier commit within the rebuilt parent follows the copy of that commit and stays the
same number of commits behind. If the parent files differ and there is no such copy, the child keeps its base.

A commit or absorb of the worktree that is older than a save is part of that saved stand and is not offered on its own.
The first saved stand has none before it (`stw change abandon` gives up the change).
After the undo of a commit and then of a save, `stw redo` brings back the save only: the redo of the commit is refused as
`moved-since`.

A published change keeps its saved stands, with one exception: two stands with the same files (a reword) go back and
forth also then; a landed change does not, and neither does one whose record is still open while its commits are on a
default branch already (`commit-landed`, for `redo` too; a squash or a cherry-pick that no landing record names is not
seen). When the head afterwards is not the published commit, also if only its id differs,
`stw change rewrite reword`, `stw undo` and `stw redo` say so and name the `stw change publish` command (`note:
published as REMOTE/BRANCH`, `published_differs` with `--json`; a plan and `--dry-run` say `will differ`). The remote is
not asked, and nothing is pushed.

Refused, and nothing changes: `change-closed` (landed or abandoned), `published` (other files), `commit-landed`, `review-running` (a review of the head
is requested and not answered), `claimed-by-other`, `foreign-operation`, `moved-since` (a commit on top of the saved
head, or a later save), `dirty-worktree` (a tracked file is changed without autostash), `file-in-the-way`, `operation-in-progress`,
`worktree-on-branch`. An interrupted run is finished by the next `stw undo` (or `stw redo`); it runs the same checks of
the files first. `--abort` closes it only while the saved head has not moved; once it has, `--abort` finishes the run,
so that saved head, worktree and local state agree. Both are for the owner of a claimed change. Before the saved head
moves, the cached file data of the index is refreshed (a new time stamp alone is no change); a held index lock, or a ref
lock left by a killed run, is refused with the name of the file. An older `stw` does not read these records.

### A run that moves several refs

A run that moves several branches, saved stands, detached HEADs or Change records at once writes one record
(`<id>.refs.json`, at most 4096 refs and 512 KiB) and moves all refs in one transaction; the worktrees follow. `stw
undo` in the worktree where the run ran takes all of it back, the other worktrees included, and `stw redo` puts it
back. First every ref and worktree is checked: one that moved since, is dirty or has a file in the way refuses the
whole run, and nothing is written. An interrupted undo or redo is finished by the next `stw undo` (or `stw redo`);
a ref that moved on meanwhile is named and left as it is. `--abort` closes it only while no ref has moved. Conflict records, autostash refs, claims and the log of record refs are not
part of it. 0.7.0-dev builds from before this format do not know such records: their `stw undo` can offer an older
operation, and they remove the holds of a run after a day.

## `stw redo`

`stw redo` puts back what `stw undo` took back: the newest undo of the current worktree that was not redone, or the
undo named by its ID (`stw redo ID`; the ID is printed by `stw undo` and listed by `stw oplog operations`).
`--dry-run` shows the plan. It covers the operations that `stw undo` covers.

- Every ref must still stand where the undo left it, else `moved-since` and nothing is written. A commit made after
  the undo is never overwritten.
- Refusals before any change: `nothing-to-redo`, `already-redone`, `not-an-undo` (an operation or a redo was named),
  `foreign-operation` (an undo of another worktree; `--force` overrides only that), `checked-out-elsewhere`,
  `dirty-worktree` (after a `sync`), `values-gone` (the commits of the operation are no longer in the repository).
- After a redo `stw undo` offers the operation again; undo and redo can alternate.
- A new operation after the undo ends the redo: when `sync`, `tidy`, `absorb` or `restack` changed a ref after the undo
  (a record with a completed or prepared entry in the journal of the repository, whatever the worktree), `stw redo`
  and `stw redo ID` refuse with `moved-since`, also when the refs would still fit. Undos and redos of other
  operations do not count, nor operations that moved nothing, nor read-only commands such as `stw status`.
- `sync` redo (and `sync` undo) refuses with `file-in-the-way` when an untracked or ignored file or directory stands
  where the operation puts a file.
- `stw undo --abort` and `stw redo --abort` complete the interrupted record when every ref stands at its value
  already, so the way back stays open. A [saved stand](#a-saved-stand) is different: see there.
- A redo that was killed leaves a record that the next `stw redo` finishes; `stw redo --abort` closes it and changes
  no ref. An interrupted undo is finished by `stw undo` first, an interrupted redo by `stw redo`.
- The journal keeps an operation and its undo for as long as a kept undo or redo names them, so the 30 days and
  50 operations never remove what a redo needs.

## Closed Change worktrees: the trash

`stw change land` keeps the worktree in place until `stw tidy apply`. `stw change abandon` moves the worktree, with everything in it, to
`<repo>/.worktrees/.trash/<id>-<date>` (`git worktree move`, so the Git registration follows the folder). `<date>` is
the UTC time of the closing as `YYYYMMDDThhmmssZ`: it sorts as text, and a Change that is closed, reopened and closed
again has one entry per closing. A name that is taken gets `-1`, `-2`, ... Nothing is copied and nothing is deleted;
there is no size limit and no `--force`. The earlier copy of ignored files to `<git dir>/stw/changes/<id>.ignored/`
(entries up to 64 MiB, `large-ignored`) is gone. Refusals before the move stay: the caller stands in the worktree
(`caller-in-worktree`), a lock, an operation in progress, a branch, uncommitted or untracked work, a checked-out
submodule, sparse checkout, `skip-worktree`/`assume-unchanged` entries, a running process, a head that moved. A failed
or interrupted move puts the worktree back and leaves the Change open (`worktree-move-failed`, `interrupted`). A run
that is killed after the move leaves an open Change without a worktree: `stw change abandon` or `land` closes it, and
`reopen` finds the entry by name. `.worktrees/.trash` inside a submodule works the same way (the registration lives
below `.git/modules/...`).

`stw change reopen ID` moves the newest entry of the id back to the recorded path (refused with `worktree-exists`
when the path is taken, `trash-foreign` when the entry is not the worktree stw moved). When the entry is gone, for
example after a purge, the answer is `trash-missing`; `stw change reopen ID --fresh` then makes a clean worktree at the
recorded head (its ignored files are not restored). A Change that an older version closed has no trash entry: its
`.ignored` copy is restored into a new worktree as before (JSON `from`: `trash`, `ignored-copy`, `fresh`).

`stw change purge` deletes old entries of the trash. It is a plan by default: every entry with its Change, closing date,
kind (`landed` or `abandoned`, from the closed record), size, decision (`delete` or `keep`), reason and notes, and a
`plan_sum`. An abandoned Change stays 30 days in the trash, a landed one 3 days (a Change whose kind is not known, for
example without a record, 30). `--older-than Nd` replaces both values. `--max-size SIZE` (default `2GiB`; `500MiB`,
`10K`, plain bytes) then deletes the oldest of the rest until the trash is not larger. The size is the sum of the file
sizes of all entries, the kept ones and those of other kinds included; a hard link counts once per link and a sparse file
at its apparent size, so the figure can be higher than the disk use. `stw change purge --apply --plan-sum SUM` deletes
what a plan with the same options names and refuses with `plan-sum-mismatch` when the trash (an entry added or removed,
a size changed) or the options changed. A `.trash` that is a link or not a folder is refused (`unsafe-path`) by the plan
and by `--apply`. `purge` removes only folders directly below `.worktrees/.trash/`, through `git worktree remove
--force` for a registered one (a locked one is reported as failed, the others are still deleted). A plan line has a note
when the entry holds a git repository of its own or when its HEAD is not the recorded head (commits made there stay only
in that folder). Kept with a reason and never deleted: a link or a file (`not-a-directory`), a name that is not
`<id>-<date>` (`unknown-name`), an entry of an open Change (`change-open`), a folder that is a repository of its own or
registered for another path (`registered-elsewhere`). `purge` is not journaled: no ref moves, so `stw undo` has nothing to
take back, and a deleted entry is gone. `abandon` and `land` write no operation record either (see `stw undo`).

`stw change reopen` takes the folder that the closed record names (`closed.trash`); when that folder is gone the answer is
`trash-missing` and no other entry of the id stands in for it. Only a record without a name (an older version, a close that
a second run finished) falls back to the newest entry of the id. When `.worktrees` is a link, `purge` keeps every entry
(`registered-elsewhere`): the registrations name the real path.
`stw status` does not count or list worktrees below `.worktrees/.trash/`.

A run that is killed inside `git worktree move` (UNKNOWN: not tested at that instant) can leave the folder at its new
place while git still names the old one: `git worktree list` shows `prunable`. Heal it with `git worktree repair <new
path>` (the folder in `.worktrees/.trash/`, or `.worktrees/<id>` for a reopen), then run `stw change abandon`, `land` or
`reopen` again.

## Backup branches

Branches named `r9-*`, `r10-*`, `pre-restack*`, `archive/*` or `backup/*` are backups. `tidy plan` classifies them
after the proofs (a backup that is an ancestor of the base, has equal patches or a merged pull request is `delete`
by that proof) and before `review`: a backup is never `review`. Without a proof it is `keep` (`backup-recent`)
while the tip commit is younger than N days and `delete` (`backup-older-than-days`, "backup older than N days")
from exactly N days on. `--backup-days N`, default 7, on `tidy plan` and `tidy apply`.

The age is the committer date of the tip commit, not the date the branch was created. Weakness: an old commit
under a freshly created backup name looks old and is `delete` at once. The reflog was measured as an alternative
and is not used: a branch created locally has a `branch: Created from ...` entry that survives `gc`, but a clone
has no local branch and no reflog for it (only remote-tracking refs), a branch created in another clone has none
here, and entries expire (`gc.reflogExpire`, 90 days by default). The plan is reversible with `tidy restore`, within limits: `apply` deletes the ref together with its reflog, so an
unmerged backup commit survives only until `git gc` prunes unreachable objects (about two weeks by default,
`gc.pruneExpire`); after that `restore` reports `missing-object`. Commits that are merged or on a remote stay
recoverable.

## Similar patches in `tidy plan`

A branch can have commits without an equal patch on the base (`equal-patches` fails) although the change is on the base: a cherry-pick with a
conflict resolution, a rebase that touched a line. The similarity stage compares each such commit (the `+` commits of `git cherry`) with the commits of
the base. Method and its limits: `spikes/stw/tidy-similarity/README.md`; code: `src/tidy_similarity.rs` and the stage in `src/tidy.rs`.

Proof `similar-patches`, decision `review`, never `delete`: every commit of the branch without an equal patch has a commit on the base that is at least
`--similarity PCT` (default 95) similar; the detail says `min`, `median` and the threshold. `tidy apply` does not act on it (it acts on `delete`
only), so such a branch is not deleted by `apply`; the plan prints no command for it. The order: after `equal-patches`, `merged-pull-request-head` and
the backup proofs, before `pull-request-merged-branch-moved`, `upstream-gone` and `unmerged`. The gates stay: an open pull request keeps the branch
(`open-pull-request`), a branch checked out in a worktree is `in-worktree` (the `similarity` object stays in the entry), a backup branch is never `review`.
The stage runs only where the proof would be `pull-request-merged-branch-moved`, `upstream-gone` or `unmerged`.

Flags on `tidy plan`: `--similarity PCT` (1 to 100, default 95), `--similarity-low PCT` (1 to 100, default 70, not above `--similarity`; else exit 2),
`--no-similarity` (the stage does not run: the text plan is the plan without it, JSON has `similarity: null`; conflicts with the other two). `tidy apply` has
no flag and plans without the stage. The window of 7 days (a candidate is at most 7 days older than the commit, author time) is a constant. The index of the base
holds the commits from one window before the oldest `+` commit on; a commit whose parent is missing (the boundary of a shallow clone) is left out and counted.
The stage uses its fixed Myers line diff without the slider heuristic, independently of Git's configurable `diff.algorithm`.
Subject matching strips conventional-commit prefixes. It has no additional normalization for GitHub squash-number
suffixes, `fixup!` subjects or Git's generated `Revert "…"` spelling. File overlap is a separate candidate rule.

JSON, additive in schema 2, per branch `similarity` (null where the stage did not run: a proof applies, a gate holds, `--no-similarity`,
no branch has any `+` commit to index, or a read failed, with `similarity evidence not computed (...)` in the affected branch's detail):
`class` (`landed`: all `+` commits at or above the threshold; `modified`: all at or above `threshold_low`, one below the threshold; `partial`: one without candidate, without
value or below `threshold_low`; `none`: no commit to judge), `threshold`, `threshold_low`, `window_days`, `plus_commits`, `at_or_above`, `min` and `median` (percent with one decimal or null),
`without_candidate`, `skipped{merges,empty,too_large,shallow}` (`shallow`: commits of the base left out of the index), `bounds{candidates_cut,main_commits_indexed}` and
`commits[{commit,subject,outcome,skipped,candidate,candidate_subject,reason,similarity,similarity_no_path,evidence}]`. `outcome` is `compared`, `no-candidate` or `skipped`
(`skipped`: `merge`, `empty` or `too-large`); `reason` says how the candidate was found (`subject`, `subject-stripped`, `files`, else `none`); `evidence` has up to 5 lines
`{path,sign,line,count_a,count_b}` for a commit below the threshold (untrusted text, escaped). A value that rounds to a threshold but is below it is shown one tenth lower.
Text: one line per `similar-patches` branch with the figures, and `(N of them similar-patches)` in the summary line.
`skipped.merges` and `skipped.empty` are always 0 in the plan: the `+` set holds only commits that have a patch (a merge commit and an empty commit have none), so these two keys
count only where the function of the stage is called with such commits (it is a pure function with its own tests).

## Rebase evidence in `tidy plan`

GitHub's rebase merge writes every commit of a pull request again (new ID, new committer, new parent) and keeps author, author time and subject. The stage maps the
commits of a branch to the first-parent chain of the base by that key and says how the branch landed. Method and limits: `spikes/stw/tidy-similarity/README.md`
(packages 1b and 2b); code: `src/tidy_rebase.rs` and the stage in `src/tidy.rs`.

Proof `rebase-identity`, decision `review`, never `delete`: every commit of the branch (merge commits of the branch do not count) has a commit on the chain with the same author
name, author mail (lower case), author second and subject, the targets are one block in branch order, every commit has a content value of at least 95 % (the owner's floor) and
none is a later version. An identity mapping is a later version when the branch commit's committer second is strictly greater
than the mapped base commit's, including a one-second difference. Equal patch-ID mappings are exempt. Clock skew or an
identity-only amend after landing can therefore reduce otherwise adequate content evidence to a hint. The detail reads `rebase-identity (3 of 3 commits, run of 3, min 100 %)`. `tidy apply` does not act on it (it acts on `delete` only and plans without the
stage), a plan file edited to say `delete` for such a branch is refused (`the proof no longer holds`), and the plan prints no command. The order: after `equal-patches`,
`merged-pull-request-head` and the backup proofs, before `similar-patches`, `pull-request-merged-branch-moved`, `upstream-gone` and `unmerged` (the existing proofs and the gates keep
their place; a branch in a worktree is `in-worktree` and its `rebase` object stays). A hint of the stage (identity without one run, a partial landing) takes nothing away from the similarity stage: it judges every commit as before, so
the default plan is never weaker than the plan with `--no-rebase-evidence`. A stage that fails for a branch (or the index of the base) leaves the plan standing: `rebase` is null and the detail says `; rebase evidence not computed (<reason>)`.

Flag: `--no-rebase-evidence` (the stage does not run: no `rebase-identity`, `rebase` is null, no pull request commits are read; `landed_via` stays `merge`/`ancestor` for an ancestor and
is `unknown` otherwise; independent of `--no-similarity`). The thresholds are constants, not flags (the floor, the stop after 64 old author times, a window of at most 50 000 chain commits).
The patch IDs come from the `PatchCache` of the `equal-patches` walk; one `SimCache` serves the rebase and the similarity stage. The two stages walk the base twice (all ancestors for the
similarity index, the first-parent chain for the rebase index): they ask for different commits.

Pull request (read only, optional): where a branch would be `pull-request-merged-branch-moved`, `upstream-gone` or `unmerged`, has a merged pull request, and the commits do not already
prove it, one request `GET pulls/N/commits?per_page=100` reads the commits of the pull request (at most 30 requests per repository, the rest is `request-limit`; a full page of 100 is `too-many-commits`). The token
needs `Pull requests: Read` and `Metadata: Read`, no more. Without network, token or with a rate limit the plan uses the commits alone: no error, no change of the exit code; the reason is in
`rebase.api.reason`: `offline`, `no-token`, `no-pull-request`, `rate-limited` (GitHub said so), `request-limit` (the 30 requests are used), `request-failed`, `evaluate-failed` (the local check failed), `too-many-commits`, `not-merged`, `merge-commit-not-in-clone`, `not-on-base`, `not-needed`
(a proof that needs no pull request). The mapping: two parents of the merge commit are `merge`; one parent and the k commits behind it equal to the k pull request commits (author, time,
subject) are `rebase` (strong only when nothing remains and the pull request head is in the branch, else a hint); one parent and an author time equal to `merged_at` plus or minus 2 s are `squash`. `merge` and `squash` are strong only when the branch tip is the pull request head or behind it; a branch with commits after the head gets a hint.

JSON, additive in schema 2: `landed_via {kind merge|rebase|squash|unknown, basis ancestor|commit-map|pr-api|single-commit-map|none, strength strong|hint|none}` always; precedence: the tip is an
ancestor of the base (`merge`), a strong commit mapping (`rebase`), the pull request, one commit with an equal patch but no identity (`unknown`, a hint for a squash), else `unknown`. The
decision never depends on it. Per branch `rebase` (null where not computed: `--no-rebase-evidence`, an open pull request, a merged ancestor, a backup, a failure):
`state`, `strength`, `n`, `mapped`, `by_patch_id`, `by_identity`, `by_similarity`, `unmapped`, `ambiguous`, `contiguous`, `in_order`, `gap`, `runs`, `run_len`, `partial`, `content_ok`, `modified`,
`skipped{merges,empty}`, `window{commits,stop,cut,stopped_at}` (`stop`: `root`, `time`, `window`, `missing`: a shallow clone, the walk ends there), `api{state,reason,pr,merge_commit,merge_parents,k,
tip_matches_run,head_in_branch,kind,strength}`, `mapping[{commit,subject,main,position,method,value,identity,tz_differs,ambiguous,later}]` (`method`: `patch-id`, `identity`, `similarity`, `api`, `none`;
`value` in percent or null) and `remaining[{commit,subject,files,files_total}]` (at most 20 paths, escaped, untrusted text). `summary.rebase` counts the branches with `rebase-identity`; they are
counted in `review`, too. Text: one line per `rebase-identity` branch, `(N of them rebase-identity)` in the summary line, and `; landed via <kind> (<basis>, <strength>)` on a line whose
branch landed by a mapping or the pull request (not for an ancestor).

## Squash evidence in `tidy plan`

A squash merge writes the whole branch as one commit on the base (new ID, one parent, the author time of the merge, mostly `(#N)` in the subject). The squash stage is layer 1 of the
squash metrics (package 5a; specification `scratch/stw-tidy-squash/spec.md`, summary in `spikes/stw/tidy-similarity/README.md`): it reads what is cheap and exact, the merged pull
request of the branch and the subjects on the base. It proves nothing about the content (layer 2, package 5b, will) and decides nothing: **it never changes a decision or a proof**, and a
squash is never `delete`. Code: `src/tidy_squash.rs` (pure functions) and the stage in `src/tidy.rs`; tests `tests/it/tidying/tidy_squash.rs` and `tests/it/tidying/tidy_squash_plan.rs`; mutations `SQ11` to `SQ56`
(a gap in the numbers: the others belong to packages 5b and 5c).

For which branches: those whose proof is `pull-request-merged-branch-moved`, `upstream-gone`, `unmerged` or `similar-patches` (also where a worktree makes them `in-worktree`). Not for a deletion proof,
an open pull request, a backup branch, a branch without a commit of its own or `rebase-identity` (a strong rebase did not land as a squash): `squash` is null there. There is no flag; the stage
runs with `--offline` and without a token, too.

Pull request (`squash.pr`): from the list of pull requests the plan already holds (no request of its own). The pull request of the branch is the merged one with this head branch whose head is in
the repository itself (`head.repo.full_name` equals the slug of `origin`, compared without regard to case; a fork with the same branch name and a deleted fork do not count; with no slug nothing is
compared); where the plan names a merged pull request already (the proof `pull-request-merged-branch-moved`) that one, else the latest merge time, then the higher number. The existing proofs still
match by branch name alone (a fork pull request with the name of a branch still counts there; open question). `merge_commit_on_base` is true when `merge_commit_sha` is an ancestor of the base and has
exactly one parent; two parents are a real merge commit (false, `merge_commit_parents` 2). `head_is_tip`, `head_in_branch` (the head is the tip or an ancestor of it) and `commits_after_head`
(commits of the branch that are not in the head; only where the head is in the branch). A commit or head that is not in the clone, or a walk that fails on a missing object, leaves the answer null.
Where the proof is `pull-request-merged-branch-moved` and the merge commit is on the base the detail gets `; pull request merge commit <sha7> on <base>, N commit(s) after the pull request head`
(or `, the pull request head is not in the branch`). Without a usable pull request: `state` `not-read` and `reason` `offline`, `no-token`, `no-pull-request` (the list has none for the branch),
`rate-limited` or `request-failed`: no error, no change of the exit code.

Subject (`squash.subject`): the commits of the first-parent chain of the base (the same walk as the rebase index, no diff), non-merge, with an author time at most 7 days older than the oldest commit of
the branch. The candidate, strongest first: (1) the merge commit of the pull request where it is on the base (`basis` `merge-commit`, the sure one); (2) the commit whose subject ends on `(#N)` with
the number of the pull request (`pr-number`); (3) a commit whose title equals the title of a branch commit (`subject`). Title: the subject without a trailing `(#N)`, a leading `<digits>: ` (JBS issue)
and leading `[group]` words; a subject that is only such decoration is never compared. With a known merged pull request, a
candidate whose subject ends in `(#N)` with a different pull request number ranks behind all other candidates. Within each such rank, one with an author time before that of the youngest branch commit ranks behind the others (rank only, none is excluded, the result stays `review`); within a rank the oldest (ties by ID); `candidates` counts what the basis found. Further: `pr_number_in_subject`
(the number at the end of the candidate's subject, whatever it is), `subject_equal`, `subjects_total` (non-merge commits of the branch), `subjects_in_body` (branch subjects that are a line `* <subject>`
of the candidate's body), `pull_request_trailer` (the body has `Pull-request: .../pull/N` with the number of the pull request), `window{days,commits,cut}` (commits of the base read; `cut`: the walk
stopped at 50 000). The candidate subject is masked like all commit text. The class of a squash is not set here: the same title with other content ("revert and again") would match.

JSON, additive in schema 2: per branch `squash` null or `{pr, subject}`; `pr`: `state`, `reason`, `number`, `merged` (true where read), `merge_commit`, `merge_commit_in_clone`, `merge_commit_on_base`,
`merge_commit_parents`, `head_is_tip`, `head_in_branch`, `commits_after_head`; `subject`: `candidate`, `basis`, `candidate_subject`, `candidates`, `pr_number_in_subject`, `subject_equal`,
`subjects_total`, `subjects_in_body`, `pull_request_trailer`, `window`. No new key in `summary`. `landed_via` is unchanged (the pull request mapping of the rebase stage already gives `squash`).
Text without `--explain`: only the detail above is new. With `--explain`: `squash: pull request #N merged, merge commit <sha7> is on <base> with 1 parent(s); the head is in the branch, K commit(s)
after it`, or `squash: pull request not read (<reason>)`, then `squash: subject: candidate <sha7> '<subject>' (<basis>), N candidate(s), number #M in the subject, title equal to a branch commit: yes|no, S
of T branch subject(s) listed in its body, Pull-request trailer: yes|no` or `squash: subject: no commit on <base> with a title of one of the T branch commit(s)`, and a line where the walk was cut.

Deviations from the specification (5a), one by one: (1) the detail says `pull request merge commit` where the spec says `squash merge commit`: a one-parent merge commit is also a rebase of one commit
(this owner's repositories merge by rebase); (2) `squash.pr` has `merge_commit_in_clone` (spec: a reason text for a missing object) and the subject object has `basis`, `candidate_subject`, `candidates` and
`window`; (3) a pull request whose `head.repo` is empty counts as a fork where the slug is known; (4) no squash object for `rebase-identity` and for deletion proofs (spec silent); (5) the oldest of
several candidates is taken (the spec leaves the tie open); (6) when several merged pull requests match, the one the plan already names takes precedence, then the latest merge time, then the higher pull request number. Not here: the content layer, the classes `squashed-patches` and `partial`, `summary.squashed`, the oracle (5b, 5c), `landed_via` from layer 2.

## Shallow clones

In a clone made with `git clone --depth N` (or `--shallow-since`, `--shallow-exclude`) the commits listed in `.git/shallow` are the boundary: for git they have no parents, whether the
parents are in the object database or not (another ref can hold them), and `git log` stops there. Before this rule `tidy plan` failed for the whole repository with
`An object with id ... could not be found` as soon as a branch reached a boundary commit whose parent is missing (`--depth 3` and `--depth 4` of a small repository; the ledger entry of
2026-11-18). Now the plan is made and nothing is concluded from a part of the history:

- The commits of `base..tip` are those of `git rev-list tip ^base` in this clone (`repo::range_commits`): a listed commit has no parents on either side. The walk of gix hides everything
  behind a listed commit on the `base` side where the objects are there, and so counts fewer commits than git; it is used only in a full clone. `unique_commits`, the upstream
  counts, the walks of the rebase and squash stages and the first-parent index of the rebase stage follow the same view.
- A commit of `base..tip` that is at the boundary (listed, a merge commit too, or with a parent that is missing) is `unreadable` (`shallow.unreadable_commits`): what is behind it is not
  known and a non-merge one has no patch to read. The equal-patches walk (`unmatched_commits`) does not read it, and as long as one exists the branch has no `equal-patches` proof; the
  similarity and rebase judgment of that branch's commits does not run (`similarity` and `rebase` are null). The squash stage is not changed by this rule: it runs where its own rule says
  (it reads heads and subjects, no patch).
- A commit of the base at the boundary is no partner. Where the walk over `tip..base` reached one while a commit of the branch still had no partner (`shallow.base_cut`), a partner may lie behind it
  (`shallow.without_partner` commits have none in the part that is there).
- Where either holds and no other proof applies (the proof would be `unmerged`), the branch is `review` with the proof `shallow-history` and the detail names the cause and `git fetch --unshallow`.
  Never `delete`, never `keep` with `unmerged`. A proof that needs no history (`merged-ancestor`, a merged pull request with exactly this head, `open-pull-request`, a backup name) is unchanged;
  `pull-request-merged-branch-moved` and `upstream-gone` stay `review` with their proof; a stage that finds evidence for a branch with only `base_cut` still replaces `shallow-history` by its own
  `review` proof (`similar-patches`, `rebase-identity`).
- JSON per branch `shallow`: null (a full clone, or nothing hidden) or `{unreadable_commits, without_partner, base_cut}`. `--explain` says `why: review: N of the M commit(s) not in <base> reach the shallow boundary: their patches are unknown, ...`
  or `... have a patch without a partner in the part of it this clone holds; the boundary hides the rest`. `similarity.skipped.shallow` is unchanged.
- Not covered: a partial clone (`--filter`; UNKNOWN); a shallow clone whose branch is merged into the base, with the
  commits on the base inside the clone, is judged as in a full clone.

The full-clone comparison in review `f163ac0` (2026-11-19) found that gix counted 4 and 6 commits on
`mlanded` and `mfeat`, respectively, where Git counted 2 and 4. In the same fixture the shallow
clone had an equal-patches proof for `mlanded`, while the full clone retained it for review.
These are observations of that fixture.

## Explanation in `tidy plan --explain`

`stw tidy plan --explain` prints under each branch of the text plan (indented by four spaces) the evidence that led to the decision, or the evidence that is missing. It reads
only the data the plan already holds (classes, numbers, reasons): no diff, no request, no other read; it interprets nothing, prints no command and gives no advice. The decision, the
order of the branches and the JSON are the same with and without the flag, so with `--json` the flag changes nothing and is no error. Most of the data is in the JSON already (`similarity.commits[].evidence`,
`rebase.mapping` with `ambiguous`, `later` and `tz_differs`, `rebase.remaining`, `rebase.api.reason`, `rebase.api.head_in_branch`, `landed_via`); only in the text are the table of the pull
request mapping, the list `remaining after the pull request head` and the number of the merged pull request of a branch whose proof a later stage replaced (the counts of the
sentences are derived from `unique_commits` and the `similarity` and `rebase` objects). `tidy apply` has no such flag (exit 2). `tidy plan` has no `--long`; the flag does not
need one. Without the flag the text is byte for byte the text it was. The same plan gives the same text.

Lines, in this order (a section is left out where its stage did not run: `--no-similarity` leaves out `similarity:`, `--no-rebase-evidence` leaves out `mapping:`, `remaining:` and `pull request:`):

- `why: <decision>: <sentence>`: the proof that decided, or the proof that is missing (`keep: 2 of 4 commit(s) have no patch partner on origin/main`). Where `similar-patches` or
  `rebase-identity` took the place of `pull-request-merged-branch-moved` or `upstream-gone`, the sentence ends with `; pull request #N was merged and the branch moved on` or
  `; upstream <name> is gone` (the plan keeps the number of the merged pull request for this; the JSON does not carry it).
- `landed via: <kind> (<basis>, <strength>)` where the branch landed by a mapping, the pull request or an ancestor.
- `delete` branches get these two lines and nothing more (the proof is clear). The sentence counts only what the plan proves: `N commit(s) not in <base>` includes merge and empty commits,
  `P of the N commit(s) not in <base> have a patch without a partner there` counts only commits that have a patch.
- `similarity: class <class>, N commit(s) judged, A at or above 95 %, lowest x %, median y %, W without candidate`, then a line where the base was read from a shallow clone (`N commit(s) of the base were left out of the index (shallow boundary)`) or the candidate list of a commit was cut
  (`the list of candidates of a commit was cut at 100`), then for each commit below the threshold (at most 20, then
  `… N more commit(s)`): `<sha7> '<subject>' best candidate <sha7> <value> % (<reason>; without path <value> %)`, `no candidate` or `skipped (too-large)`, and below it up to 5 evidence
  lines `<sign> <path>: <line>` (a line of at most 120 characters, cut with `…`).
- `mapping: strength <s>, M of N commit(s) mapped (patch-id a, identity b, similarity c), contiguous|not contiguous (gap g), in order|not in order`, then for each mapped commit (at most 20,
  then `… N more`): `<sha7> -> <sha7> <method> <value> %`, with `(later version, hint only)` where the branch commit was committed after its commit on the base, and `(time zone differs)`; a commit whose key matches more than one free commit on the base and no neighbour decides is `<sha7> -> ambiguous (more than one commit on the base has the
  same author, time and subject)` and does not count as mapped; a
  `modified: a commit is at least 70 % and below 95 % like its commit on <base> (hint only)` line where a value is between the two thresholds.
- `remaining: N commit(s) without a commit on <base>` and one line per commit with its files (at most 20 commits, at most 20 paths over all of them).
- `pull request: PR mapping not read (<reason>)` with the reason of `rebase.api.reason`; where the pull request was read: `pull request: #N <kind> (<strength>), k commit(s), the head is in
  (or not in) the branch` and, for a rebase only, `, r commit(s) of the branch come after it` (only the commit mapping of a rebase lists them), then `hint only: ...` or `strong, but ...`
  with the reason why the pull request mapping is a hint (commits after the head; for a merge or a squash `the branch has commits after the pull request head`, derived from
  `head_in_branch` because the commits are not listed; the head not in the branch) and that it gives no proof of its own (only the commit mapping makes `rebase-identity`), the `pull request mapping:` table (method `api`) and
  `remaining after the pull request head`.
- `squash: ...` (where the branch has a `squash` object; no flag leaves it out): the pull request line (`squash: pull request #N merged, merge commit <sha7> is on|is not on <base>|is not in the clone|has N parent(s), not one`,
  `; the head is the tip of the branch|is in the branch, K commit(s) after it|is not in the branch|could not be checked`, or `squash: pull request not read (<reason>)`), the subject line and, where the walk over the base was cut, one line saying so. Layer 1 only: no proof.

All text from a commit (subjects, paths, lines) is escaped (control, invisible and direction characters; bytes that are not UTF-8 as `\xNN`), and so is the name of the upstream.

## Oracle of `tidy plan`

The oracle compares `tidy plan` with real repositories and with what GitHub says (package 4; the numbers are in `spikes/stw/tidy-similarity/README.md`). It is read-only and starts nothing but `git`, `gh` and `cargo`:

```
ORACLE_STW=target/release/stw bash tests/oracle/tidy_oracle.sh /abs/path/outside/the/git/tree
```

The directory (absolute, without `..`, outside a Git tree or ignored by it) takes the clones, the raw GitHub data (`gh api`, stops below 500 remaining requests), the results and the report `bericht.md`; nothing else is written and
nothing is deleted unless `ORACLE_CLEAN=1`. Variables: `ORACLE_HUNK` (slug or path of a repository with many commits, default `flix/flix`), `ORACLE_REBASE` (slugs with merged pull requests, default the three repositories
of the owner), `ORACLE_RAWDIR` (same guards as the output directory), `ORACLE_LOCK` (lock file for cargo, warns where its directory is missing), `ORACLE_PRS`, `ORACLE_HUNK_PRS`, `ORACLE_HUNK_COMMITS`, `ORACLE_MATRIX_COMMITS`. The report has the hunk oracle (the keys of gix against `git diff -U0 --no-renames`), the matrix
(the same commits against every `diff.algorithm`, with and without the indent heuristic), the rebase oracle (every merged pull request as a branch: strong `landed_via` rebase onto the commits GitHub wrote, or `equal-patches`;
a pull request into another branch is named `stacked`) and the cost of `stw tidy plan` (seconds, peak memory). The same tests run alone with `STW_ORACLE_HUNK_REPO`, `STW_ORACLE_REBASE_REPOS` and `STW_ORACLE_OUT` set:
`cargo test --test it oracle_tidy -- --ignored --nocapture` (they skip with a message without the variable; a finding is a result, `STW_ORACLE_STRICT=1` makes it a failure). The comparisons are pure functions in
`src/tidy_oracle.rs` with ordinary tests in `tests/it/tidying/tidy_oracle.rs`; mutations `OR1` to `OR35`. No new deviation from the Go behavior.

## tidy apply and tidy restore

`tidy apply` acts on a fresh plan, or on a positional `FILE` (the output of `tidy plan --json`). The earlier `--plan FILE` spelling remains accepted, but the two forms cannot be combined. With a plan file, only the
`delete` entries and the `keep`/`in-worktree` entries that name a removable `worktree` are candidates, and each
one is verified again against a fresh plan before anything happens: the branch must still point at the planned
commit and the proof must still hold (a proof that needs GitHub holds only without `--offline`); for a worktree
entry the branch must still be checked out in the planned worktree path. A branch still held by a dead
registration is skipped (the file has no field for registrations, so neither `apply FILE` nor `apply --plan FILE` removes
them).
The backup age is judged by the `--backup-days` of the `apply` run (default 7), not the one the plan was made
with. Otherwise the entry is skipped with the reason. `review` and `keep`
branches, the base branch, branches checked out in a worktree that stays, and remote state are never touched.
`tidy plan` shows the plan and changes nothing; `tidy apply` executes it, with no confirmation flag. The safety is the
manifest written first, the fresh check of every entry and the proof rules above.

Order per repository: verify, write the manifest (fsync of file and directory), remove dead registrations, remove
worktrees, delete branches (the ref is deleted only if it still has the planned commit). If the manifest cannot
be written nothing is deleted (exit 1). A failure in one branch does not stop the others (exit 1).

Worktree places: `<repo>/.worktrees/<name>` is the normal place. A worktree anywhere else is marked `outside
.worktrees/` in the text plan and `outside_worktrees_dir: true` in JSON. It is removed on the same proof as any other
(below), the mark only tells where it was. The text plan lists every kept branch whose worktree is removable, also
without `--all`.

Worktrees: a linked worktree whose branch would be `delete` is removed only if it is not the main worktree, not
locked, has no staged, unstaged or untracked file and no running operation, contains no checked-out submodule,
its `.git` file points at its registration, no other worktree (or any other git repository, registered or not)
lies inside it (an agent's worktree under `.worktrees/` of a worktree would go with it), and its tip is in the base branch or its upstream (nothing unpushed).
A registration whose checkout path contains `..` (what `git worktree add --relative-paths` leaves, or a hand-made
`gitdir`) is never followed: it is not removed, not judged clean or dead, and its branch is not deleted. It is
reported once, as `skipped`, with its path shown without `..` (display only: nothing is read, tested or removed
through the normalized path, because `..` after a symbolic link names another directory than the lexical one).
Only the worktree directory and its registration are removed (ignored files in it go with the directory, as
`status` does not count them as changes). Otherwise
worktree and branch stay, with the reason. Unlocked registrations whose directory is gone are removed and locked ones are reported, but only when `apply`
uses a live plan: a run with `FILE` leaves registrations alone (the file has no field for them). A removed worktree is not recorded for `restore` (only the branch is); its path is in the manifest.

`.worktrees/`: every `tidy apply` makes sure the repository's `info/exclude` (in the common git directory, found
through gix) lists `.worktrees/`, so agent worktrees under `<repo>/.worktrees/` never show up as untracked. The
line is appended once (the file is opened for append; bytes already there, CRLF included, stay as they are) (`.worktrees/`, `/.worktrees/`, `.worktrees` and `/.worktrees` count as present), existing content
is kept, the `.gitignore` is never touched. `--json`: per repository `exclude` {path, action (`added`, `present`,
`failed`), reason}, null for a repository without a work tree.

Manifest: JSON Lines, one file per run, `<DIR>/<run>.jsonl`, written before the first deletion. `DIR` is
`--manifest-dir`, else `~/Library/Application Support/stw/manifests` (macOS) or
`$XDG_DATA_HOME/stw/manifests` / `~/.local/share/stw/manifests`. The run ID is `<ms>-<pid>-<n>` and sorts by time.
Each line: `manifest_version` (1), `run`, `repo` (path), `branch`, `sha`, `proof`, `time` (seconds), `worktree`
(path or null).

`tidy restore` reads the newest run (or `--run ID`; `--branch NAME` limits it) and creates each branch at its
`sha`. It is idempotent: a branch that exists at the `sha` is `already-present`; one at another commit is
`not-overwritten` (never moved); a commit that is gone from the repository is `missing-object`. Exit 1 unless
every entry is restored or present. A run that was killed after the manifest and before the deletions restores
as `already-present`. The reflog entry (`stw: tidy restore <run>`) uses the identity rules below. Left behind by
a delete: `branch.<name>.*` configuration (upstream) stays, so a restored branch keeps its upstream.

### tidy history

`stw tidy history [--limit N] [--manifest-dir DIR] [--json]` is the port of the Go `tidy history` (read-only; Go lists the stored
contract-3 journals). Here the journals are the manifests of `tidy apply` above, and their format is not changed: `tidy restore` reads
the same files. One row per manifest, newest run first (run IDs sort by time, so the first row is the run `tidy restore` takes
without `--run`): `run`, `time` (modification time of the file, `YYYY-MM-DDTHH:MM:SSZ`), `mode` (`local-refs`, `unknown` when not read),
`deleted` (entries of the manifest: the branches the run recorded before it deleted them; a run killed before the deletions
counts too), `restorable` (of those, how many `tidy restore` could create now: the repository opens, the branch does not exist, the commit
is in it) and `status`: `complete`, `incomplete` (not checked because of a bound), `unreadable` (not JSON or not a manifest entry; listed with
0 counts). The entries are data: `repo` must be an absolute path, the branch a valid `refs/heads/` name, `sha` 40 lower-case hex digits,
otherwise the entry is not restorable. Files that are no manifests (other extension, a directory, a symbolic link, a hidden
or unusual name) are not listed. A directory that does not exist is an empty history. Nothing is written and no repository is changed; no
`git`, `gh` or `ssh` is started.

Bounds, as in Go, each one visible: at most 4096 manifests are scanned (`scan_truncated`), `--limit N` (1 to 1024, default 256; a value
outside it, a repeated flag or an unknown flag is a usage error, exit 2) rows are shown, at most 65536 entries are checked against the
repositories, and the check stops after 30 seconds. A bound that was reached is a marker `{unit, shown, total}` with `unit` `journals`,
`objects` or `checked-journals` (text: `truncated: <unit> <shown> of <total>`). `--json`: `schema_version` 2, `command` `tidy-history`,
`read_only` true, `manifest_dir`, `engine`, `status` (`ok`), `total`, `scan_truncated`, `entries[{run, time, mode, deleted, restorable,
status}]`, `truncated[]`. Text: `N journal(s) in <dir>, newest first`, one line per row, the markers; text from outside is escaped.

Deviations from Go: (1) the journals are the `tidy apply` manifests (one JSON Lines file per run, outside the repository), not the plan and
journal files of the contract-3 state directory; `--contract`, `--state-dir`, `PATH`, `tidy restore --list` and the contract-4
(administrative registration prune) history are not ported, `--manifest-dir` is the state directory; (2) the fields `plan_id`, `retained`,
`recovery_refs`, `decision_kinds` and `run_mode` have no counterpart (a manifest has no plan, no recovery refs, no reviewer decisions and no run
mode); `run` is the run ID; (3) `status` cannot say `incomplete` for a killed run, since the manifest is written before the first deletion
and has no completion mark; (4) the order is by run ID (Go: modification time); (5) a missing directory is an empty history (Go: an error);
(6) the unit of the entry bound is named `objects` as in Go but counts manifest entries; the 30 second budget and the bounds are the Go values.

Output: `--json` has `command` `tidy-apply` / `tidy-restore`, `run`, per branch `action`
(`deleted`, `skipped`, `failed`) and `reason`, `manifest` (path), worktrees and registrations.
It carries state and results only, no commands. Limits: a file created in a worktree after the check and before
the removal is lost with it; the age rule for backups is only as good as the commit date (above).

## The op log: `stw oplog timeline | evolog | undo-plan | undo` (new)

New behavior without a Go counterpart: the three read-only commands over the logs that the accepted spikes
`spikes/stw/oplog-reflog`, `oplog-hooks` and `oplog-refhook` write. The format is the contract in
`docs/oplog-format.md` (reviewed CLEAR); this package builds the readers only. Not part of it, each its own package:
the hook install (stw's own `refs.log` lines and the rotation are the next section,
`stw oplog undo` the section after, `stw oplog hooks` the one after that).
Nothing is written by these commands (tests compare the repository byte for byte before and
after), no hook is installed and no `git` program runs. `--root PATH` and `--repo NAME` as for `stw prove`; `--json`.

- `stw oplog timeline [--ref GLOB] [--remotes] [--all]`: the reflogs (`HEAD` of the main and the linked worktrees,
  `refs/heads`, `refs/stash`, `refs/stw`; `refs/remotes` with `--remotes`, every other ref with `--all`) and `refs.log`
  as one list sorted by time, then by file order. A reflog row and the `refs.log` line of the same ref and new value are
  one entry (origin `reflog`, flag `covered`); a line no reflog row has is its own entry (origin `hook` or `stw`, flag
  `hook-only`; `old-unknown` for a delete without a marker). Markers are joined as in the spec (3.3). A reflog row without
  a line is `uncovered` (the hook was installed then), `pre-install`, `hook-absent` (after an uninstall),
  `unknown-window` (no `events-refhook.log`) or `not-expected` (`refs/remotes` while `remotes=off`; `refs/bisect/*`,
  `refs/worktree/*`, `refs/rewritten/*`). A `HEAD` row is covered by a line of any `refs/heads/*` ref with the same new
  value. Groups are `suspected` only (same text stem, within one second). The gaps list is always printed: `backend`,
  `config`, `truncated`, `empty-reflog`, `unreadable`, `bad`, `capture-gap`, `rotated`, `uncovered`, `pre-install`,
  `hook-absent`, `no-install-record`, `still-open`, `suspected`, `invalid-utf8`, `damaged-journal`. JSON: schema 5, with the following fields under `data`:
  `entries[]`, `other_lines[]` (a well-formed line with an unknown context: kept, not in the timeline), `gaps[]`.
- `stw oplog evolog REV [--limit N]`: the chain of recorded rewrites (`rewrites.log`, both generations) from a commit
  back, with the semantics of the spike: first of equal pairs wins, self pairs ignored, `merge=N`, `split=N`, `cycle`,
  `seen-above`, `limit`; an unknown kind is shown. The reflog of the branch is compared with the pairs (`commit (amend)`,
  `rebase ... (finish)` and `rewritten during rebase` entries): `uncovered-rewrite`, `pre-install`,
  `hook-absent`, `unknown-window`.
  Timeline and evolog expose clone-local steps in `data.items`, newest first, with `total` and
  `next_cursor`. A timeline step can combine journal, hook and reflog evidence. A step ID belongs
  to the observed history in this clone. Expiration can remove evidence. Check `gap` on each
  step and `data.gaps` on the timeline before relying on coverage. HEAD and branch reflogs can describe the same Git event in
  separate steps; do not add their counts. With `--ref`, `left_behind.count` is unknown because other refs are excluded.
- `stw oplog undo-plan REF [--to OLD | --steps N] [--keep]`: the checks of the spike: the ref exists and is no symbolic ref, a local
  branch (other refs are previewed and marked not undoable), not checked out in any worktree (hint `--keep` or `git reset --keep`; with `--keep` see the section on `stw oplog undo`),
  no registration without a readable git dir, no running operation (`rebase-merge`, `rebase-apply`, `MERGE_HEAD`,
  `CHERRY_PICK_HEAD`, `REVERT_HEAD`, `BISECT_LOG`, `sequencer` in the git dirs), the ref still equals the newest reflog
  value, the target is not the creation entry and is a commit; notes: ancestry and the commits that only the reflog would
  keep. Exit 2 when a check is refused before writing; a failed read exits 1. When all pass it prints the `stw oplog undo` command that applies it
  (`--json`: `apply` is null unless executable and otherwise holds the command with the raw ref name. The `result`
  string is the human-readable result, including the POSIX-shell-quoted command when executable).

Rules shared with the spec: a log that is a symbolic link, not a regular file, in a symbolic `stw` or `stw/oplog`
directory, or over 64 MiB is not read (`unreadable`); a line is skipped and counted as `bad` when it is over 4 KB,
holds a NUL byte, is no UTF-8, has too few fields, a wrong hash, time or name, or has a field 7 or later that is not
`key=value` (a glued line); an empty line is skipped and counts as nothing (a lost lock race of two writers can leave one; a line of white space is still `bad`); all text from logs is escaped (`escape_untrusted`). Deviations from the spikes and the
spec, one by one: (1) reflogs are read from the files directly, not through the gix reflog iterator (same lines; the
reftable backend is reported as `backend` and no reflog row is shown); (2) a `refs.log` line that a reflog row covers is
not listed twice (the spec says the two sources are merged; the spike had no hook rows); (3) the timeline has no
`--since`, no `expiring`, `tags` and `deleted-branch` gaps and no `no-reflog` gap of the reflog spike (later); (4) JSON of
the spikes is not reproduced field for field: the ref-level undo and undo-plan commands retain schema 1;
(5) `undo-plan` counts the commits that only the reflog would keep with a gix walk (at most 10 000) against every other ref
and `HEAD`, not with `git rev-list`; (6) the evolog counts as capture gaps only the post-rewrite kinds (`amend`,
`rebase`, `other`) in `errors.log`; the spike counted every line of the file. UNKNOWN: SHA-256 repositories (spec Q9; the
parser accepts 64 digits, nothing ran), macOS, and a reflog read while another process writes it.

### stw writes its own ref updates (package 2)

Hooks never see gix writes, so stw appends them itself to the same `refs.log` (six TAB fields, context `stw`, names
`%XX`-encoded and cut at 200 bytes with the djb2 suffix, spec 3). Logged: `stw sync` (recovery ref create and prune,
branch fast-forward and put-back; the branch, not `HEAD`), `stw tidy apply` (branch delete), `stw tidy restore` (branch
create). Skipped: `old == new`, names other than `HEAD` and `refs/*`, `refs/remotes/**` without `remotes=on`. The line is
written even with `core.logAllRefUpdates=false`. A write never fails the command: a failure is a `write-failed` gap line
and one notice on stderr. Rotation (spec 6): after an append, a log above 10 MiB is renamed to `<name>.1` (one old
generation, replacing an older one) under `try_lock` on `rotate.lock`; a held lock means no rotation and no waiting; a
`rotated` gap line names the file. The timeline reports `truncated` for a file that rotated twice (ledger nit N2).
Open questions with recommendations: spec section 10, Q13 to Q18. Deviations from the spec text: the `rotated` gap line
carries the file name instead of `-` (Q15); `rust-version` 1.89 (Q18).

### `stw oplog undo` and the backup refs (package 3)

New behavior without a Go counterpart; the owner accepts it live (recipe: [tracked acceptance recipe](../acceptance/oplog-recipes.md#undo-a-branch-ref)).

`stw oplog undo REF --to OLD --expect NEW --yes` moves one local branch back to an older value of its reflog. REF is a
branch name or a full ref name; `--to` is a lower-case hex prefix of an old reflog value (as in `undo-plan`; no `--steps`);
`--expect` is the full current value; `--yes` is required. It runs the checks of `undo-plan` (the same function), then:
(1) takes a run number: the larger of the counter ref `refs/stw/backup-counter` (a blob `<run> <pid>-<nanos>`, compare-and-swap, up to 5
tries against other writers) and the highest run that exists, plus one. A run number is never reused. A counter that
was deleted or lowered by hand does not hand out a taken number. A counter that is a symbolic ref or whose blob holds
no canonical run number, and a highest number that cannot be counted up, are refused and the branch stays. (2) creates `refs/stw/backup/<run>/1` on the current value
(create-only: an existing ref of that name is an error, whatever its value), (3) removes the backup refs of all but the 10
highest runs, protecting the run this call just took. A later call may prune it once ten higher runs exist. The counter stays.
Names other than `<run>/<k>` with canonical positive decimals, without signs or leading zeros, are left alone (`+1/1` and
`01/1` are no runs). (4) sets
the branch to OLD only if it still holds NEW (`MustExistAndMatch`, no-deref); a changed ref leaves the backup and the
branch as the other writer left it. Reflog entries for the backup ref and the branch (message `stw oplog undo`) are written
also with `core.logAllRefUpdates=false`. `refs.log` lines (context `stw`) are written for the counter, the backup ref, each
pruned ref and the branch update; a failed append is a notice and a `write-failed` gap, the undo stands.
Refused with exit 2 and nothing written: a failed check of `undo-plan` (a branch checked out in a worktree gets the hint
`--keep`), `--expect` not equal to the current value.
Usage errors (exit 2): no `--yes`, `--expect` not a full lower-case hash, a ref that is no local branch.
Only the ref moves: index, working tree, other worktrees and pushes are not covered.

`--keep` (package 5; recipe: [tracked acceptance recipe](../acceptance/oplog-recipes.md#undo-in-the-checked-out-worktree); rules and differences: `docs/oplog-format.md`, 8a):
`stw oplog undo REF --to OLD --expect NEW --keep --yes` (and `undo-plan ... --keep`) undoes the branch that the current worktree has
checked out. stw runs `git reset --keep OLD` through the runner (hooks off, no `--hard`), after the usual backup ref, and writes the
`refs.log` line. Refused (exit 2, nothing written): the branch is not the `HEAD` branch of this worktree (detached, or another branch),
another worktree holds it, a staged or unstaged change or an unmerged path (untracked files stay and do not count), a running merge or
other operation, a gitlink that differs between the two values, `core.sparseCheckout`, no usable git or git older than 2.36, a target
that is not 40 hex digits. A git failure after the backup (an untracked file in the way, a `filter.*` driver) is exit 1; the branch is
unchanged and the backup stays; a git that was killed or timed out (120 s) may have written part of the work tree, and the message says so. Also refused: a path the target adds where an untracked or ignored file lies (the ignored ones are not protected by git), an intent-to-add, assume-unchanged or skip-worktree entry. `undo-plan --keep` starts `git --version`. `--json` gains `keep` (undo and undo-plan) and, for `undo`, `via` (`git`, else null): additive, `schema_version` stays 1. Mutations `OK1` to `OK50`.
Output: backup ref and the way back as a command (`stw oplog undo REF --to <old> --expect <new> --yes`); in the text output (here and in `undo-plan`: `Apply with:`) a ref name with shell characters is written in POSIX single quotes, other names as they are; the JSON fields `way_back` and `apply` keep the raw name. `--json`
(`schema_version` 1, `command` `oplog undo`): `ref`, `executed`, `previous`, `current`, `backup_ref`, `run`, `pruned`,
`way_back`, `notices`, and with package 5 `keep`, `via` (additive, `schema_version` stays 1); a refusal prints the `undo-plan` document with `command` `oplog undo` and `executed` false.
Deviations from the spec text: none in behavior; the spec sections 8 and Q12 now say the reflog mechanism works with
gix 0.90, and Q7 (`<run>/<k>`) is decided by the owner (2026-11-13). UNKNOWN: macOS, ext4,
SHA-256 repositories, a concurrent `git` writing the same refs.

### `stw oplog hooks status | install | uninstall | print` (package 4)

New behavior without a Go counterpart; the owner accepts it live (recipe: [tracked acceptance recipe](../acceptance/oplog-recipes.md#install-hooks-and-inspect-the-status-hint)).
Rules and deviations: `docs/oplog-format.md`, section 11.

`stw oplog hooks install --yes` writes the two hooks of the spikes (`post-rewrite` -> `rewrites.log`, `reference-transaction` ->
`refs.log`; the script texts are the spike texts, `src/oplog/hooks/*.sh`) into the hooks directory of one repository, `uninstall --yes` removes
them, `status` shows where they are, `print NAME` prints a script (for a chain by hand). Opt-in per repository: nothing else installs a hook.
Without `--yes` the plan is printed, nothing is written, exit 2.
- `core.hooksPath` (any config source, `GIT_CONFIG_COUNT`, `GIT_CONFIG_PARAMETERS`, also empty) is read, never written: when it is
  set, `install` refuses and names the place the hooks would belong. No git config is written.
- A hook of the same name that is not ours is never overwritten or rebuilt: refusal with a chain proposal. One refusal refuses both.
- The directory is `<git-common-dir>/hooks` (linked worktrees share it and the logs); a symbolic link there is refused; a submodule is
  `--repo NAME`. `uninstall` removes only a regular file whose line 2 is our header; the logs stay.
- `install` appends `install` to `events.log` and `events-refhook.log` (the window the timeline and `evolog` read), `uninstall` appends `uninstall`.
- No git program runs (`PATH=/nonexistent` in the tests); the installed hooks are tested end to end with a real `git` (amend, tag, branch delete).
`--json`: `schema_version` 5, `command` `oplog hooks <sub>`. Mutations `OH1` to `OH48`.

The hint in `stw status` (new behavior without a Go counterpart; the owner accepts it live, recipe [tracked acceptance recipe](../acceptance/oplog-recipes.md#install-hooks-and-inspect-the-status-hint)): under each repository that was read, one line when at least one of the two hooks is not ours, nothing when both are ours and nothing blocks them. `op log hooks: not installed (post-rewrite, reference-transaction); install with: stw oplog hooks install` names the hooks that are missing; under a repository below the workspace root (a submodule) the command of this line, also of the blocked ones below, ends on `--repo <name>`. Where `install` would refuse (`core.hooksPath` set, a hook that is not ours, a hooks directory that is a symbolic link) the line is `op log hooks: not active, install is refused here (<reason>); see: stw oplog hooks status`, without the install command. A set `core.hooksPath` or a linked hooks directory counts as blocked even when both files are ours, because git does not run them there. Only a hint: status installs nothing and writes nothing, starts no program, the exit code does not change, and a repository that could not be read has no line. It is the one place where stw prints a command (owner decision 2026-11-13); the JSON has the state only.

Schema 5 of `stw status --json` and `stw status PATH --json` carries the hint at
`data.repos[].oplog_hooks`. The one-line PATH view omits it. The field is null for a repository that could not be read, else `{state, reason, missing}`: `state` `installed`, `missing` or `blocked`; `reason` null, `hooks-path`, `foreign-hook` or `hooks-dir-symlink`; `missing` the names of the hooks that are not ours. There is no switch to hide the hint (no other status hint has one). Mutations `HH1` to `HH11`.

### An interrupted Change commit

The next `stw commit`, `stw amend`, `stw reword` or `stw change save` checks the pending operation. If Git is still running,
wait for it to exit and retry. Before HEAD moves, recovery discards the private index when the original
index is intact. After HEAD moves, recovery publishes the private index only if its staged differences
from the new HEAD match the edits intentionally left out. It preserves later worktree edits. If someone
removed only `index.lock`, stw reacquires it before publication and checks the index and HEAD again.

If Git committed again after the lock disappeared, the commit may have reversed the earlier change.
When the evidence disagrees, `commit` and `save` both refuse with `commit-interrupted` and print the
worktree's Git directory. Stop other writers and wait for Git, its hooks and signers to exit. From the
Change worktree inspect the latest commits, the current staged changes and the pending index:

```sh
admin=$(git rev-parse --absolute-git-dir)
git log -2 --stat
git diff --cached --name-status HEAD
GIT_INDEX_FILE="$admin/stw-commit-index" git diff --cached --name-status HEAD
```

Back up the two indexes, the marker and later edits separately. Check the history for a reversal and
reconcile the current index and files with the intended HEAD. Preserve any staged changes deliberately
left out of the original commit. Only after checking the result and confirming that no writer is active,
remove `stw-commit-index`, `stw-commit-publish` and `stw-commit-pending` from that Git directory. Keep any unrelated
`index.lock`. Retry `stw change save` or `stw commit` in the same worktree.
