# The stw working model

[Source Steward 101](examples.md) · [Command reference](https://wstein.github.io/sourcesteward/reference/)

There is no recommended public release. Development builds are for evaluation and testing
in disposable repositories only. See the [glossary](glossary.md) for the terms used below.

## Tasks on main

For help naming a Task, see [Conventional Task Titles](conventional-task-titles.md).

A Task groups the Records of one unit of work. Its target Stream names the history where
the work belongs. Use a disposable Git repository with an upstream.
In its first clone, run `stw init` on `main` to register the default Stream.
For a repository already registered elsewhere, see `stw init --help` before using another clone.
The author can then run these commands on a development build.

```sh
stw pull --recursive
stw task create "Handle empty parser input" --start
# Enter the new Task worktree, implement the fix and test it.
stw commit -m "fix: handle empty parser input"
stw task finish --save
```

Starting the Task claims it and checks out a separate worktree. Each time you commit,
Git stores a Record. Finishing with `--save` saves an immutable Revision. Use
`stw serve` to [inspect Tasks in the browser](examples.md#see-the-tasks-in-a-browser).

### Replace the last Record

In the Task worktree, two commands replace the last Record of the Task. Its parent, author
and author time stay.

```sh
stw amend --tracked                  # take the changes, keep the message
stw reword -m "fix: a better title"  # change the message, keep the content
```

Both run `git commit`, with its hooks and your signing settings. `stw undo` takes the replacement back.

`stw reword` never changes the content, and staged and changed files stay as they are. Its `pre-commit` hook
runs twice: first alone, then as part of `git commit`.

- If the first run stages something, `reword` is refused with `reword-hook-tree` and `HEAD` does not move.
  A copy of the index of the hook is kept in the Git directory of the worktree, and the message names the
  copy and the paths. Use `stw amend` to take changes into the Record.
- If only the second run changes the content, `HEAD` has already moved. `stw` moves it back before the Task
  changes. Hooks that run after a commit, such as `post-commit`, have then seen a commit that the Task does
  not keep; the message names it.
- Files that a hook changes without staging them stay changed.
- The copies `stw-hook-*.index` are not removed by `stw`; delete them when you no longer need them. Content
  that only a hook staged, and that no file holds, can be lost in a later `git gc`.
- The first run of `pre-commit` is `git hook run`. A hook that reads the editor or author variables that
  `git commit` sets can see other values in it.

If the Task is not updated after Git made the commit, for example because its state is locked or a
`post-commit` hook added a commit, keep the commit. The next `stw` command that writes the Task takes over
what `HEAD` holds. The message of the failed command says how to go back instead.

### Rework a finished Task

`stw task reopen ID` opens a finished Task again, for example after a finding in a review. Run it in any
checkout of the repository. The Task gets its claim back in the checkout it was finished in, and `add`,
`commit`, `amend`, `reword`, `record copy`, `task finish` and `task save` work there as before.

- Only the author of the finish can reopen it, or whoever took the Task over.
- Records, saved Revisions, `HEAD` and the files of the checkout stay as they are. Reopening makes no Revision;
  finishing with `--save` makes the next one when the Records changed, and it is not reviewed by itself.
- A landed Task, or one whose Records are all on the Stream, is refused: plan the rework as a new Task. When only
  some Records are on the Stream, they are named and stay as they are.
- It is also refused when the Stream cannot be read to the end, or the checkout is gone or bound to something
  else. The message says what to do next.
- A branch checked out or a Git operation in progress is named; `stw commit` stays refused until it is gone.
- `--dry-run` checks and writes nothing. `--json` returns schema version 1:
  [task-reopen.json](../schema/cli/1/task-reopen.json). On a Task that is open already it says so.

If a reopen is interrupted, `stw status` in the checkout asks to run it again.

### Take over a Task

`stw task take ID` gives a running or a finished Task to the caller, for example when its author cannot go
on. Run it in any checkout of the repository; the Task is always named.

- The Task, its Records, its saved Revisions, its checkout and uncommitted changes stay as they are.
- The earlier author cannot add or change Records of the Task with `stw` any more, nor reopen it; saving a
  finished Task stays open to everyone. Plain Git still works in the checkout, and the next `stw` command of
  the new holder takes over what `HEAD` holds.
- A finished Task stays finished; open it again with `stw task reopen ID`.
- `stw task show ID` lists the contributors: everyone who has held the Task, the present holder last.
- A Task that has not been started, is abandoned or has landed is refused. A command that writes the Task is
  waited for.
- `--json` returns schema version 1: [task-take.json](../schema/cli/1/task-take.json).

### Abandon a Task

`stw task abandon ID` gives up a planned, running or finished Task; `--reason TEXT` says why. Nothing of it
is deleted.

- Only whoever holds the Task can abandon it: take it over first with `stw task take`. A planned Task has no
  holder.
- Records, saved Revisions, review findings, the checkout and its uncommitted changes stay. The Records and the
  `HEAD` of the checkout are kept reachable, also when the checkout is removed. Uncommitted changes exist only
  in the checkout.
- `stw task reopen ID` takes the work up again: a started Task is in work, a planned one is planned. Only
  whoever abandoned it can reopen a started Task; any named caller can reopen a planned one.
- `stw task show ID` names who abandoned it and why, its retained checkout while present, and its kept `HEAD`.
  The advice of `task reopen` names that head when the checkout needs to be added again. Local `status` in the
  retained checkout names the abandoned Task and `task reopen`. A landed Task stays as it is.
- A repeated `abandon --reason TEXT` keeps the earlier reason and says so; reopen first to change the reason.
- `--json` returns schema version 1: [task-abandon.json](../schema/cli/1/task-abandon.json).

### List and inspect Tasks

`stw task list` reads all Tasks of the current registered repository. `stw task show ID` reads one;
a unique ID prefix is enough. An ambiguous prefix is refused and lists its matches. Both commands are
read-only: they do not update a ref, index, worktree or journal. In text, unavailable values are shown as
`unknown`. A readable Task without a holder or base shows `none` for that field. A Task that cannot
be read stays visible with an `unreadable` state.

If the Stream cannot be read far enough to establish whether a finished Task's Records are on it,
its state is `finished-stream-unknown`; it is not reported as certainly off the Stream.

With `--json`, list and show return schema version 1. Both include `command`, `outcome`, an empty `writes`
array and the repository ID. List has `tasks`; show has `task`. Each row has `id`, `title`, `state`,
`stream`, `holder`, `saved` and `records`. `saved` says whether at least one Revision exists; it does
not say that a current worktree matches it. Records are ordered oldest first. Show also has `base`,
`head`, `worktree`, `work_items` and `revisions`; each work-item reference gives `scope` (`repository`
or `workspace`), `scope_id`, `id`, its number and title, the version the Task read and the current one, and whether
its text `changed`, with `null` for what is unknown. The version read and `changed` are also `null` for a planned Task,
which has read nothing yet, and `changed` is `null` for a landed or abandoned Task, whose versions are still given.
Revisions are named `TASK-ID/NUMBER`. The `review` field is
`null` because these commands do not read review data. Other unreadable or unavailable values are `null`;
for a readable Task, a `null` holder or base also means that none is present. An empty list is known to be empty. A refusal has `outcome` `refused` or `failed`, `blocker`, and no
Task data. The contracts are [task-list.json](../schema/cli/1/task-list.json) and
[task-show.json](../schema/cli/1/task-show.json).

The state is the same phase used in Status and Monitor. `finished-on-stream` means every Record is
on the Stream, including verified copies; it speaks of commits, not of content, so a merge that keeps only one side
or a later revert leaves the state as it is. It does not claim that a landing was recorded. `landed` and
`abandoned` require the corresponding stored lifecycle state.

`task show --json` also gives `abandoned`: `by` names who abandoned it, `reason` is their reason or `null`.
The field is `null` while the Task is not abandoned.

### Work items

A work item describes planned work: a number such as `WI-0007`, a title, a kind (`feature`, `bug`, `chore` or `docs`),
a priority (`P0`, the most urgent, to `P3`), a state (open or closed) and a description in Markdown. It is kept in the
private metadata of the registered repository, which `stw push` does not send.

```sh
stw wi template bug > item.md              # the sections of the kind, to fill in
stw wi create "Empty input fails" --kind bug -F item.md
stw wi set WI-0007 --priority P1           # a new version; earlier ones stay
stw wi list                                # open items, the most urgent first
stw wi show WI-0007
stw wi history WI-0007
stw wi close WI-0007                       # stw wi reopen opens it again
```

A title is enough for a draft. The sections are `## Why`, `## Scope` (features), `## Reproduce` (bugs) and
`## Done when`. `--number WI-0376` keeps a number given elsewhere; otherwise the highest number plus one is used.
`--expect-version` refuses a change when someone else changed the item since you read it. Writing needs `STW_ACTOR`,
except at a terminal. With `--json`, the contract is [wi.json](../schema/cli/1/wi.json).

The metadata of two clones is not merged: both can give out the same number. Until it is, write work items in one
clone.

A Task can work on several work items, and a work item can have several Tasks. A Task without one is fine.

```sh
stw task create "Reject empty input" --start --wi WI-0007
stw task link add ID --wi WI-0009          # also reads the current text of a linked item again
stw task link remove ID --wi WI-0009
stw task links ID
stw task set ID --title "Reject blank input"
```

Starting a Task warns about each missing section of its work items, and reads the version of each item. When the
title, kind or description of an item changes later, `task show` and `status` say so; nothing is blocked. Linking
the item again accepts the new text. `wi show` lists the Tasks of an item. The claim holder changes a started Task, the author of the finish a finished one, and anyone with
`STW_ACTOR` a planned one. A landed or abandoned Task stays as it is, and landing a Task does not close its work
items. With `--json`, link and set follow [task-link.json](../schema/cli/1/task-link.json).

Repositories that share their work, such as the submodules of a workspace, keep all work items in one place:

```sh
cd projects/tool
stw wi source set ../..                    # the main checkout of a registered repository
stw wi source
```

The entry is private metadata of the repository that makes it. It holds the ID of that place and the relative path to
it, so it also works where the folders are mounted elsewhere. `stw wi` and the Task links then use that place, and
the code repository stores IDs and version numbers, never a title or a description. A repository with work items of
its own cannot name another place. While the place cannot be read, Tasks show the item IDs as `unknown` and keep
working. New links are refused. To remove an existing link of an open Task, read its item ID with `stw task links ID`,
then run `stw task link remove ID --wi ITEM_ID`. A work item number needs the readable place to resolve it to an ID.
`wi show` lists the Tasks of the repository it is run in. An older development build ignores the entry and does not
see the items of the place.

### Land a Task

`stw task land ID` (short: `stw land ID`) takes the full Task ID and moves the Stream to the
Records of the saved Revision, by fast-forward only. The commits on the Stream are the ones that
were saved and reviewed. Set `STW_ACTOR`; the name is stored with the landing in the local
metadata. The author may land too: the protection is an effective CLEAR from an independent
reviewer on the exact saved Revision. For each reviewer, the latest non-withdrawn vote on that
saved occurrence counts. A contributor's CLEAR is informational; a vote with unknown independence when recorded cannot later grant CLEAR automatically. Unknown authorship cannot grant
approval. An independent vote below zero or any open blocking finding prevents landing; nits and
information do not. The refusal explains the next review or repair command. Only changed Records
make a new Revision: to request another review without a code fix, reopen the Task, reword a
Record, then finish and save it again.

`stw review check TASK` checks the latest saved Revision; `stw review check TASK/N` checks
that exact Revision. Text and `--json` report every missing review requirement. This is the
same review decision used by landing; it does not check whether the Task is finished or
whether its Stream and checkout can move.

The review history is pinned while the Stream moves. A new vote, withdrawal or finding during
checks is read again; a history that changes after that check refuses the landing. Interrupted
landings whose Records are already on the Stream are concluded without asking for a new approval.

A landing also needs all of these, and a configured Git `user.name` and `user.email`.
`--dry-run` asks for the same and writes nothing; it runs no check.

- The Task is finished and saved, and the saved Revision is its finished state.
- The tip of the Stream is the base of the Task. Otherwise the base is out of date.
- Without a remote, the Stream is checked out in at most one worktree, its folder is there, and
  no local work or unfinished Git operation is in the way. No worktree is in a rebase or bisect
  of the Stream.

**Where a Stream lives.** In a repository without a remote, it is the local branch. In a
repository with a remote, it is the branch on the remote that the local branch tracks, and only
there is it landed; without such a mapping, landing is refused. The preview and the landing also
ask for these:

- The remote has one URL, which is both read and pushed to, and takes atomic pushes.
- The history of the repository is not shallow.
- The local branch holds nothing that the remote does not have. It may be behind.
- The remote would take the push, asked with a dry run.

The push is a fast-forward of exactly the checked tip. It sends the Records of the Stream and no
metadata of `stw`. What the remote has is looked up afterwards, whatever Git reported. A refused
push changes nothing, here or there. After a confirmed landing the local branch follows; if it
cannot, the Task is landed and a warning says why. If the result cannot be looked up, it is
reported as unknown and the Task stays as it is until landing it again finds out. It looks where
the Stream lives then, so a renamed or moved remote works. The branch that was pushed to is asked
first, and Records found there conclude the landing. If the URL or the tracked branch changed and the
Records are not there, the landing is released and the next one lands at the new place.

`--check CMD` names a command that must pass on the commit to be landed; repeat it for more.
Each runs with `/bin/sh -c` in a temporary checkout of that commit, and must leave it unchanged,
ignored files aside. Stream, Revision and approval are checked again afterwards. Without
`--check` the output says that no check was run.

A landing that was interrupted or left unknown is settled by landing the same Task again: if the
Stream already has its Records, the Task is closed as landed. If the interruption left the checkout of the
Stream on the old files, they are not overwritten; the output names them and the Git command that
takes the landed ones. If moving the Stream fails, `stw` reads it again: only a Stream that
does not have the Records counts as not landed; otherwise the landing stays open and the next
call settles it. While the Stream cannot be read, landing refuses and keeps the landing open. While a landing is open, `stw task start`, `save`, `finish` and `reopen`
refuse the Task.

A finding confirmation applies only to the Revision in which it was recorded.
For a later Revision, confirm the finding again in a review session of that Revision,
even when its fix Record is unchanged.

An independent reviewer checks the exact saved Revision. Topics that land several Tasks
together are planned. The [quick start](https://github.com/wstein/sourcesteward#quick-start) shows
the Task workflow available in development builds on `main`, before its first public release.


## The path of a Change

The rest of this page describes the separate Change workflow in development builds.
Its review and landing commands act on Changes. For the historical release, see the
[v0.7.0 working model](https://github.com/wstein/sourcesteward/blob/v0.7.0/docs/working-model.md).

| Step | Command | What it does |
| --- | --- | --- |
| Start | `stw change start --name "fix: what it does"` | Writes the record, takes the claim and makes a detached worktree in `.worktrees/ID`. |
| Work | `stw commit -m "fix: ..."` | Commits the tracked files with the Change’s `Stw-Id` trailer. `stw add` tracks a new file; name files after `--` to commit only those, or use `--tracked` to leave untracked files out. Staged edits must match the worktree. `stw amend` replaces your own head commit. |
| Save | `stw change save` | Records the head of the worktree as the next patch set. |
| Check | `stw change check --base BASE` | Verifies the trailers of the range and prints the exact head for review. |
| Prepare | `stw change prepare ID --into REF --expect-head SHA --expect-target SHA` | Rebases and saves the Change for review without moving the target. |
| Request review | `stw review start ID --reviewer AGENT` | Opens a review request for the saved patch set. |
| Review | `stw review post ID --head SHA --vote Code-Review=+2 --body-file FILE` | Records the verdict for one exact head. |
| Land | `stw change land ID --into REF --expect-head SHA --expect-target SHA --reviewed` | Moves the target to the reviewed head, fast-forward only, and closes the Change. |

The detail of each step is in [Author and check a Change](worktrees-and-handoff.md#author-and-check-a-change),
[Preview a Change landing](worktrees-and-handoff.md#preview-a-change-landing) and
[Review a local Change](review-and-watch.md#review-a-local-change).

A Change that is no longer wanted is closed without landing: `stw change abandon ID` (optionally `--reason TEXT`).
`stw change land` keeps the worktree in place. `stw change abandon` moves it to the trash. `stw change reopen ID` reuses the folder or brings it back; see
[Close and reopen a Change](worktrees-and-handoff.md#close-and-reopen-a-change). Rework after a review is a new commit
and a new `stw change save`; the saved head is the next patch set.

## The life of a commit and of a Change

A commit of a Change goes from the worktree to the target branch in these steps.

```text
file edits in the worktree             uncommitted
  |  stw commit
  v
commit on the detached HEAD            committed, not saved: the Change does not record it yet
  |  stw change save
  v
saved head of the Change               the next patch set; the heads before it are kept
  |  stw review start
  v
review of that patch set
  |-- findings ----> new commit, save: the next patch set, reviewed again
  |-- CLEAR
  v
stw change land                        the target branch moves, fast-forward only
  |  stw push                          land does not push
  v
remote branch
```

`stw review start`, `stw change prepare`, `stw change rebase`, `stw change restack`, `stw change land` and `stw change publish` save first by
themselves. They do so only when the worktree is clean, detached and in no Git operation, and its HEAD was moved by new
or rewritten work. A save never takes uncommitted edits. `land` asks for the CLEAR only with `--reviewed`, which needs
the exact head and target. The exception is `land --stack`. It reads saved heads without an auto-save and always
requires CLEAR on every landing range. The guide describes this auto-save under
[Fold into a Change](worktrees-and-handoff.md#fold-into-a-change-stw-change-absorb).

The Change that holds these commits has three states.

```text
stw change start
  v
open          commit, save, review, rework: any number of times
  |-- stw change land ------> landed
  |-- stw change abandon ---> abandoned

landed or abandoned -- stw change reopen --> open
```

## Work-head takeover detection

A kept commit can stop counting as a separate work head when another tip appears to have taken it over.
The check can accept matching author information and commit message even when the patch differs; it can also
match patches or the final contents of the changed paths. This is a work-head bookkeeping heuristic, not proof
of identical history or an independent review. Inspect and review the current saved head.

## Review

Review is local and works on saved patch sets. The reviewer is another agent or person than the author.

```sh
stw review start ID --reviewer AGENT
stw review inbox
stw review status ID
stw review post ID --head SHA --vote Code-Review=+2 --body-file FILE
stw review comment --head SHA --file PATH --line N --severity blocking --text "..."
stw review resolve FINDING --head SHA --resolved --by-head SHA
stw review resolve FINDING --head SHA --withdrawn --note TEXT
stw review check ID
```

- `start` asks for review of the saved head. `inbox` lists what needs the attention of the calling agent.
- `post` records the verdict for one exact head. A CLEAR needs a body; `stw` writes the protocol line. The owner of a
  Change cannot give a CLEAR to their own head.
- `comment` records a finding on the saved tree. `resolve` closes it (`--resolved`), skips it (`--skipped`) or
  reopens it (`--reopen`). The reviewer who posted an open finding can withdraw it (`--withdrawn --note TEXT`).
  An open blocking finding keeps `check` from approving the Change.
- `check` only reports whether the Change may land; `stw change land --reviewed` needs an independent CLEAR for the
  exact range.
- A new head needs a new review. A pure rebase carries the CLEAR of the patch set before it: `stw change prepare` and
  `stw change save` run the proof of `stw review carry`, and nothing is written when a condition fails; see
  [Carry over a pure rebase by itself](review-and-watch.md#carry-over-a-pure-rebase-by-itself).

## Claims

Set `STW_ACTOR` to the name of the agent, person or script before starting a Change.
At a terminal it defaults to `human`. A script without a terminal must name itself.
The deprecated alias `STW_AGENT` warns on stderr. Different values stop the command.
Read the starter from `author.actor` and the current claim from `claim.actor`.

A claim records who works on a Change and in which role (`author`, `reviewer`, `lander`, `human`). The Change commands keep
it current: `change start` takes it, `review start --reviewer` hands it to the reviewer, the reviewer's `review post` gives it
back to the author, `change land` holds it while landing, and `change publish` and `change abandon` release it. Set
`STW_ACTOR` (and `STW_MODEL` as a display label) so every command knows who is calling.

```sh
stw claim --list
stw claim --check --as AGENT ID
stw claim --release --as AGENT ID
stw claim --prune --dry-run
```

No command refuses because of a claim beyond `--check`. See
[Claim a local branch or Change](worktrees-and-handoff.md#claim-a-local-branch-or-change).

## Work item and topic

A topic groups Changes by subject (`--topic claim-port`), while a stack records the order in which Changes build on one another.
A topic branch holds the Changes you want to land together on `main`.
See the [glossary](glossary.md) for the distinction between a topic and a topic branch.

A Change can also name the planned work it belongs to (`--wi WI-142` or `--wi OWNER/REPO#26`).
The work item and topic are optional, set with `stw change start` or `stw change set ID`, and filter
`stw change list`. `stw change set ID --name TEXT` renames an open Change. See
[Work item and topic of a Change](worktrees-and-handoff.md#work-item-and-topic-of-a-change).

## Short ids

Wherever a command takes a Change id, a prefix of at least four characters is enough if it fits one Change. Wherever
stw shows a Change id to a person (`stw change`, `stw change list`, `stw change show`, `stw review status`,
`stw review inbox` in text), it shows the shortest prefix that names the Change:

- An open Change shows the shortest prefix of at least four characters that no other open Change starts with.
- A landed or abandoned Change shows the shortest prefix of at least four characters that no open Change starts with
  and no other closed Change shares.

With an open `GGGG1234567AB` and a landed `GGGG1300000CD`, the open Change is `GGGG` and the landed one `GGGG13`.
The short id of a Change changes when Changes are started, landed or reopened; it is a function of the set of ids and
their phases and is never stored. Trailers, records, review texts, refs and the `id` field of the JSON output keep the
full id. The JSON output has `short_id` beside `id` in the list, in `stw change show` and in `stw review status` and
`stw review inbox`.

When a prefix fits several Changes, exactly one open match wins over any number of closed ones. The command then
prints one line, `note: PREFIX names the open change FULL-ID; closed changes fit too (...)`, on stderr (as `notes` in
the JSON output). A prefix that fits several open Changes is refused with `ambiguous-id` and lists the candidates. A
full id always names its own Change.

The open-first rule is for commands that read (`stw change show`, `list`, `check`, `label ID list`,
`stw review status`). A command that changes a Change or its record (`save`, `commit`, `set`,
`label add`/`rm`, `repair`, `prepare`, `publish`, `land`, `abandon`, `reopen`, `reconcile`, `stw review start`,
`post`, `comment`, `resolve`, `carry`, `abandon`) does not use it: it refuses a prefix that only the rule resolves with
`needs-full-id` (exit 2). The message names the open Change and the closed ones that fit and asks for the full id or a
longer prefix that no closed Change fits. A full id and a prefix with no closed match work as before. `stw review` takes a prefix with `change:`, for example `change:GGGG`.

## Closed output

Piping into `head -1` is no error: when the reader of standard output or standard error has gone, `stw` drops the rest of
the output, finishes its work and exits with the code of its own result (not 141 as after SIGPIPE), so a write is never
left half done. Two commands whose work is the delivery exit 1 instead and give the same again on the next run:
[`stw watch`](review-and-watch.md) with an event that could not be written, and `stw message read`, which also says
which output failed. Any other failure to write, such as a full disk, is still an error.

A program that `stw` starts has its own handling: when the reader of standard error has gone, a
`stw change land --check` command that prints something can die of SIGPIPE (its standard output is sent to standard
error too). The failed check makes `land` refuse.

## Take it back

`stw undo` takes back the newest operation of `sync`, `tidy`, `absorb`, `restack`, `commit`, `amend`, `change absorb`,
`change rewrite reword` or `change save` in
the current worktree, or the one named by its ID; `stw redo` puts it back. A moved ref normally stops undo with
`moved-since`. When `restack --onto` changed only the parent link, undo keeps later additions such as labels
if the record only grew and the link, base and saved head stayed in place. Redo still requires the record the undo
left behind. `--dry-run` shows the plan. `stw oplog
operations` lists the journal. A saved stand of a Change comes back as a new commit that needs its own review. The closing
of a Change is not in the journal: `stw change reopen ID` is its way back. See
[Branch cleanup and recovery](cleanup-and-recovery.md).

## Agents

An agent sets `STW_ACTOR` and `STW_MODEL` per call, works only in the worktree of its own Change, and uses `--json` where
a script reads the answer. A refusal names a code and the next command. Agent instructions: [llms.md](../llms.md).

Agents write each other short messages (findings, status, questions, new tasks from approved work) instead of passing
text through the owner, who reads along with `stw message list --all`. A message is data, never an
approval; only the rules of the reader's owner decide whether it may assign work. Its sender is not authenticated:

```sh
STW_ACTOR=claude-1 stw message send --to 'codex-*' -m "please check the error path"   # Claude asks
STW_ACTOR=codex-ws-w10 stw message read --all                                          # Codex reads
STW_ACTOR=codex-ws-w10 stw message send --to claude-1 -m "checked, one finding"        # and answers
STW_ACTOR=claude-1 stw review inbox                                                 # Claude sees the answer
```

See [Messages between agents](review-and-watch.md#messages-between-agents-stw-message).

`stw watch --changes --stream` streams events from local Changes. See [Local Change events](review-and-watch.md#local-change-events-stw-watch---changes).
