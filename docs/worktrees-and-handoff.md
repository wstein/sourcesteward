# Worktrees and handoff

[SourceSteward 101](../README.md) · [Command reference](https://wstein.github.io/sourcesteward/reference/) · [Carry-over check](review-and-watch.md#carry-over-check-stw-review-carry-over-m4)

## Worktree checkpoints

Use `stw worktree add-plan REV DESTINATION --json` to resolve a local
revision to a commit, without creating a worktree. Save the result's `plan`
object outside the source worktree, then run
`stw worktree add-apply PLAN --json` in the same repository. Apply checks
that the plan identifies the Git common directory, that the pinned SHA-1
commit is available locally, and that the canonical destination is still
vacant. The destination's parent must already exist.

Apply checks out the saved commit in a native linked worktree with detached
HEAD. The plan pins that commit; apply never follows a live branch tip and
passes only the pinned SHA to `git worktree add`. If the pinned commit is
missing locally, apply refuses. Apply leaves the source checkout, its index,
and existing refs in place. If Git reports a checkout error, inspect the
reported destination and `git worktree list` for partial state before
retrying.

The plan also records the revision as typed (`revision`). Plans saved before
this field existed have no `revision`; stw applies them as before. Older stw
versions reject a plan that has it. At apply time stw resolves the revision
again and compares it with the pin:

- Same commit: the JSON report has `"tip_drift": false`.
- A different commit, or the revision no longer resolves: apply still creates
  the worktree at the pinned commit and exits 0. The report has
  `"tip_drift": true`, `revision`, `pinned_base` and, when the revision still
  resolves, `revision_tip`, plus a `notices` array with one sentence naming
  both commits. Text output prints the same notice and two ways to go on:
  run `add-plan` for the revision again to get a plan for its current
  commit, or continue at the pinned commit.
- Plan without `revision`: no check; `tip_drift` and `notices` are absent.

All of these fields are additive; `base`, `destination` and `created` keep
their meaning.

Use `stw worktree checkpoint --task NAME --plan --json` to inspect the selection,
then omit `--plan` to save it. Use `--include PATH` for each explicitly selected
non-ignored untracked file. Paths are relative to the worktree root. The
checkpoint records the source base, staged index contents, and working-tree
contents separately. Git publishes it under `refs/stw/tasks/NAME` only if the
ref still matches the value observed at the start. Earlier checkpoints remain
reachable through the task history. Source branch, index, and files are left as
they were. If the command stops around publication, `worktree inspect` reports
the checkpoint currently selected by the task ref.

With `--json`, these commands use schema 5. Checkpoint and resume put one
repository result under `data.items[0]`; inspect puts its result under `data`.
For a checkpoint plan, save `data.items[0].plan` and pass that object to
`--apply-plan`. Refusals have null data. A failure after a write began carries
the known partial result and reports the writes in the envelope.

`worktree retirement-plan --task NAME --json` compares the current HEAD,
index, and worktree with the task's published checkpoint. It reports staged
differences, worktree differences (including uncaptured untracked files), ignored
files, local-only commits, and active Git operations. On Unix it also reports
executable-bit changes even if the repository disables Git's file-mode checks.
Local-only commits are counted against all local remote-tracking refs, without
fetching. If none exist, every commit reachable from HEAD is local-only.
The preview returns successfully with `ready: false` if any of these checks finds
a blocker or if HEAD moved from the checkpoint base. It writes only a temporary
index. Keep the worktree idle during inspection and rerun the preview if its
state changes.

`worktree resume CHECKPOINT DESTINATION` creates a fresh detached linked worktree
at the recorded base. It restores the index and worktree separately, so selected
untracked files remain untracked. Choose a fresh destination with an existing
parent. A failed or interrupted restore leaves a sibling
`DESTINATION.stw-handoff-incomplete` marker. Use a fresh destination to retry.

This initial implementation uses the local Git runner (Git 2.46 or newer and a
configured Git identity for checkpoint commits). It supports SHA-1 repositories
with full worktrees and a regular index. Sparse checkouts, submodules, Git
operations in progress during capture or resume, worktree attributes, and
special index flags are refused.
Keep the source idle during capture. HEAD or index changes detected before
publication cause a refusal. Checkpoints survive loss of a worktree while their
Git objects remain available. Recovery after VM loss needs independent storage.

## Claim a local branch or Change

Use a claim to record who is working on a branch or Change. Inside a Change's
detached worktree, the default target is that Change. In a branch checkout
the default is the branch. A detached Change and its base branch have
independent claims.

```sh
stw claim --as terra-1 --task "Clarify the review checklist"
stw claim --list
stw claim --check --as sol-1 CHANGE_ID
stw claim --release --as terra-1 CHANGE_ID
```

A different owner, including `human`, causes the check to exit 2. A planned
override can use `--check --force` to report the override without changing
ownership. `--steal TARGET` takes ownership and records the previous owner.
Claims older than seven days are marked stale and remain in effect until
released or taken over. Set `STW_ACTOR` to reuse an identity across commands.
An actor can be an agent, a person or a script. Use 1–40 lowercase ASCII letters,
digits, dots, underscores or hyphens. The deprecated alias `STW_AGENT` still works
and prints one warning on stderr. If both names are set, their values must match.

An optional `--model MODEL` (or `STW_MODEL`) is recorded for display. Only the
agent ID determines ownership.

Claims live in local Git refs. An existing worktree owner marker stays
readable for worktree protection. A claim can create a marker in a verified
worktree. Release clears the claim ref. Use `--json` for script output.

In JSON, read the holder from `actor`. Version 0.7 also prints the deprecated
`agent` with the same value in claim, list, check, handover and release records,
including the previous holder. Stored claim records keep their original format.

A claim records a role: `author`, `reviewer`, `lander` or `human` (`--role`;
default `human` for the agent `human`, else `author`). A claim of the agent
`human` also records `git config user.name` (read only), so a display can
name the person. A record from before the role existed has none; it shows as
`human` for the agent `human` and as `unknown` otherwise, because nothing in
the record tells an author from a reviewer.

The Change commands keep the claim of a Change current. No command refuses
because of a claim beyond the check above.

| Step | Claim |
| --- | --- |
| `change start` | the caller takes it as `author` (at a terminal the default is `human` with role `human`) |
| `review start --reviewer X` | the claim goes to the first reviewer as `reviewer`, the author's claim is recorded as `previous` (not with `--wip` or without a reviewer) |
| `review post` by that reviewer | the claim goes back to the owner of the work as `author` (released when no owner is recorded); a post by another agent leaves it |
| `change land` | the lander holds it while landing; released at the end, restored if the landing fails |
| `change publish`, `change abandon` | released |
| `change reopen` | the caller takes it as `author` |

A reviewer works in own copies, not in the Change worktree; the claim shows
who is on the Change. The owner of the work is recorded in the review request
(`Stw-Owner`) and in the reviewer or lander claim (`work_owner`); the review
owner never depends on a claim that is gone. `stw claim --role reviewer|lander`
is refused (`no-owner`) unless the claim it replaces names an owner. The report of a command that releases or hands over a
claim names it (`claim_released`, `handed_over_from`).

`stw claim --prune` releases the claims of landed and abandoned Changes and
names each one. `--dry-run` writes nothing. Claims of open Changes and of
branches are kept. Nothing prunes while reading.

In schema 5, look for the claim on `data.items[]` in `stw change list --json` and
`stw review status --all --json`, on `data.change` in `stw change show --json` and on
`data.repos[].changes.items[]` in `stw status --json`. The claim is `null` when nobody
holds the Change. Otherwise it records `actor`, `model`, `role` and `since`.

The list marks each open Change whose saved head holds an unresolved conflict with `(in conflict)`.
This includes conflicts inherited from a lower Change. In JSON, `conflicts` lists the paths
as in `show`, including the originating Change for inherited paths. The lifecycle status stays open.
If a record cannot be read, the list reports a finding and marks affected rows with
`(conflicts unknown)` and `conflicts: null` in JSON.

The `UNSAVED` column of `stw change list` shows the number of unsaved commits
and changed files separately, or `no` if both counts are zero and HEAD is
unchanged. Commits reachable from the saved head or a local default branch
are excluded. A changed HEAD with no additional commits shows `head moved`,
alongside any changed files. Unavailable counts show `unknown`. The list's
JSON rows carry `unsaved_commits` and `unsaved_files` (numbers, or `null` when
unknown); `unsaved_head` remains the changed HEAD's SHA, or `null`.

### Inspect saved work

Use `stw change path ID` to print the verified local worktree path, for example
`cd "$(stw change path "$id")"`. In that worktree, omit the ID for either command below.

- `stw change log [ID]` lists commits reachable from the saved head excluding those reachable from the base.


- `stw change diff [ID] [-- PATH...]` prints the saved patch. Paths are literal and relative to the repository root.
  Add `--since-review` to compare with the last nonzero Code-Review vote, including a negative vote.
  A carried CLEAR supplies the reviewed head on the new base, also after further commits.
  A request alone has no reviewed head. If the base changed, use the full patch to avoid including upstream edits.

In `change show`, `change diff` and non-vote review `--head` options, use `ID/2` for saved
patch set 2, `ID/latest` for the newest one and `ID/-1` for the preceding one, even when an
older patch set is current. `ID/reviewed` selects the last CLEAR and `ID/landed` selects the
landed work. `ID~3`, `ID^` and `ID/2~3` follow commit parents as in Git. For review, the
commit must belong to a saved patch set of the named Change. A vote requires a numbered
patch set or a full commit SHA; moving addresses and branch names are refused. In the
other commands named above, use a branch's full name, for example `refs/heads/ID/2`.
`@` and `%` after an ID are reserved.

Each command accepts `--json` and reads the Change without saving worktree edits.
Diff needs Git 2.41 or later. It ignores worktree attributes and produces binary patches.
Text output escapes invisible format characters such as U+202E and control characters other than
tabs and newlines. This also applies to pipes because a pager may display the result.
Text replaces invalid UTF-8 with U+FFFD.
JSON preserves every patch byte. Read `diff` as indicated by `encoding`, either `utf-8`
or `base64` for patches containing invalid UTF-8. For an exact patch use `stw change diff ID --raw >change.patch`.
Raw output includes untrusted bytes and requires a pipe or file. It conflicts with `--json`.

### How far a Change is behind

`stw change show ID` names the branch or Change it follows. A distance of `behind 2` means that two commits of that
target are missing from the saved base. The count includes all parents of a merge and counts each commit once. It uses
the local branch or remote-tracking ref as it stands, without fetching. For a Change below, it uses the saved head,
not unsaved work. `stw change list` omits the distance when the base is current.

A landed or abandoned Change has no distance of its own. `show` and `list --all` leave the distance out of the text,
even when the target has moved since closing. An open Change that follows a closed one still shows the state of that target.

In the JSON of both commands, `behind` is `null` if the Change is closed or has no target. Otherwise it has `state` and
`commits`. The count is zero for `current` and positive for `behind`. It is `null` in the following cases:

- `rewritten`: the lower Change no longer contains this Change's base.
- `landed` or `abandoned`: the lower Change is closed.
- `unknown` (printed as `behind ?`): the target or its history cannot be read, or a shallow clone leaves the distance uncertain.

Reading a distance leaves the saved base and the `follows` record alone.

## Clone with the data records: `stw clone`

`stw clone <url> [dir]` changes the filesystem: it runs `git clone`, then `stw data fetch`, so the records under
`refs/stw/data` arrive with the repository. It lists `.worktrees/` in `.git/info/exclude` of the clone (the one file
stw writes apart from the fetched records; Git itself writes the remote and branch configuration. stw writes no Git
configuration, hook, `user.*`, `credential.*` or `safe.directory`).

Passed through to `git clone`: `--depth`, `--shallow-since`, `--shallow-exclude`, `--single-branch`,
`--no-single-branch`, `-b/--branch`, `-o/--origin`, `--filter`, `--no-tags`. Other options are a usage error (exit 2).
`--depth` and `--shallow-*` print a warning (`warnings` in `--json`): the data records may be incomplete.
`-C PATH` runs as if started in PATH. [`stw clone --json`](../schema/cli/5/clone.json) puts the checkout in
`data.items[0]`. Its `repo` is the new repository root (`.`). `dir.path` locates it from the workspace
or starting directory, alongside `remote`, `updated`, `oversized` and `warnings`. If Git created the clone
and the data fetch fails, the result is `failed`. The item stays in `data`, `writes` includes `clone`,
and `error.next` gives the fetch command for that checkout.

Data records each have a limit of 1 MiB (1,048,576 bytes), the sum of canonical event blob sizes in the record.
`stw data append` refuses an event that would exceed this limit before writing the record. `stw data fetch` skips
incoming records over the limit that it would otherwise take over, names them in text and in `oversized` in JSON,
and takes over the other records. A clone reports the same skipped names. Records already present locally stay.

Each fetch stages its records under a separate `refs/stw/data-incoming/<run>/` prefix. It tries to remove its own staging
refs when it returns, including after a refused fetch. An interrupted fetch can leave staging refs behind, which
subsequent fetches ignore. For recovery, first stop every fetch using the repository, including fetches started
by `stw sync` or `stw clone`. List the abandoned staging refs and their current object IDs with
`git for-each-ref --format='%(refname) %(objectname)' refs/stw/data-incoming/`. With authorization to remove a
specific abandoned ref, remove it with `git update-ref -d <full-staging-ref> <object-id>`, using the full name
and object ID from that list. A changed ref is refused; never remove a live fetch's staging refs.

- A target directory that exists and is not empty is an error as with git; nothing is written to it.
- A remote without records is no error: `no stw data on the remote`.
- When the fetch of the records fails, the clone stays and the exit code is 1 (`data-fetch-failed`); run
  `stw data fetch` in the clone to catch up.

## Change ids

The terms of `stw` are in the [glossary](glossary.md).

A Change id has 12 to 64 upper-case Crockford base32 characters, the first one of `G` to `Z` (so that an id never reads as a hex commit hash). stw reads an id exactly as it is written: a 12-character id stays a 12-character id and a 13-character id is another id; there is no alias and no migration. New ids have 13 characters; ids of 12 characters made earlier stay as they are. Typed text may be a prefix of at least 4 characters; an exact id is taken before a longer id that starts with it.

## Work item and topic of a Change

Both are optional facts in the record of the Change (`refs/stw/changes/<id>/meta`), never a commit trailer.

```
stw change start --name "What it does" --wi WI-142 --topic stack-1
stw change set ID --wi acme/tool#26          # replaces the work item
stw change set ID --topic ""                 # an empty value removes it
stw change list --topic stack-1              # filter; --wi ID filters by work item
```

`--wi` takes exactly `WI-<digits>` (1 to 9 digits) or `<owner>/<repo>#<n>` (a GitHub owner, a repository name, a number
without leading zero). Leading zeros of `WI-<digits>` are removed (`WI-0007` is `WI-7`, `WI-000` is `WI-0`), when a value is
recorded, when an older record is read and in `--wi` filters. Anything else is refused with `bad-work-item` (exit 2). `--topic` takes 1 to 40 lowercase ASCII
letters, digits and single inner hyphens; anything else is refused with `bad-topic` (exit 2). A refused `start` creates
no Change. `set` works on open Changes (`change-closed` otherwise), takes `--dry-run`, and reports `unchanged` when the
value is already set. The record keeps the last 16 values of each kind.

`stw change set ID --name "<text>"` renames an open Change. The name is checked like the one of `start` (below), but an
empty value removes nothing: it is refused with `name-required`. `--name` can be combined with `--wi` and `--topic`; a
refused value writes none of them. The head, the commits, a CLEAR and the votes stay. The commands that show the name of
a Change show the new one; `show` also lists the earlier ones (`earlier name` lines; `history` in `--json`), up to the
last 16 names. `stw undo` does not take back a rename (nor any other `set`): right after one it takes back the newest
operation before it, and names that operation. To go back, set the earlier name.

`stw change set ID --postponed "<reason>"` rests an open Change and `stw change set ID --no-postponed` ends that. The
reason is checked like the one of `abandon` and may not be blank (`bad-reason`). It is a fact of the record with the
time and the agent; the status stays `open`, so an older version reads the Change as before. While it lasts:

- `list` shows the Change at its end with the state `postponed` and the reason, and does not count it as open;
- `save` of new commits or a new base, `rewrite reword`, `absorb --apply`, `publish`, `review start`, `review check`,
  `prepare` and `land` refuse it with `postponed`; the message names the command that ends the state. They do not end it
  themselves: whether the Change is taken up again stays a decision of its own. `rebase`, `resolve`, `claim` and
  `abandon` are not affected.

`postponed` is `null` or `{reason, since, by}` (`since` in seconds since 1970, the start of the state; `by` may be
`null`) in `change list --json`, `change show --json` and `review status --json` (`subjects[]`); a closed Change shows
`null`, and `reopen` brings the state back. `stw watch --changes` tells the start and the end as `postponed-changed`.
`stw undo` does not take it back: use the other option.
An older stw cannot read a watch state directory that holds the new event: bring both to the same version.

The fields `work_item` and `topic` are null when not set. They appear in `data.items[]` for
`stw change list --json` and `stw review status --json`, in `data.change` for `stw change show --json`
and in `data.repos[].changes.items[]` for `stw status --json`. Text output adds them in short form: `[WI-142 · topic stack-1]` in `list` and `review status`,
` · WI-142 · topic stack-1` in `status`, and the lines `work_item` and `topic` in `show`.

`stw change start` records the caller from `STW_ACTOR` and the optional model label.
With no name at a terminal it records `human`. Without a terminal, set a name
before starting, for example `STW_ACTOR=nightly stw change start --name "Update fixtures"`.
An absent or invalid name, including the reserved `unknown`, stops creation with
`actor-required` (exit 2) before the first write. No claim, take-over, review, landing or
reopening changes it, and it is shown only: it gives no rights. `author` is `{actor, model}` or `null` and appears where
`work_item` does; `show` prints an `author` line. A Change that was started before the author was recorded has no
author (`null`): a claim says who works now, not who started, so nothing is derived from it. A stored name or model that
`start` would refuse is left out. The `claim` object carries `previous` (`{actor, agent, since}`), the holder
before this one, when there was one.

## Track, forget and remove files

These commands work in any worktree. `FILE` is relative to the current directory and is taken literally; a
directory or a submodule is refused. Every file is checked before the first one is written, and `--dry-run` shows
the steps. Plain Git sees the same index.

- `stw add FILE...` records that a new file is to be tracked, like `git add -N`. Its contents are read at commit,
  so later edits are part of it. A tracked file stays as it is; a forgotten one is tracked again. An ignored file
  is refused.
- `stw forget FILE...` stops tracking and keeps the file. A file that was only added is untracked again. For a
  committed file the next commit records the removal, and the file is untracked from then on: add it to
  `.gitignore` or commit with `--tracked`. It refuses staged contents that differ from the worktree.
- `stw remove FILE...` (`stw rm`) deletes tracked files and registers the removal. It refuses edits and staged
  contents that no commit holds, and a file that was only added (`stw forget` keeps it). `--after` registers the
  removal of files that are already missing.

A `stw change commit` that was killed between moving HEAD and writing the index is repaired by these commands
first.

## Author and check a Change

A Change has one target, a durable local branch: a default branch or one that `stw.durableBranches` names (without
that setting `release/*`). `start` takes it from `--base BRANCH` (also from a remote-tracking copy of it), from the
Change below, or from the branch you are on; otherwise it is the default branch, and the Change begins at its tip. A
repository without any of these refuses with `target-missing`. `change show` prints the target, `(assumed)` for a
record of an earlier version; such a record stays readable where no target can be assumed (`unknown`), and `land`
then asks to choose one. `land` moves only this branch and never replaces a renamed or deleted one; a remote-tracking
branch of it in `--into` only proves. `stw change rebase ID --onto BRANCH`, or `restack --onto` with another durable
branch, changes the target of the Change and of the Changes above it. `stw undo` and `stw redo` move the target with
the commits. Of the Changes that moved along at the time, only those still above it and sharing its target move back.
A Change restacked onto its own branch keeps that branch, even if it has the same name as the inherited target.
A CLEAR or a -1 given for the old target no longer counts. A Change above an open one cannot take another target than
that one.

Create the Change with `stw change start --name "<what the change does>"`. The name is required: an empty or blank
name is refused with the code `name-required` (exit 2) and writes no record and no worktree. A record that already has
an empty name is read and shown as before. The name is stored without surrounding blanks; a control character in it is
refused with `bad-name`.

Run these commands in the detached worktree created by `stw change start`.
Run `stw change commit` directly on the files in the worktree. Without paths, it commits changes to
tracked files and new files marked with `git add -N` (intent to add). After `--`, name only the files
to commit, relative to the worktree root. Git applies attributes, runs the commit hooks and signs as configured.

For a new file, run `git add -N -- path/to/file` to include it with your tracked edits, or use
`--tracked` to leave unknown new files out this time. The next commit checks again. Giving paths after
`--` limits the commit to those files, including any new files you name. Confirm missing tracked files
by naming them after `--` or recording the deletion with `git rm`.

Staged additions, renames, removals and edits are accepted when they match the worktree. A path left
out of the selection keeps its staged version. If any staged path differs from the worktree, the command
lists the affected paths and refuses the commit. Compare `git diff --cached` with `git diff` and save
any separate staged edits before using `git restore --staged -- path/to/file`. The index then agrees
with HEAD for the committed paths. [Recover an interrupted commit](cleanup-and-recovery.md#an-interrupted-change-commit).

The local record of a Change (`<git common dir>/stw/changes/<id>.json`) keeps the path of the worktree under the key
`worktree`. A record written before the rename has the key `workspace`: it is read as `worktree` (a record is data,
not a command) and every write of the record stores `worktree` only. A repository that is a submodule keeps its
worktrees below its own work tree (`<work tree>/.worktrees/<id>`); stw takes that work tree from `core.worktree` in
the config of the submodule's git dir, also when it runs inside a worktree of the Change.

```sh
stw change commit -m "fix: describe the change" -- path/to/file
stw change save
stw change check --base "$base"
```

Use the full commit ID directly before the work as `$base`. The check prints
the exact HEAD for review after verifying each commit in the linear range
(up to 200). After a rebase, check against the new base and review its new HEAD.

By default `--amend` also includes every tracked worktree edit. Use paths to limit the edits.
For the message alone use `stw change rewrite reword`.

`stw change commit --amend -m "updated message"` replaces a commit that
carries the same Change trailer or no `Stw-Id` line; in the second case the
trailer is added to the new message. A commit with another Change's trailer or a
malformed one is refused (`invalid-change-trailer`). The base commit and a head
that is outside the Change's range are refused (`amend-outside-change`). Commit hooks and configured signing
run as with a Git commit. If a hook removes or changes the trailer, the command
reports the new commit ID and leaves it in the worktree for inspection.
Commit and amend leave saving the Change record to `stw change save`.

`stw change commit` checks the message Git wrote, including edits by a hook.
`stw change prepare` checks the commits in the resulting landing range.
Use a Conventional Commits subject such as `fix(cli): show the target`.
At commit time, both the hook and `stw change commit` leave `fixup! `,
`squash! ` and `amend! ` subjects alone for Git's autosquash. If one remains
in the landing range, `prepare` warns about it. The [release entry belongs to the Change](review-and-watch.md#review-a-local-change).
For compatibility with drafts based on commit messages, `feat` and `fix` still warn about a missing
`User-visible: <one sentence>` trailer or `Changelog: skip` in the final
trailer block. These warnings appear on stderr or in the JSON `notes` array
and leave the command's exit status unchanged.

### Which change a commit belongs to

The records decide; the `Stw-Id` line counts only for a commit that no record lists. A record lists a commit when the
commit lies on the first-parent line from its head, a predecessor or a kept commit down to a base, or when its change
landed with it. A walk can run on into a default branch (local or remote-tracking); there it lists only a commit whose own
`Stw-Id` line names the change, the head of the change, and what a landed change holds from its head down to its last
base. Closing a change as `landed` (by `land` or
`reconcile`) writes a fact
`{"k":"commits","v":[SHA,...],"target":REF,"why":"land"|"reconcile"}` with the numbers its commits have on the target.
The landed list holds the commits of the target above the base that
name this change and no other. A commit without a `Stw-Id` line is never listed; a landing names such commits of its
work (`possibly work of this change`, the first five in text, all in JSON `unlisted`), for after a rebase by hand they
can be commits of others. On a default branch a walk lists of them only the head of a change and what lies between the head and the last base of a landed one. A squash merge
whose commit has no line closes without a list: that commit belongs to no change.
A landed list counts before the saved work of another record. `stw change show HASH`, `reconcile`, `stw topic plan`
and the worktree report read this order. `save`, `land`, `prepare` and `rewrite` still refuse a commit of the change
that carries another id.

### Add the Change trailer before committing

Run `stw change hook install` once per clone. A normal `git commit`, also from VS Code, then gets the
`Stw-Id: ID` line in a detached worktree of an open Change. Git signs the message with the line already in
it and `stw change save` can record that commit without changing its id. The hook needs Git and a POSIX shell.
Run `stw change hook install` again to update an earlier stw hook. In an open Change the hook
also warns on the subject and changelog trailers described above, including with direct `git commit`.
Its advice never rejects a commit. An original chained hook can still refuse one.
Cloning does not install it. The main checkout and ordinary linked worktrees keep their own messages.

`stw change hook status` reads the state. `stw change hook remove` removes the unchanged script.
With an existing executable `commit-msg`, inspect it first. Only `stw change hook install --chain`
keeps it as `commit-msg.stw-original` next to the script and runs it first in every worktree. Its refusal
stops the commit. Removal restores that file. A symbolic link, a reserved backup name or a configured
`core.hooksPath` blocks installation and removal. The command never changes Git configuration.
With a configured path, inspect the path shown by `status`. You can copy `src/change/commit-msg.sh` from the
stw source to a trusted location and call it from your own commit-msg hook with the message file as its argument.
Keep the script outside the tracked worktree so another checkout cannot change the code your hook runs.

The hook keeps a message that already has a Stw-Id line. It skips empty messages, fixups, squash and amend
subjects and commits during a merge, rebase, cherry-pick or revert. Git does not tell a commit-msg hook
whether the command was `--amend`; if the new message lacks a line the same rule as for a new commit applies.
The hook reads `commit.cleanup` when deciding whether a line starting with `#` counts as a subject.
Git does not pass a command-line override such as `--cleanup=whitespace` to the hook. For an edited issue
subject such as `#99 fix`, use `git -c commit.cleanup=whitespace commit` so both see the same setting.
Use `git commit --no-verify` to bypass commit-msg and the other checks Git skips with that option.

### Reading a write result

With `--json`, these commands report `schema_version: 5`:

- `change set`, `save`, `repair`, `hook status`, `hook install`, `hook remove`, `label`, `recover`, `resolve`,
  `reconcile`, `abandon` and `reopen`
- `review comment`, `resolve` and `abandon`

Read the repository and preview flag from `data.items[0].repo` and `data.items[0].dry_run`.
Each entry in `data.items[0].changes` gives the Change id in `change`, its heads in `before` and `after`,
and its `base` and `patch_set`. A hook or a recovery pin of a plain branch has no Change.
Its fields, such as the hook state or the recovery worktree, are on the repository item itself.

For example, after `stw change save ID --json`, read `data.items[0].changes[0].after` for the resulting head.
The fields `kind`, `stamped`, `backup_ref` and `warnings` belong to the same entry.
`explicit_base` gives the commit selected with `--base`. A refusal has `data: null`.
Read the suggested command from `error.next[0].command` when present.
On success, the undo command is in `next[].command` and the operation ID is in `operation`.

### Saving the worktree head

`stw change save` adds a missing `Stw-Id: ID` trailer to the commits of the open Change, for example those made
with `git commit` in its worktree. Only the own commits are rewritten: the commits above the base of the record that no
local or remote-tracking branch contains. The base, commits outside the Change and landed commits stay as they are.
The rewrite changes messages only: trees, authors and order stay, and a commit that has the trailer keeps its id
unless a parent below it changed. A commit with a `Stw-Id` line that is not this Change's, or malformed, is refused
(`invalid-change-trailer`); repeated lines of this Change's own id, as a squash leaves them, stay allowed. A commit of a
parent Change below yours is one of those: name the base with `save --base REV`, which also limits the commits that
are rewritten. A Change with a merge commit and a missing trailer is refused (`change-has-merge`).
The rewrite starts at the lowest commit without the line and writes every commit above it anew. A commit there that only
another branch holds (for example one fast-forwarded in from a colleague's branch) would drop out of the history, so
`save` refuses with `commits-held-by-a-branch` and writes nothing, with `--dry-run` too. The message names the commit,
its author and the branch, and three ways on; then save again. If the work is the Change's, give the commit the line
with the named `git rebase --exec` command (the commits keep their author; nothing is lost). If the Change needs the work
of another, land that branch first. If it does not need it, the named `git rebase --onto` takes the commit out of the
Change; it stays on its branch. Commits that stw itself wrote anew in this worktree (`absorb`, `rewrite reword`, the
stamp) count as made here, also when a branch points at them. Such a commit below the lowest commit without the line
stays as it is.
`land`, `prepare`, `rebase` and `publish` refuse the same case with the same code, also with `--dry-run`.
The worktree HEAD moves with a compare-and-swap on the head the save read (`worktree-head-moved` when it changed).
Before that, `refs/stw/backup/<run>/1` holds the old head and the op log has a line for it. JSON has `stamped` (the
rewritten commits as `old`/`new`) and `backup_ref`; with `--dry-run` `stamped` lists the commits that would change
and nothing is written. The new head replaces the old one (no second work head). A CLEAR of the old head is carried
over to the new head when every tree, author and parent is unchanged and each new message is the old one plus the
`Stw-Id: ID` line of this Change (`proof: stamp`, `compare_msg_only` in `src/change/local_review/policy.rs`); the old
commits need no trailer. The rewritten commits are signed where Git signs (see "Signing" below); a new or renewed
signature does not cost the CLEAR, and a missing one is accepted for this stamp. Any other change of a header, a message
or a tree, or another trailer, does not carry.

**Signing.** With `commit.gpgsign` these commits are signed with Git's own setting: those that the stamp of `save`,
`absorb`, `change rewrite reword`, `change rebase`, `change resolve --done`, `prepare`, `land`, `restack prepare`,
`worktree commit-apply` and `repo attach` write, and the copy that `stw undo` or `redo` makes of a saved stand. The setting is: `gpg.format` (openpgp, x509, ssh), `user.signingkey`,
`gpg.program`, `gpg.<format>.program` and `gpg.ssh.defaultKeyCommand`. stw builds the commit and runs only the signer.
A signing program of any format named in the repository's own config (also through an include) is never started (`refused`). A signing setting (`commit.gpgsign`, `user.signingkey`, `gpg.format`, `gpg.program`, `gpg.<format>.*`) given in `GIT_CONFIG_COUNT` or `GIT_CONFIG_PARAMETERS` is `refused` by every command that signs or has Git sign, because Git does not get these variables from stw; write it into the Git config or into a file named by `GIT_CONFIG_GLOBAL`. A
passphrase is asked at a terminal; without one `ssh-agent` or `gpg-agent` must hold the key. A signature that fails
ends the command with `signing-failed` (`--json`: `error.code`) before any ref, index or file is moved; `repo attach` takes its run back. stw's records
under `refs/stw/`, checkpoints, backups (also those of an open resolve) and previews stay unsigned. A `--done` that
cannot sign leaves the resolve open with the edited files.

`change commit` (also `--amend`) runs `git commit`, which signs itself and runs its hooks. It signs with the same rules:
stw reads and checks the setting first and tells Git on its command line whether to sign, so nothing of that reaches the
commits that hooks make. Git gets `GIT_CONFIG_GLOBAL`, `GIT_CONFIG_SYSTEM` and `GIT_CONFIG_NOSYSTEM` as stw read them,
and the signer the same environment. A signature that fails ends the command with `signing-failed`, with `HEAD` and the
index as they were. A commit that runs into the time limit while Git signs ends with `failed`, and the message names the
signer.

Git runs and signs the rebase requested with `sync --rebase`. stw checks the setting as above and refuses
before anything moves, says `--gpg-sign` on the command line and gives Git the config files and the signer the
environment as for `change commit`. Where Git cannot sign, stw aborts the rebase (`signing-failed`): branch,
files and index return to their previous state.

Ctrl-C and a closed terminal also reach Git. If the signal stops Git, stw tries to abort the rebase,
reports the outcome and exits by the signal. A second Ctrl-C cannot interrupt the abort itself.
It can interrupt the checks that follow. If stw cannot finish restoring local edits, it keeps the private
pin. After the operation has ended, run `stw edits list` to find its full ref and
`stw edits restore REF --dry-run` to check for conflicting files. The printed command
`stw edits restore REF` returns both layers to the original checkout and keeps the ref.

A signal sent to stw alone, for example `SIGTERM`, lets Git finish. stw then rolls back an unfinished run
or reports success and exits by the signal. A conflict stays in progress, and `git rebase --continue` signs.

`stw change prepare` and `stw change land` refuse a Change with an own commit that has no trailer
(`missing-change-trailer`, next step `stw change save ID`) or one whose `Stw-Id` lines do not all name this Change
(`foreign-change-trailer`). A Change that the target already contains is not checked.

`stw change save` records a new base by itself (a base fact with `why`
`rebase` after a rebase that keeps the patches of every commit, `why` `rewrite`
when the save records a rewrite or an amend, for example after a rebase with
conflict resolution). For the second case the base is the parent of the lowest
commit in the first-parent line of the head that is the Change's. A commit is
not, when `main` or `master` (local or remote-tracking) has it, when another
local branch or remote-tracking ref has it and this worktree did not make it
(`develop`, a colleague's branch; a branch at a commit that the worktree's reflog
shows as its own work does not count), or when it has another Change's `Stw-Id`
line. What the record lists with this Change's line stays its own when the reflog
has expired, and a commit without a line that the record of a lower open Change
lists is that Change's. Commits that lie on such a branch are never counted as
the Change's and never stamped, by this rule and by the stamping of `save` in
general; `save` names them in the warning `commits-held-by-a-branch`. A commit
without a `Stw-Id` line counts as own and is stamped by the same save.

While the recorded base is an ancestor of the new head, it moves only onto new
ground: a commit that the previous head already had is not taken, so a plain
amend keeps the base, also one that `save --base` set deeper. A later rebase
onto a newer commit replaces that base too. The base also stays when the found
commit carries this Change's `Stw-Id`, and with no own commit or a merge or root
commit on the line. `save --base` always wins. A base that an earlier save left
behind is not corrected by saving the same head again or by a plain amend; name
it with `--base`.

The base also stays when moving it would take a commit out of the range that
may be work of this Change: one that `main`, `master` and `trunk` (local and
remote-tracking) lack and that carries this Change's `Stw-Id`, or, while the base
is on the head, any such commit that is not saved work of another open Change.
So a `git pull --rebase` of your own pushed branch onto a colleague's commit keeps
the base below your pushed commits. So does a rebase of one of your commits onto
a Change that is stacked on an earlier one of them. A commit without a `Stw-Id`,
for example on `develop`, keeps it too. The save then warns
`base-older-than-first-parent` with the base it did not take; use
`save --base` only if the commits below it are not part of the Change.

A base that stays and is no ancestor of the new head gives the warning
`base-off-the-head`. When the base stays on the head and the chain of own
commits is clear (the commits above the recorded base pair one to one, by patch
id or subject, with the top commits of the new head, none of them a merge), the
save warns if the parent of the lowest own commit is not the recorded base, for
example when the line below the own commits reaches a merge that no branch
holds: JSON `warnings[]`
with `code` `base-older-than-first-parent`, `base`, `suggested_base` and
`message`, and a text line `warning: ... stw change save ID --base REV`. The
exit code is unchanged and nothing is refused. With an added or dropped commit,
a merge or a base that is not an ancestor there is no such warning.
`save --base` gives none. REV must be a commit and an ancestor
of the worktree head. Every commit above it (merges aside) must carry this
Change's `Stw-Id`; otherwise the save is refused (`missing-rev`,
`base-not-ancestor`, `base-foreign-commit`, whose next step is a plain `stw change save`) and writes nothing. The option
does not change the head. For a stacked child, REV can be the head of the
parent Change.

A save that records a `rewrite` edge and leaves the base where it is writes a base fact for that base again (`why`
`rewrite`, in the same write as the edge), because readers do not assume the old base behind such an edge. It does so
only when the base is proven: it lies on the first-parent line of the head, and every commit above it has one parent,
carries this Change's `Stw-Id` (a commit that the save stamps counts), and none is on a default branch (`main`,
`master`, `init.defaultBranch`, the HEAD of a remote; local or remote-tracking), on what a Change was landed into, or on
another branch this worktree did not make. Otherwise, for example with a merge or another's commit above the base, no
base fact is written; `save --base REV` names the base and records it, also when it is the recorded one. A save without
`--base` that writes the recorded base again has the JSON field `recorded_base` and the text line `base SHA recorded
again`, with `--dry-run` too.

### Back to an earlier head

`git reset --hard` to a head that the Change already recorded (an earlier `new` of an edge) and then `stw change save` is refused
with `head-seen-before` (exit 2, nothing written; `next`: `stw change show ID`). `abandon` refuses the same way: closing would write the edge. `land` already refuses a worktree that is not at the work head (`worktree-not-at-work-head`); a checkout back to saved work that is the work head still lands. The alternative was an edge of its own kind for the way back; that edge would repeat a patch set in the
sequence of the Change, and the reviews, `supersedes` and the patch-set numbers of that head would need a second meaning. The refusal
changes none of them. Way on: `git reset --hard` to the recorded head of the Change (named in the message), then commit the new work
on top, or start a new Change from the earlier head. A first reset to the base of the Change is saved like any other new head; the second one is refused.

`stw change rebase` also refuses `head-seen-before` when its result repeats an earlier head, without moving the
worktree or recording another patch set. If replay leaves a new commit, the suggested rebase can be retried after the
committer timestamp changes; an explicit `--onto` is preserved. If all replayed work is already on the target and the
result is the target itself, waiting does not change it: the suggested `stw change show ID` inspects the Change instead.

### Fold into a Change: `stw change absorb`

`stw change absorb` puts the staged hunks into the commits that own the changed lines. In the worktree of a Change it
folds only into the commits of this Change; on your own branch without a Change see
[the plan and the fold](#stw-change-absorb-the-plan-and-the-fold).

```sh
git add -- path/to/file
stw change absorb
stw change absorb --apply --plan-sum "$sum"
stw change save
```

- The stack is the base of the Change (its record) up to the HEAD of the worktree, the first-parent chain, also the
  commits not saved yet. A remote-tracking branch or another local branch does not cut it, and there is no `--base`
  and no `--max-stack`: the border is the Change. A merge commit or a commit of another author ends the stack, as on a
  branch without a Change.
- A commit that is reachable only through a merge (its second parent) is not in the stack: a hunk of such a commit is
  `outside-change`, and a merge commit ends the stack.
- A hunk whose removed lines come from a commit outside the stack (the base, the target, any older commit) is not
  folded: the plan names it `outside-change` and skips it. It stays staged.
- The plan is the default (`--plan` is accepted), `--apply --plan-sum SUM` folds it, `--ambiguous-newest`, `--json` or
  `--human`.
- The fold writes `refs/stw/backup/<run>/1`, the op log and the detached HEAD of the worktree (reflog entry
  `absorb: ...`). It does not touch the index or the files. The way back is `stw undo` in the worktree (the output
  names the operation): HEAD moves, the staged hunks stay staged. It is refused once `stw change save` recorded the
  fold. See [the HEAD of a Change worktree](cleanup-and-recovery.md#the-head-of-a-change-worktree).
- `stw change save` is a separate step and is named in the output. Until it runs, the record keeps the old head and
  `stw change show` lists the new one as `unsaved_head`. The save reads the fold (reflog entry `absorb: ...`) as a
  rewrite that replaces the old head: the edge `old head -> new head` has `supersedes`, the old head stays a predecessor,
  and there is one work head, so `stw change land` sees no second tip. Several folds, and commits between them, before one
  save are followed through the reflog the same way. Commits made after the last save and folded into
  are replaced as well. Without the save the record is not changed and has no second tip either.
- A closed (landed or abandoned) Change is refused with `change-closed`; `--base` and `--max-stack` are a usage error.

A squash of the saved commits onto a target that moved on (`rebase -i`, `reset` and a new commit, or a checkout of the
target and `git merge --squash`) replaces the old head, also when the target changed the same files: the proof is that
the three-way merge of the saved commits onto a commit below the new head gives exactly its tree. A squash that leaves a
change out or adds one, or whose conflicts were settled in another way than the merge does, is not proved by this and is
judged by the other rules.

Save right after such a squash. When the target moved on and several commits are squashed with `git merge --squash`, and
the worktree goes to the target and back to the new commit before the first save, the proof is not reached: the old head
stays a second work head, `stw change save` warns, and `stw change land` refuses with `several-work-heads`. When the new
head holds all of the work, `stw change repair ID --discard-head OLD` drops the old head; it keeps a backup.

`stw change save` stores for each new head whether it replaces the old one (`supersedes`). A rewrite that the save
did not recognise at that time (for example a rebase with conflict resolution followed by commits) leaves the old head
as a second work head, and `stw change land` then refuses with `review-outdated` or `several-work-heads`. Later saves
do not judge an old edge again. `stw change repair [ID]` does: it judges every stored edge of an open Change with
the rules of `save` today (the base the edge had, the patch ids and the reflog of the worktree) and sets
`supersedes` from false to true where that proves the replacement. It takes no claim of a person, never turns an edge
the other way, adds no head and no commit, and an old head that is a real second tip stays one. `--dry-run` shows
each edge with its evidence and the work heads before and after; a second run reports `no edge changes`. A closed
Change is refused (`change-closed`, next: `stw change reopen`).

When a `stw change save` gives a head that does not replace the previous one and the previous head thereby becomes a
second work head (the case in which `land` later refuses), the save still goes through and prints a warning with the
previous head and `stw change repair ID`; JSON: `warnings[]` with `code` `previous-head-not-replaced`,
`previous_head` and `message`. The warning uses the same work-head rule as `land` and `repair`.

`stw review start`, `stw change prepare`, `stw change rebase`, `stw change restack`, `stw change land` and `stw change publish` run that save
first, so a rewrite made
outside stw (rebase, amend, cherry-pick) leaves no second work head and a review always binds to a saved head. They save
only a clean, detached worktree that is in no Git operation (rebase, merge, cherry-pick, revert, bisect) and whose head
moved by a commit, amend, rebase or rewrite; a checkout elsewhere is not saved. In every other state nothing is saved and
the command goes on as before; with `--dry-run` nothing is saved either.

An auto-save never leaves commits of the saved head out. When the worktree's head lacks one that is not there in a
rewritten form (amend, reword, squash, fixup, reorder and rebase keep them), for example after a checkout of the base or
a `reset` to an older commit, the command refuses with `commits-would-drop` and writes nothing; the message names the
commits. After a `reset`, a `squash` or a `fixup`, a commit counts as redone by hand when commits that the worktree made
since, of the same author, change its files again, whatever they write there; the commit of another author is not redone
that way. With `--dry-run`, `change rebase`, `land` and `publish` give the same refusal. Check out the saved head, or
leave them out on purpose with `stw change save`, which saves and lists them; when the worktree holds commits of its own,
the refusal names `stw change save` as `next`, since a checkout would leave those in the reflog only
(JSON: a warning `commits-dropped` with `commits`). The save is `stw change save` (backup ref, oplog, carry of a CLEAR over
a pure rebase). The result starts with one line, `auto-save: ID OLD -> NEW (kind)`; JSON: `auto_save` with `previous_head`,
`new_head`, `kind` and `carry`. An explicit integration destination is an early refusal in `change publish`: for an
open Change it is checked before auto-save, so the recorded head is unchanged. A command that refuses afterwards
leaves the save and reports it: the refusal has
`writes` `["local-ref", "file"]` and `auto_save` (the text refusal starts with the same line). `stw review check`, `stw review status`,
`stw status` and `stw change show` never save.

When that save refuses, `review start` refuses with its code and opens no request: a review is not opened on a head that
the save refused to replace. A worktree with changes or with a Git operation in progress is not saved (above), and there
`review start` opens on the saved head. When the worktree is then at a commit of the Change that is not saved, the
request warns (JSON: `warnings[]`): it names both heads and `stw change save` or, when that would leave commits out,
the checkout of the saved head. `land`, `prepare`, `rebase` and `publish` pass on
`commits-held-by-a-branch`, `actor-required` and every refusal after the save has
written something. For example, when stamping the commits moved the worktree
HEAD before the record update failed, the refusal names the new head and the
backup. For other refusals these commands continue and give their own answer.

### Reword a commit: `stw change rewrite reword`

```
stw change rewrite reword <COMMIT> -m TEXT [--plan] [--apply --plan-sum SUM] [--json] [-C PATH]
```

Gives one commit of an open Change a new message, an older one too, without an interactive rebase. The Change is the one
that the `Stw-Id` of the commit names, else that of the current worktree. Without `--apply` it prints the plan and writes
nothing: the old and the new message, the commits that get new ids (the commit and the ones above it), the trailers of
the old message that the new one drops, and the `plan_sum`. `--apply --plan-sum SUM` carries that plan out.

Only the holder of the Change rewords, and only in its worktree (`claimed-by-other`, `change-worktree-required`), as with
`undo` and `repair`.

`TEXT` is the whole message, read as `git stripspace` reads it (no blank lines at its start or end or twice in a row, no
white space at the end of a line; `#` lines stay); the `Stw-Id` trailer is added when it lacks. Files, authors and author dates stay, the committer is the one of the Git configuration, and the
index and the work tree are not touched, so staged and unstaged work stays. Apply copies HEAD to a backup ref, moves the
detached HEAD and saves the new head like `change save`. A CLEAR carries over it by the message-only proof of
[`review carry --msg-only`](review-and-watch.md), else the output says why not. `stw undo` in the worktree of the Change
takes the reword back and `stw redo` brings it again. Where Git signs (`commit.gpgsign`), the commits written again are
signed (also by `change absorb` and `restack`); else they carry no signature and the plan says how many lose one. The
carry ignores signatures. An interrupt (Ctrl-C) or a closed terminal (SIGHUP) while apply writes is ignored, so that
the reword is done as a whole. If a run was cut off after HEAD moved, `stw change save` finishes it.

Refused, with nothing written: `empty-message`, `nothing-to-reword`, `invalid-change-trailer` (a `Stw-Id` of another
Change), `commit-landed`, `commit-not-in-change` (not between the base and the head, or it or a commit above it has no `Stw-Id` of the Change), `change-has-merge` (a merge at or
above the commit), `unsaved-commits` (the worktree is not at the saved head: save first), `plan-sum-required`,
`plan-sum-mismatch`, `change-closed`.

## Close and reopen a Change

`stw change abandon` refuses uncommitted or untracked work (`uncommitted-work`). `abandon --discard` closes anyway:
changed, staged, untracked and ignored files move to the trash with the worktree, commits that were not saved are
recorded in the Change, and the output names the paths, the trash folder and the way back (`stw change reopen ID`).
The trash entry stays until `stw change purge --apply` deletes it (30 days after the closing, or beyond the size
limit). Only the owner of the work (the claim) uses `--discard`. The other refusals (an operation in progress, a lock, a process in the worktree) stay.

A Change with two work heads (`several-work-heads`) that are both real edits cannot land. `stw change repair ID
--discard-head SHA` drops the stray one; `--dry-run` names every commit that would be discarded. Only the owner of the
work (the claim) does it; `stw claim --steal ID` takes a Change over. The commits stay below `pred/` of the Change and
in a backup ref `refs/stw/backup/<run>/1`. The printed `git cherry-pick` uses the full discarded commit ID so it works even after
the backup ref expires, while Git still has the commits. When the
discarded head is the saved one, the saved head and the worktree move to the other head (the worktree must hold no
uncommitted tracked work and no ignored file that the other head tracks (`ignored-in-the-way`), and there must be just
two work heads). The other head becomes current again and keeps its patch set number. Review status marks the patch set as discarded.
Its number stays reserved and open findings remain on the current head. A CLEAR of the discarded head does not count for the current one.
The worktree must be at the saved head (`save` first). A recorded base that stays below the parent of the
first own commit is named in `warnings[]` (`base-older-than-first-parent`, with the `stw change save ID --base` command).
`stw change show` marks a discarded head in its predecessors (JSON `discarded`). With two work heads, `land --reviewed`
with `--expect-head` answers `review-outdated` and names this command as the next step, and `stw review check` answers
`several-work-heads`.

Run `stw change land ID` from the Change worktree or any subdirectory. The folder stays at the landed head,
including ignored files. Use `stw change reopen ID` to reopen it in place or `stw change start` for new work.
After leaving the folder, `stw tidy apply` can move it to the trash.
`stw change abandon` refuses from inside (`caller-in-worktree`). It moves the whole worktree, ignored
files included, to `<repo>/.worktrees/.trash/<id>-<UTC date>` (for example `.../.trash/W7RX2G077QV4-20261219T101500Z`)
with `git worktree move`; nothing is copied. The worktree stays registered with Git at its new path. `stw change
reopen ID` moves the newest entry of that id back to `.worktrees/<id>`, so build output and local files are there
again. A closed Change whose trash entry is gone (`trash-missing`) opens with `stw change reopen ID --fresh`: a clean
worktree at the recorded head, without ignored files. `stw change purge` empties the trash by age and size; see
[Closed Change worktrees: the trash](cleanup-and-recovery.md#closed-change-worktrees-the-trash).

## Reconcile the record: `stw change reconcile`

A Change that reached its target without `stw change land` (a `git merge --ff-only` in the work tree that has the
target, a GitHub merge seen in another clone) stays `open` in the record.

```sh
stw change reconcile [ID...] [--into REF] [--dry-run] [--json]
```

Without IDs it looks at every open Change. It looks only at the target of the Change: the local branch, then its
remote-tracking branch at `origin`. `--into` names one of the two; another branch is `target-differs`. A Change counts as landed when the target has its work by one of two proofs, each checked on its
own and both named in the output (`evidence`):

- `ancestor`: the saved head is an ancestor of the target tip.
- `stw-id+patch-id`: every commit of the Change (base to head) has a commit on the target with the same `Stw-Id`
  trailer and the same patch (a rebase merge rewrites the SHAs, not the patch). A Change with only some commits
  there is `partial` and stays open. A squash merge makes one new commit with another patch and no `Stw-Id` of the
  Change's commits, so such a Change stays open: close it with `stw change abandon` or `stw change land`.

The record is closed by the code of `land`, as `landed`, with the proof `kind: reconcile`, `via: reconcile`, the
target ref, the evidence and the target tip; the worktree stays in place and `stw change reopen` is the way back.
`--dry-run` lists what would be closed and writes nothing. Warnings leave the Change open: `unsaved-work` (commits
in the worktree that the record lacks; run `stw change save`), `uncommitted-work`, an unreadable target
(`missing-branch`, `target-missing`). An abandoned
Change is ignored. `stw sync` (a run, not a plan) does the same for the open Changes of each repository and prints
`reconciled N changes`; it sends nothing.

## Fill in the landed lists of old records: `stw change backfill-records`

```sh
stw change backfill-records [--into REF] [--apply [--plan-sum SUM]] [--json]
```

Records of changes that an older `stw` landed have no list of their commits on the target. Without `--apply` this
command shows what such a list would be and writes nothing. Each record gets `fill` with its commits and their `source`, or `skip`
with a reason. The target is the one the record names, else `--into`. The bases are tried from the newest to the oldest,
and the output names the one used (`base`, `earlier_base`). `plan_sum` names the lists.

- `trailer`: the commits of the target above a base of the record whose only `Stw-Id` line names the change. Commits of
  the work without a line are not listed then; `unlisted` names those that no other record has, `shared` those that
  other records have too.
- `content`, only when no commit of the target names the change: each commit of the record's own work is on the target
  itself, or has one commit there with the same patch, author and author time. All are found and no other change has
  one by line or record, else the record is skipped. Subjects are not compared. Commits that the record says HEAD only
  moved to are not its work. A fast-forward of the target in the worktree that no save saw by itself cannot be told from
  own work: `lineless_from_target` counts the commits without a line that a row takes from the target themselves, to be
  checked by hand. While a record cannot be read, nothing is found by content (`unreadable` names it).

Reasons: `has-list`, `not-landed`, `no-target` (the record names no target and `--into` is missing), `target-gone`,
`no-commit-names-it` (lines name the change, but none counts), `no-commits` (the record holds no work of its own),
`origin-unknown`, `other-record-unreadable`, `merge-or-empty`, `claimed-by-other`, `content-missing` (also a squash merge), `ambiguous-content` and
`unreadable-record`.

`--apply` writes the lists of the rows that say `fill` into their records, marked `why: derived` with the `source`; no
commit and no branch changes. What a row names beside its list (`unlisted`, `shared`) is not written, and skipped
records stay as they are. All records are written in one operation, all or none; `stw undo` in the same work tree takes
them back and `stw redo` puts them back. The old records stay held as long as the journal keeps the operation (30 days,
and never less than the newest 50 records). Read the plan first, above all the rows by `content`, and pass its
`plan_sum` as `--plan-sum` to write only that plan (`plan-changed` otherwise). Nothing is written while another command
changes one of the records (`change-busy`) or when a record moved after the plan (`moved-since`). One operation holds
only so many records; more are refused (`too-many-refs`).

## What a landing recorded

`stw change show ID` lists the landing review and checks. When `land` moves the target,
it records the selected CLEAR even without `--reviewed`. In `--json`, `data.change.landing.review.value`
gives the original `reviewer` and the patch set numbers in `chain`, from the direct vote through
each carry. A direct vote has one number. `none used` means the landing used no CLEAR
(`value: null`). `landing.checks.value` lists the commands and commits checked.
`none run` means the list is empty.

`not recorded` means the evidence is unknown (`state: unknown`, `reason: not-recorded`).
This applies to older records, reconciliation and a run that only closes work already on the
target, including a retry after the move succeeded and closing failed. If the review history
cannot be read or the carry chain cannot be traced, the review is unknown. A move still
records the checks that ran.

## Preview a Change landing

Use the full commit IDs of the reviewed work and the expected target, together
with the target's full ref name.

```sh
stw change land "$change" --into refs/heads/landing \
  --expect-head "$reviewed_sha" --expect-target "$target_sha" --dry-run --json
```

The preview lists `target_ref`, `moved_from`, `work_heads`, and the commits
under consideration. It writes no refs, objects, or worktree files and runs no
checks. If the work is already integrated, `would_move` is false and `proof` gives
the ancestor, patch-ID, or changed-path evidence against the exact target. Apply
will confirm the proof before closing the Change. A remote-tracking ref can
supply this proof.

If the work is already in the upstream of a local target that is behind that
upstream, an ordinary landing fast-forwards the target to the upstream tip and
closes the Change. Nothing is pushed. A diverged target, `--expect-target`, or
`--reviewed` prevents this fast-forward and reports `landed-upstream`.
The work was already integrated upstream, so this path does not run the
Change's checks. If the target moves during an ordinary landing, the operation
reads its new tip and tries at most three times. Further movement can lead to
a `target-moved` refusal; a rewrite of the target is refused immediately.

`--expect-target` requires `--expect-head` and a full `--into` ref name. Apply
refuses a stale target or work head, including when a check moves the target.
When a ref must move, `lease_apply_supported` requires a local target and a
fast-forward. An unchecked-out target is updated only if its old commit still
matches the expected target. A target that is checked out in exactly one
worktree (the owner's main checkout, or a linked one) is fast-forwarded there
with `git merge --ff-only`, under the same lease: the ref, the index and the
files move together, and the Change closes after it. Local changes in that
worktree stay as they are, even ` M` entries, unless the fast-forward touches
one of those paths: then the refusal is `target-worktree-dirty`, names the
paths and changes nothing, in the preview too. Ignored files that would be
overwritten also count. In the target checkout, move the listed paths aside or
save only those paths with `git --literal-pathspecs stash push --all -- <paths>`
before retrying. Replace `<paths>` with the listed paths. A merge, rebase, cherry-pick,
revert, bisect or sequencer state of the target is refused
(`target-in-operation`); a branch checked out in two worktrees is
`target-checked-out-twice`. The preview says `would fast-forward the
checked-out branch in <worktree>`. A run that died between the fast-forward and
the close is repeated with the same arguments: it finds the target past the
lease with the work in it and only closes. A rebase is never part of a leased
landing, and `--reviewed` still needs an unchecked-out target
(`target-checked-out`). After a manual `git merge --ff-only` in the checked-out
target, `land` without `--reviewed` closes the Change (check the review first
with `stw review check`); `--reviewed` then refuses with
`reviewed-land-target-has-head` and names that command. Git commands run independently of SourceSteward can
still race worktree checks or the later close.

## Local rebase proof: `stw prove` (new)

New behavior without a Go counterpart (AGENTS.md "Scripts first, then product": the owner accepts it live; recipe in the
scratch directory of the workspace). `stw prove ALT NEU [--base BASIS] [--old-parent REV] [--pr N|none] [--json] [--root PATH] [--repo NAME]`
(read-only, local, no pull request and no network). `ALT` is the old branch or head, `NEU` the new one: one revision each (a
branch name, a tag, a commit id; not a range). It proves that `NEU` is `ALT` moved by a rebase and nothing else. The first line
of the output is the verdict, `proved` or `not proved`; then one line per check with its state (`ok`, `failed`, `unknown`),
its reason and `via`; for `proved` the last line is the finished line
`Carried-over: from=<ALT head> to=<NEU head> patch-id=<40 hex> pr=<n|none>` (`--pr N`; default `none`).

| # | Check | Reason when not `ok` | via |
| --- | --- | --- | --- |
| 1 | `range-diff`: `git range-diff OLD_BASE..ALT NEW_BASE..NEU` shows `=` for every commit at the same position | `range-diff-not-equal`, `range-empty` | `git` |
| 2 | `commit-patches`: the patch-id of every commit is equal, old against new at the same position (`range-diff` shows only "Binary files differ" for a binary change, so it cannot tell two binary contents apart); asked only when checks 1, 3 and 4 held, else `not-run` | `commit-patch-differs` | `gix` |
| 3 | `patch-id`: equal patch-id of `BASE...HEAD`, old and new | `patch-id-differs`, `patch-id-empty` | `gix` |
| 4 | `merge-commits`: no merge commit in `NEW_BASE..NEU` | `merge-commits` | `gix` |
| 5 | `files`: the same set of changed paths (name-only, without rename detection, both sides the same way) | `files-differ` | `gix` |
| 6 | `identity`: author and committer of every new commit are `user.name <user.email>` of the Git configuration (read only; the email is compared without regard to case) | `identity-mismatch`, `identity-unknown` | `gix` |
| 7 | `trailers`: every `Co-Authored-By` line of an old commit is in the new commit at the same position | `trailer-missing` | `gix` |
| 8 | `session-links`: no session link in the text of a new commit (the rule of `lint pr`) | `session-link` | `gix` |

`--old-parent REV` (same name as in `restack plan` and the Go `restack plan`) is the old parent of `ALT`, the old base: for a child branch whose parent was rebased (`git rebase --onto NEWPARENT OLDPARENT ALT`: `--old-parent OLDPARENT --base NEWPARENT`). `REV` must be an ancestor of `ALT` (`old-parent-not-ancestor`) and not `ALT` itself (`old-range-empty`); the old range is then `REV..ALT` instead of `merge-base..ALT`. Without the option nothing changes; a failed range-diff then hints at both options.

Checks 1 to 4 are the machine of `stw review carry-over` (`carryover::check`: range-diff, per-commit patch-ids, cumulative patch-id, merge commits), not a second implementation. The old base is
the merge base of `ALT` and `NEU`. Without `--base` the new base is the same commit (a rewrite on the same base: amend, reword,
reorder, squash); with `--base BASIS` it is `BASIS`, the base `NEU` was rebased onto, which must be an ancestor of `NEU`
(`base-not-below-new`, with a hint to name the new parent with `--base` when `--old-parent` made the old base the new base too; `ends.base_source` is then `old-parent`). An empty old or new range is `range-empty` (git range-diff needs two non-empty ranges). Without `--base` for a rebase onto a new base the new range holds the commits of the new base, the range-diff
fails and a hint names `--base`. Problems before any check: `unknown-revision` (a revision that names nothing or no commit),
`old-parent-not-ancestor`, `old-range-empty`, `range-empty`, `no-merge-base`, `same-commit` (`ALT` and `NEU` are one commit: nothing to prove, a deviation from the Go carry-over, which
accepts identical heads), `base-not-below-new`; the verdict is `not proved` and the checks do not run. Merge commits of the old range are left out of the pairing (range-diff and the per-commit patch-ids leave them out too); a linearized `NEU` can be proved, and the trailer line says how many were left out. A step that could not run is `unknown`
and the verdict is `not proved`; there is never a line then. `identity-unknown`: no `user.name` and `user.email` in the Git
configuration; stw never sets them. The identity check is as strict as `lint pr`: a rebased commit of another author is not proved.
Git boundary: only `range-diff` runs through the installed git (`Op::RangeDiff`, Git 2.41+, `via: git`; gix has no range-diff);
revisions, merge base, commit walk, trees, patch-id (`src/patch_id.rs`), identity and trailers are read in process. Commit
subjects, names and paths from the repository are untrusted: text and JSON carry them escaped (`escape_untrusted`).
The repository is the one of the current directory, which must belong to the workspace (`--root`, else the repository or
superproject of the current directory, else `$STW_ROOT`; the root and its checked-out submodules that `list_repos` accepts, never a
path that `.gitmodules` names outside the root), or `--repo NAME`; without a repository around the current directory the workspace must
have exactly one. Exit 0 `proved`, 1 `not proved` (result printed), 2 usage.
JSON (schema 2): `schema_version`, `command: "prove"`, `verdict`, `proved`, `pr` (number or `"none"`), `request{old,new,base,old_parent}`,
`ends{old_head,new_head,old_base,new_base,base_source,old_base_source}` (`old_base_source`: `merge-base` or `flag`; `base_source`: `merge-base`, `flag` or `old-parent`; null when the revisions did not
resolve), `input[]` and `checks[]` (each `{id,state,via,reasons[],detail,items[]}`), `reasons[]` (all reasons that apply),
`hint` (the `--base` hint or null) and `line` (the `Carried-over:` line for `proved`, else null).

## `stw change absorb`: the plan and the fold

**Purpose.** After review feedback or a late fix, the staged hunks belong back into the commits that introduced the lines.
`stw change absorb` computes the PLAN of that: for every staged hunk the commit that owns it (or why none does), the `fixup!`
commits that would fold the hunks in (one per target commit, hunks named) and how many commits would get new SHAs. It folds
nothing: no add, commit, rebase, ref, file, object or index refresh, no network, no hook, no editor. `--apply --plan-sum SUM`
folds that plan: the checksum is recomputed and a mismatch writes nothing (exit 2, `plan-sum-mismatch`). A match rewrites the commits in memory. Before the branch ref moves, the new tip tree must equal the
old HEAD tree plus exactly the absorbed hunks, and the index must already be the index of that tree
(absorbed paths no longer staged, every other staged path still staged). Apply does not write the
work tree, so an unstaged edit stays byte for byte. Then HEAD is copied to `refs/stw/backup/<run>/1`
and that update is appended to the op log, and the branch ref moves. The output names
`stw undo <id>` (the operation of the journal). `--apply` without `--plan-sum` is
`plan-sum-required` (exit 2), not an unknown flag. New behavior without a Go counterpart; the specification, the 64 counter-proofs
of the Python spike and the comparison with git-absorb are in `spikes/stw/absorb/README.md` (continuation of Spec 018,
"Fix up"); decisions D-20261119-07 to D-20261119-11 and D-20261119-12 to D-20261119-20 (`dayboard/DECISIONS.md`): git-absorb is parked (-12); the later apply is native in Rust, fixups written with gix, rewrite by `git rebase --autosquash` with `GIT_SEQUENCE_EDITOR=true`, an op log snapshot first, git-absorb is never called, the BSD-3 notice stays (-13); no flag is the read-only plan, writing only with `--apply` and the plan checksum (Q1, -14); nothing staged is exit 2 `nothing-staged` (Q2, -15); an ambiguous hunk is skipped, `--ambiguous-newest` takes the newest (Q4, -16); one fixup per target commit (Q8, -17); a partial clone with missing objects is `partial-clone-unsupported`, no lazy fetch (Q11, -18); Q3, Q5, Q6, Q7, Q9, Q10, Q12 and Q13 follow the recommendations of the spike README (-19); order: live acceptance of the spike first, this read-only port in parallel, the apply only after the owner accepted the spike and the answers (-20).

**Where it works.** In the detached worktree of an open Change (see "Fold into a Change" above), and on your own branch
without a Change. On a branch it refuses the default branches with `default-branch` (`main`, `master`,
`init.defaultBranch` and for every remote the branch its `HEAD` names; a remote without `HEAD` adds no name; case
ignored, also through a symbolic alias), a branch that a Change was landed into with `landing-target`, a merge, rebase, cherry-pick, revert or
bisect with `operation-in-progress`, and a detached HEAD with `detached-head`. With `--base` too, nothing is a target
that a local default branch, a landing target, a landed head or the target commit of a landing proof reaches; a record
that cannot be read refuses the command. A landing by an older `stw` names no target branch in its record: its commits
stay out, the branch itself is not refused. The top-level `stw absorb`
was removed: it exits 2 with `command-removed`, names `stw change absorb` and changes nothing.

```
stw change absorb [--plan] [--apply --plan-sum SUM] [--base REV] [--max-stack N] [--ambiguous-newest] [--human | --json] [-C PATH] [--root PATH] [--repo NAME]
```

| Flag | Meaning |
| --- | --- |
| (none), `--plan`, `--human` | the plan as text, one line per fact (the default); `--plan` is accepted next to `--apply` |
| `--apply --plan-sum SUM` | fold the plan whose `plan_sum` is SUM. A mismatch writes nothing. The output names the backup ref and `stw undo` |
| `--json` | the plan as one JSON document (not with `--human`) |
| `--base REV` | branch without a Change only: the stack is `REV..HEAD`; REV must be an ancestor of HEAD; the stack limit does not apply |
| `--max-stack N` | branch without a Change only: at most N commits in the stack, default 10 (the default of git-absorb; its `absorb.maxStack` is not read) |
| `--ambiguous-newest` | a hunk whose lines come from several commits goes to the newest of them (the behavior of git-absorb) instead of being skipped as `ambiguous` |
| `-C PATH`, `--root PATH`, `--repo NAME` | as for the other `change` commands and `prove` and `restack plan`: the repository is the one of the current directory unless `--repo` names another of the workspace |

There is no `--offline`: nothing leaves the machine. Git only; `jj` and GitButler checkouts are refused.

**The method** is that of git-absorb 0.9.0. The stack is the first-parent chain of HEAD that no remote-tracking branch
contains (and, without `--base`, no other local branch), cut at the first merge commit, the first commit whose author is not the
`user.name`/`user.email` of the Git configuration, or the limit. Staged changes only (the index against HEAD; the work tree is
never read) and only modified text files: added, deleted, renamed (a delete plus an add, rename detection is off), type-changed,
submodule, symbolic link, binary and mode-only changes are listed under `files_skipped`. Each hunk (a zero-context Myers diff
without the indent heuristic) is moved before the changes of the stack commits, newest first; the target is the newest commit
whose changes do not commute with it (`basis`: `overlaps-lines`, or `file-added` when that commit created the file). The removed
lines are blamed in HEAD (`origins`: evidence, not the decision). A hunk that cannot be placed is `skipped` with a `reason`:
`no-candidate` (commutes with every stack commit and its removed lines, if any, come from the stack; pure insertions land
here), `ambiguous` (the removed lines come from two or more commits; the target that would be chosen stays named),
`conflict` (the removed lines are not where the commuted hunk says in the target's blob), `outside-range` (the lines come from a commit beyond
the stack), `published` (from a commit a remote-tracking branch contains), `foreign` (from a commit by another author;
priority published, foreign, outside-range).

**Output** (`schema_version` 4, the envelope of the `change` commands; keys are added, never renamed). Keys in this order,
all always present: `schema_version`, `command` (`change absorb`), `outcome`, `writes`, `operation`, `undo`, `next`,
`mode` (`plan`), `head`, `branch`, `index_digest` (SHA-256 of `git ls-files -s -z`), `base` (as given or
null), `max_stack`, `stack` (`sha`, `subject`, newest first), `stack_end` (`root`, `merge`, `foreign`, `limit`, `base`,
`published`, `branch`), `hunks` (`id` `h1`.., `path`, `old` and `new` `{start, count}` as in `@@ -a,b +c,d @@`, `assignment`
`absorbed`|`skipped`, `target` `{sha, subject}`|null, `basis`, `reason`, `origins` `[{sha, subject, lines}]`), `files_skipped`
(`path`, `reason`: `added`, `deleted`, `typechange`, `submodule`, `symlink`, `binary`, `mode-only`, `other`), `fixups` (`target`,
`subject` `fixup! <subject>` or `fixup! <full SHA>` when the subject is not unique in the stack, `hunks`), `rewrite` (`count`,
`commits`: the old SHAs of the target commits and all their descendants, oldest first; `ref`; `new_shas`: null, the successors
are unknown before the fold), `summary`, `effects` (`writes: []`, `index_refresh`, `network`, `hooks`, `prompts`: all empty or
false), `plan_sum`. In the worktree of a Change the plan also has `change`. `plan_sum` is the SHA-256 over the whole plan (ref, index digest, hunks with assignment and reason,
fixups, rewrite), the options and the paths unmasked, as sorted-key compact JSON with ASCII escapes (the encoding of the spike,
`absorb::canonical_json`); a fold would recompute the plan and refuse on another checksum. The unmasked paths add nothing a
changed path does not already change in the document (the index digest covers them); they are in the sum as specified. Paths,
subjects and the branch name are masked in text and JSON: control, bidi and zero-width characters, line and paragraph
separators and every byte of an invalid UTF-8 sequence become `?`. The text lists the same facts (`absorb plan (read-only): head
.. on .. , stack n commit(s), ends at ..`, `h1 path -3,1 +3,2 -> sha7 subject (basis)` or `.. skipped: reason`, `file path
skipped: reason`, `fixup! subject <- h1, h3`, `rewrite: n commit(s) get new SHAs (oldest sha7); nothing was written`), then,
when a hunk can be folded, the `next` command with the checksum. The same state gives the same bytes (no time, no random, `LC_ALL=C` for blame).

**Exit codes and error codes.** 0: a plan was produced, also when every hunk is skipped. 1: a required read or a started operation failed. 2: a usage error or refusal before writing, including `plan-sum-required` without `--plan-sum`. Errors name a typed code on stderr; `--json` returns `outcome` and `error` with `code`, `message` and `next`. See the common [exit code table](status-and-sync.md#exit-codes).

| Code | Meaning |
| --- | --- |
| `nothing-staged` | the index equals HEAD (git-absorb exits 0 here) |
| `unmerged-index` | the index has unmerged paths |
| `sparse-index-unsupported` | the index has sparse directory entries; expand the index before planning |
| `not-owned` | HEAD itself is by another author |
| `published` | HEAD itself is contained in a remote-tracking branch |
| `default-branch`, `landing-target`, `change-closed` | HEAD is on a default branch; on a branch that Changes land in; the worktree belongs to a closed Change |
| `operation-in-progress` | a merge, rebase, cherry-pick, revert or bisect is under way |
| `apply-failed` | replaying a later commit onto the folded one conflicts; the branch is not moved |
| `no-commits`, `detached-head`, `no-identity`, `bad-base` | no commit yet; HEAD on no branch; `user.name` or `user.email` unset; `--base` is no commit or no ancestor of HEAD |
| `environment-override` | `GIT_DIR`, `GIT_WORK_TREE`, `GIT_INDEX_FILE`, `GIT_COMMON_DIR` or `GIT_OBJECT_DIRECTORY` is set and not empty |
| `unsupported-backend`, `ambiguous-backend`, `invalid-metadata` | a `.jj` directory (in the working directory or above it up to the repository root) or GitButler metadata (`.git/gitbutler`, `refs/gitbutler/*`, `refs/heads/gitbutler/workspace`); both; a `.jj` that is no directory. Detected first; no fallback to Git writes |
| `partial-clone-unsupported` | the repository is a partial clone (`remote.*.promisor` or `extensions.partialclone`) and a read failed: objects are missing; nothing is fetched, ever |
| `blame-failed` | `git blame` of the removed lines failed (no git, too old, an error) or the path is not UTF-8 text: no plan without that evidence, never an empty `origins` |
| `git-failed` | any other unreadable object, ref or index |

**Git boundary and safety.** Everything is read through gix; the one `git` call is `git blame --porcelain --no-textconv
--ignore-revs-file= -L a,b <sha> -- <path>` (`Op::BlameLines`, `--literal-pathspecs`, `GIT_NO_LAZY_FETCH=1`, `GIT_OPTIONAL_LOCKS=0`,
no hook, no pager, floor git 2.46), once per hunk with removed lines. gix itself runs `git config -lz --show-origin ...` once to
find the system configuration of the installation, and the runner `git --version`; both read-only. A refusal at backend
detection runs no blame. External diff, textconv, hooks, the repository's diff settings and the work tree do not reach the plan
(tests). The repository tree and the index file are byte-equal before and after, also with a stale stat cache.

**Limits, named.** Only the first-parent chain; a hunk is checked against the stack commits' blobs, not replayed (the fold is
not built). The attributes `-diff`, `binary` and textconv are not consulted (a file git would show as "Binary files differ"
because of an attribute is planned as text; NUL in the first 8000 bytes still means binary, as in git). Commit messages are
read as stored (`i18n.commitEncoding` is not applied, no mailmap), the subject is the first paragraph on one line (`%s`). A
remote-tracking ref that is no commit is ignored (`git log --remotes` would fail). A repository with `skip-worktree` or
intent-to-add entries, linked work trees and bare repositories are not specially treated. A path that is not UTF-8 text has no
blame: a hunk that removes lines there is `blame-failed`; pure insertions there are planned. The set of commits a remote-tracking
ref contains is computed in full for every plan (cost grows with the history).

**Deviations**, one by one. From git-absorb 0.9.0 (inherited from the spike): (1) a hunk whose removed lines come from several
commits is skipped as `ambiguous`, `--ambiguous-newest` restores git-absorb (the worst silent error is half a hunk in one commit);
(2) a modified symlink is skipped, git-absorb treats it as text; (3) nothing staged is exit 2 `nothing-staged`, git-absorb exits 0;
(4) commits a remote-tracking branch contains are never targets (`published`), git-absorb does not read them; (5) `absorb.maxStack`
and `--no-limit` are not read; (6) per hunk reasons instead of one warning; (7) one fixup per target commit in the plan, git-absorb
one per hunk unless `oneFixupPerCommit`; (8) the diff is gix's Myers without indent heuristic, git-absorb uses libgit2: no
disagreement in 237 + 28 + 1 comparisons, unproven in general. From the Python spike: (9) reads run in process; `git` is only
`blame` (the spike ran plumbing: `rev-parse`, `log`, `diff-index`, `diff-tree`, `cat-file`, ...); (10) `--repo` is a workspace
repository name and `--root` is the workspace, as in the other stw commands (the spike took a path); (11) JSON is one compact line
(the spike printed `", "` and `": "` separators; the documents are equal after parsing, key order and `plan_sum` included);
(12) `--human` is the text; (13) the search for `.jj` starts in the current directory (the spike: the `--repo` path); (14) a branch
is excluded from the other local branches by its exact name (the spike passed it to `git log --exclude=` as a pattern; ref names
cannot hold glob characters, so no difference is observable); (15) `base` in the document is masked like the other text (the
checksum has it unmasked); (16) a path that is not UTF-8 text has no blame, see above (the spike handled it); (17) attributes
(`-diff`) are not consulted, see above (the spike let git decide); (18) the output of one `git blame` is bound by the runner (1 MiB per stream): a hunk that removes about 15,000 lines or more gets `blame-failed` (the spike has no bound and plans it); (19) a file whose only staged change is the mode and that is binary is `binary` here, the spike says `mode-only`; (20) a sparse index is refused with `sparse-index-unsupported`; the spike did not handle sparse directory entries.
(21) the 0.9.0 comparison in review `613a27e` recorded an abort on a type change inside the stack (`old path already occupied`);
 the spike returned a plan. The historical comparison is an observation.

**License.** The commutation test (`src/absorb_commute.rs`) and the stack and target rules (`src/absorb.rs`) are a translation of
git-absorb 0.9.0 (BSD 3-Clause, Copyright (c) 2018, Stephen Jung) through the accepted spike. Both files carry
`SPDX-License-Identifier: EUPL-1.2 AND BSD-3-Clause`; the license text is `LICENSE-git-absorb-BSD-3` in this directory and must stay
with every redistribution, in source and in binary form (documentation or other materials). The test files `tests/it/absorb_*.rs`
carry the same line where they take cases from the spike.

**Cost.** Worst case of the spike README (a synthetic history of 2450 commits, a 3000-line file whose lines 0 to 999 every commit
changed, a staged insertion at line 2000 with no candidate, `--base` the root: all 2449 commit diffs are read): the spike 10.0 to
10.4 s (one `git diff-tree` per commit); this port, debug build (the one `cargo test` runs), `--base <root>`: 6.24 to 6.30 s,
27 MB peak (3 runs, this host, aarch64); the plan document is equal to the spike's (checksum included). Release build (`opt-level 3`, `lto` switched off for the measurement, as the profile of `Cargo.toml` says thin): 0.49 to 0.62 s, 16 MB
(3 runs, same host and history; the git-absorb figure of the spike README is 0.64 to 0.73 s). A stack of 10 (the default) reads ten commit diffs. The work is the Myers diff of each commit's version of the file; the
set of commits of the remote-tracking branches is the other cost, in a repository of 1462 commits it does not show.

**Tests and counter-proofs.** `tests/it/absorb_*.rs` (115 tests: units, the 91 cases of the spike as CLI tests on throwaway
repositories, the read-only proofs), `tests/it/reviews/sha256.rs` (4), `tests/it/git_operations/git_runner_blame.rs` (5); each test commit was red against the stub
before the implementation followed. The oracle `tests/it/absorption/absorb_oracle.rs` compares the plan with the output of the spike on 27
named scenarios and 60 pseudo-random repositories, in the default mode, with `--ambiguous-newest` and with `--max-stack 3`
(237 documents equal, key order and `plan_sum` included; skipped, with a message, when `python3` or the spike is missing);
a second comparison on 14 commits of a clone of this workspace (28 staged changes, the Rust plan against the spike): 28 equal.
git-absorb itself is not installed on this host; the comparison with it is the one in `spikes/stw/absorb/README.md` (162 of 163).
Mutations `AB1` to `AB99` in `tests/mutation/mutate.sh`: 99 of 99 killed at their named test (the first run left five alive: `AB34` was an equivalent mutant and is now the limit that hides the commit proving the limit was hit, `AB64` was equivalent because the git directory is the common directory in an ordinary repository and now removes both lookups, `AB70` and `AB71` named a test that does not reach the added side of a replacement, `AB80` named the oracle test, which cannot run in the mutation copy because the spike is not there, so the subject has its own test). The oracle test is therefore not part of any kill.

**UNKNOWN (not checked).** git older than 2.47.3 (2.46 is a claim from the release notes); macOS; the `extensions.partialclone`
key alone (no test; the promisor key is tested); a type change of a file inside a stack commit; the `conflict` reason from a real
history (it needs a hunk the commutation test places and the blob check refuses: not constructed, tested as a verdict
and as `lines_match` only; a mutation that always says consistent is not killed); an installed jj or GitButler (markers only);
linked work trees and bare repositories. Sparse indexes are refused before the plan is constructed. `GIT_DIR` and the other overrides in a caller's environment are
refused, not served; a very large diff is read in full by gix (the output of `blame` is bound, deviation 18); the comparison with
git-absorb versions other than 0.9.0.

**Observation.** After the watch port landed there are two SHA-256 implementations in the crate: `src/sha256.rs` (the checksum of this plan) and `watch::statedir::sha256`. They are not merged here (ledger).

## Stack preview: `stw restack plan` (M1/M2: port plus new)

`stw restack plan [BRANCH...] [--onto BASIS] [--old-parent REV] [--json] [--root PATH] [--repo NAME]` (read-only: no ref, no file,
no object on disk, no network, no `git` process; a test compares the whole directory including `.git` before and after). It says
before a rebase of a stack which level goes through cleanly, where a conflict arises (the files) and which level only inherits it.
Two parts:

* **Port** (single branch): the prediction of the hidden Go `restack plan --branch --old-parent --new-parent`, here
  `stw restack plan BRANCH --old-parent REV --onto BASIS`: the commits of `REV..BRANCH` are replayed in memory onto `BASIS` (the M1
  engine, `src/replay.rs`, gix `merge_trees`); predicted conflicts with the paths and kinds, commits that become empty, a merge or root commit refused,
  an old parent that is no ancestor refused, unrelated histories refused. Go cases: `go_*` in `tests/it/git_operations/restack_plan.rs`.
* **New** (no Go counterpart; owner go, live acceptance open): the whole stack. `A B C` are local branches, bottom to top, each sits on
  the one before (`not-stacked` otherwise); level n is replayed onto the new tip of level n-1. **Without a branch the chain is derived
  from the local branches** (owner decision "explicit plus auto-detection"): it starts at the checked-out branch and goes down; the
  branches whose tip is already part of the base are no levels; below each branch the nearest local branch is the next level. Anything
  ambiguous is refused, never guessed, and the explicit spelling is suggested (`instead: stw restack plan b b2 --onto main`):
  two names at one commit, a fork (two candidates, none below the other), a detached `HEAD` (`detached-head`), the checked-out branch
  already in the base (`nothing-to-restack`), no common history with the base (`no-merge-base`). Branches above the starting branch
  are not in the plan; a note names them. The local default branch (`main`, from `origin/HEAD`) is never a level, also when it is ahead of `origin/main` (a note says so);
  checked out, it is refused (`default-branch`).

`--onto` is the new base (any revision); default: the default branch of the repository (`origin/HEAD`, else `origin/main`,
`origin/master`), else a usage error. The old base of the bottom level is `--old-parent` or the merge base of the bottom branch and the base;
the old base of the next level is the old tip of the one below.

Output: the first line is the verdict, `plan: clean` or `plan: conflicts at A (files x, y)` (also `plan: refused at B (...)`,
`plan: unknown at B (...)`, `plan: refused (code: ...)` for an input that stops before any level), then per level the branch, the old
and new base, the number of commits and the state:

| state | meaning |
| --- | --- |
| `clean` | every commit replays without conflict (commits that become empty are dropped, as `git rebase` does) |
| `conflict` | a commit conflicts; the files and kinds are listed; the replay stops there |
| `inherited-conflict` | a level below has a conflict; this level depends on how it is resolved and is not computed (a deviation from the spike, which went on with conflict-marker commits) |
| `already-upstream` | every commit is empty after the replay and its patch-id is in the base: `git rebase` drops them |
| `became-empty` | every commit is empty after the replay, the base has the change in another form |
| `refused` | a merge or root commit in the level |
| `unknown` | the result would be clean but the replay is not safe here (below), or a bound (500 commits) was reached |
| `not-computed` | above a level that is `refused` or `unknown` |

A refusal before any level (no levels computed) prints no level count.
Exit 0 for `plan: clean` (the states `clean`, `already-upstream`, `became-empty` only), 1 for conflicts, refused or unknown (the plan is
printed), 2 usage (also: no `--onto` and no default branch, a branch that does not exist). JSON (schema 2, `command: "restack-plan"`):
`read_only`, `plan` (the first line), `verdict` (`clean`, `conflicts`, `refused`, `unknown`), `source` (`explicit`, `auto-detected`),
`onto{rev,commit}`, `levels[]` (`branch`, `tip`, `old_base`, `new_base` or null, `commits`, `state`, `reasons[]`, `files[]`,
`conflicts[{commit,path,kind}]`, `dropped`, `steps[{commit,status,subject}]`), `summary{levels,clean,conflict,inherited_conflict,became_empty,already_upstream,refused,unknown,not_computed}`,
`refusal{code,message,suggestion}` or null and `notes[]`. Branch names, paths, subjects and reasons come from the repository and are
escaped (`escape_untrusted`) in text and JSON.

**Limits of the replay, and the difference to a real `git rebase`.** The plan is a prediction by an in-memory approximation (M1,
header of `src/replay.rs`), tested against `git rebase` as the oracle in disposable repositories (`tests/it/git_operations/restack_plan.rs`: the plan says
clean exactly when `git rebase` succeeds, and a predicted conflict names the files git leaves unmerged). It is not a run of `git rebase`:
* Directory renames: gix has none; the engine reports a conflict where git renames a directory silently or conflicts (conservative:
  it may say conflict where git succeeds, never clean where git conflicts, in the cases tested).
* Rename detection and diff algorithm are pinned (`merge.renames=true`, `merge.renameLimit=7000`, myers). 7000 is the default of git for a merge (documented, and measured
  with `git merge-tree` on 1050 inexactly renamed files: git pairs them, a limit of 1000 does not); gix counts like git (sources times destinations
  above the limit squared skips the inexact pairing). A repository configuration with another `merge.renames`, `diff.renames`,
  `merge.renameLimit`, `diff.renameLimit` (any value but 7000) or `diff.algorithm` makes a level that would be clean `unknown`.
* Binary files: both sides changed is a conflict, as in git; no binary merge driver runs.
* Submodules: a level with a commit that changes a gitlink is `unknown` unless it conflicts.
* Merge drivers and attributes: no driver runs. A `merge` attribute, the built-in macro `binary` (it sets `-merge`; git stops with "Cannot merge binary files") or a macro definition (`[attr]name ...`, reported where it is defined, used or not) that sets either, in any `.gitattributes` of the new base, of a branch tip or added or changed by a commit of the
  replayed range, or in `info/attributes` of the common git directory (also seen from a linked worktree), makes a level that would be clean `unknown`; an attribute counts only when its pattern matches a path that both sides of the replay can touch, a macro definition always does. Attribute files of the user (`core.attributesFile`) and of the work tree
  that are not committed are not read.
* rerere is unknown to the plan: a conflict that `rerere` could resolve is still reported as a conflict.
* `git rebase` drops a commit whose patch-id is in the base (`--cherry-pick`); the engine drops a commit only when its merge leaves the
  base unchanged. A patch that the base made and later reverted comes through here and is skipped by git.
* Not looked at: a dirty work tree or a running operation (git refuses a rebase there), hooks, `rebase.*` and `pull.rebase` settings,
  line-ending conversion (`merge.renormalize`, `core.autocrlf`), sparse checkout, a branch checked out in another worktree.
The plan never says `clean` when one of the listed uncertainties applies and the result would be clean (`unknown` with the reason).

**Deviations from the Go `restack plan`** (the Go command is hidden until its conformance evidence exists), one by one: (1) visible,
with the form `BRANCH... --onto BASIS [--old-parent REV]`; branches are short names of local branches (Go: fully qualified `refs/heads/...`),
`--onto` is any revision (Go: 40-hex id or qualified ref), the old parent is optional (default: the merge base); (2) not ported: the
range pairing (needs `git range-diff`; this command runs no git), the cherry classification of the parent's commits, the own-diff
equality, the identities (`--identity`) and the outcome table (`evidence-clean`), the overlap risk, the affected refs, worktrees and
hooks, the lease-push and resync texts (stw prints no commands), `--expect-head`, `--remote`, the `PATH` argument (here `--root`/`--repo`), the
attribute and repository hazard refusals (replaced by `unknown`), the refusal of a dirty target, an operation in progress and a bare
repository, the jj and GitButler refusal (decision 8), the exit status 3 (incomplete) and the result byte bound; (3) the replay is the
gix engine, not `git merge-tree`: the kinds agree with git, the paths of `rename/rename`, `rename/delete`, `file/directory` and
`directory-rename` differ (header of `src/replay.rs`); (4) exit codes: 0 only for `plan: clean` (Go: 0 for every complete plan); (5) own output and JSON layout (Go: its own schema).

## Prepare a review handoff

Use `stw worktree commit-plan --source index|worktree PATH... --json`
to preview which version of each selected file enters the commit. Save the
JSON outside the worktree and apply it with
`stw worktree commit-apply PLAN --message MESSAGE --json`. Use
`--repo PATH` when running outside the worktree. Apply rechecks the branch,
index, and selected contents, keeps unrelated staged changes, and leaves
worktree bytes alone. It handles existing regular files. The worktree source
commits raw file bytes using the index mode, without applying Git's content
filters. The ref and index
are separate updates with guarded rollback on an index publication error.
An interruption between the updates can leave the new ref with the old
index. Inspect the branch and index before retrying after such an interruption.

### Hunks from the work tree

`stw worktree commit-plan --list-hunks --source worktree` lists the work tree
against HEAD as one JSON document (`command` is `hunk-select list`). Optional
paths limit that list. `--source index` is refused: hunk selection reads the
work tree. Repeat `--hunk ID` to bind a plan to the branch tip, the work-tree
blob, the index entry and the HEAD blob. `--hunk` together with paths is
refused (`hunk-and-paths`). Apply that plan with the existing
`stw worktree commit-apply PLAN --message MESSAGE`. The apply builds the
commit in a temporary index, moves the branch by compare-and-swap, and updates
the real index only for the selected paths. The plan's `plan_sum` is required
(`plan-sum-required`). A hunk whose text does not match the 8 hex digits in its
id is refused (`hunk-id-mismatch`). A stale plan is refused and leaves
the branch, the index and the work tree unchanged (`stale-branch`,
`stale-worktree`, `stale-index`, and the other reasons named in the JSON).
A symbolic link is refused (`symlink`) and its target is not read. Git-quoted
UTF-8 paths, including non-ASCII names, are decoded from the `diff --git` header
for a mode change and from `rename from` and `rename to` for a pure rename.
Mode changes use `old mode` and `new mode`. The compact summary form
(`d/{a => b}`) is not parsed, so a name that contains ` => ` keeps its path.
A rename with a mode change is one entry that carries both. A path that is
not UTF-8 is refused (`non-utf8-path`). A path that contains a tab is refused
(`tab-in-path`). Hunk text that is not UTF-8 is refused at
list time (`non-utf8-text`), so a plan never stores a lossy copy. An empty
untracked file is committed with no hunk body. A file that ends in a lone CR
keeps that byte. An untracked executable is committed as mode 100755. A path
recorded with `git add -N` is refused (`intent-to-add`). Apply runs no hooks
and writes no backup ref and no oplog entry. The branch reflog line is
`stw: worktree commit-apply`. A missing `plan_sum`, or one that is not a
string, is refused with `plan_sum is missing or not a string`.

Worked example, in a disposable repository. `ID1` and `ID2` are the first and
the third hunk of `f.txt` from the `--list-hunks` command in the example below (the edits of `L02` and `L08`):

```text
git init -b main
git commit --allow-empty -m base
printf 'L01\nL02\nL03\nL04\nL05\nL06\nL07\nL08\nL09\n' > f.txt
git add f.txt && git commit -m 'add f'
printf 'L01\nA02\nL03\nL04\nA05\nL06\nL07\nA08\nL09\n' > f.txt
printf 'staged\n' > staged.txt
git add staged.txt
printf 'keep\n' > keep.txt
git add keep.txt && git commit -m keep -- keep.txt
printf 'keep\nedited\n' > keep.txt
stw worktree commit-plan --list-hunks --source worktree --json
stw worktree commit-plan --source worktree --hunk ID1 --hunk ID2 --json > /tmp/hs-plan.json
printf 'p\n' > parallel.txt && git add parallel.txt
stw worktree commit-apply /tmp/hs-plan.json --message 'two hunks' --json
```

`git commit -m keep -- keep.txt` commits only `keep.txt`. Without the path,
the staged `staged.txt` would be committed as well. After apply, `f.txt` and
`keep.txt` bytes are unchanged, `staged.txt` and `parallel.txt` stay staged,
and the selected hunks are not a staged reversal against the new HEAD. The
unselected edit of `f.txt` remains in the work tree.

Use `stw restack conflict-report --repo REPO --store DIR --onto REV BRANCH...`
to save a conflicting restack plan and its available blob versions. The
store must be outside the source repository. A second agent can run
`stw restack show-conflict --repo REPO --store DIR ID` to get the versioned
JSON, including the conflict and any blocked descendants. Exit 1 signals
that a pinned revision moved. The original versions remain available for
diagnosis.

## Checkout-free comparison

`stw inspect github OWNER/REPO PR` reads a published pull request from GitHub
without opening a local repository. `stw inspect git REPO BASE HEAD` resolves
local commits and compares their trees from the merge base. The local command
uses Git objects and needs neither GitHub credentials nor a checkout of either
revision. Both modes return one JSON document with `schema_version: 1`, the
requested revisions, resolved SHAs, comparison base, changed paths and both
sides of detected renames. They perform no writes.

Each changed path lists tracked ancestor `AGENTS.md` paths. The previous side
of a rename uses the comparison base. Test suggestions are inferred from
changed Rust test paths and tracked manifests. They include the evidence
paths and are suggestions to verify before running.

Exit 0 means the comparison was read completely. Exit 1 means the report is
incomplete, with available evidence and a reason in `incomplete`. A GitHub
file or tree limit, a changed PR during the read, or unreadable local context
can produce a partial result. Exit 2 is reserved for CLI usage errors.

### Prepare a Change for landing review

Run from the detached Change worktree with the exact saved head and target
commit. Prepare can rebase and save the worktree while keeping the target ref
in place.

```sh
stw change prepare CHANGE_ID --into refs/heads/main \
  --expect-head SAVED_HEAD --expect-target TARGET_HEAD --json
```

Review the returned `head` and `landing_range`. A conflicting rebase leaves the
worktree and refs intact. A successful rebase preserves the previous saved
head in Change history. The result distinguishes unchanged, rebased,
already-integrated and empty Changes. A result with no landing range does not
identify a pending fast-forward.

Prepare prints a `review_start` argument list and a shell command for the
separate review request. Add `--reviewer AGENT` to route it to a reviewer.
Starting the request rechecks the exact saved head and target ref. The
request appears in the reviewer's `stw review inbox`. Preparing a Change
does not create a request by itself.

#### A Change on top of another Change

`stw change prepare`, `land` and `rebase` replay only the own commits of a Change, those above its base. Before
that, and before a fast-forward, all three check every commit that is not the Change's own: those that would reach the
target with it, and those below its base that a replay would leave out. A commit that a Change lists or names passes
only when the LAST landing of that Change is on the target, with one exception. When `rebase` follows an open
Change, its saved head replaces the earlier work that Change lists. The same holds for each open Change further
below in the `follows` chain whose current head is on the target. Only commits below the saved base can be left
out this way. A trailer alone never counts as a record. The report names those Changes in `left_out`.
Else they refuse with `base-not-landed` and name it: the
Change is open, abandoned, landed on another branch only, or its record cannot be read. There is no option to skip
this. A commit that no Change lists or names (a `Stw-Id` without a record names none) comes along with a fast-forward, and the output says how many; a replay
refuses to drop it. A commit of a landed Change that would come along is refused too: it was no part of that landing.
When the upper Change is built on another form of a lower one than what landed, the output says so.

### Land the exact reviewed range

For an opt-in local review gate, use both full commit leases and a full local
target ref. Start with `--dry-run` to validate the plan.

```sh
stw change land CHANGE_ID --reviewed --into refs/heads/staging \
  --expect-head REVIEWED_HEAD --expect-target REVIEWED_BASE --dry-run
```

This mode requires an open review with a direct independent CLEAR, no open
blocking findings, and a concise CLEAR rationale. Verified is reserved for
published CI evidence. The review must cover the
same saved head and target base, and the target must fast-forward to that head.
The command rechecks the review after optional checks and verifies the review
metadata ref in the target update transaction. With the exact target lease,
the target branch must be unchecked out to move it. If the branch is checked
out, make sure that checkout is clean, run `git switch --detach` there and
retry the same reviewed command. After it lands, switch back to the target
branch. `--reviewed` fast-forwards the target itself. If the target
was fast-forwarded by hand to the reviewed head, run `land` without `--reviewed`
to close the Change; `--reviewed` refuses that state with
`reviewed-land-target-has-head`. Ordinary landing remains available through the existing command.

## What an open conflict blocks

No way to a branch takes a conflict with it. `stw change land` (also with `--dry-run` and `--reviewed`),
`stw change prepare`, `stw change publish`, `stw review start` and `stw topic plan` and `apply` look at every commit
that would arrive there, whichever Change it belongs to, so also at the commits of a Change below in a stack. While one
of them is a commit with an open conflict, they refuse with the code `conflicted`; the message names the files and the
commit. `stw review check` refuses too, and `stw review status` shows the Change as blocked. A Change with an
open conflict is not closed as landed either, also when the branch already has all its work: `stw change land` and
`prepare` refuse, `stw change reconcile` reports it as `conflicted`, and `stw change abandon` names the conflict. The
exception is a branch that holds the conflict commit itself, for example after a fast-forward by hand: then the work
is closed as landed. The branch is the target of
the command (`--into`, `origin/main` for `stw topic`). A command without a target takes every default branch, local and
of each remote: `main`, `master`, `init.defaultBranch` and the branch that the HEAD of a remote names. What one of them
has already is not new. Without any such branch, what the landed Changes brought is not new; with none of those either,
every commit of the work is looked at.

### Carry local edits across a rebase or restack

`stw change rebase ID --autostash` and `stw change restack ID --autostash` carry the index and
unstaged changes separately in each worktree that moves. Both follow `rebase.autoStash` by default.
`--no-autostash` requires a clean worktree even when that setting is on. A loose file stays where it is.
If it blocks the new tree, move it aside and try again. A dry run writes no stash.

Before clearing any worktree, stw refuses changes to submodules, replacements of a file by a
directory or the reverse, and newly staged files missing from disk (`autostash-unsupported`).
Commit those edits or put them aside first.

If parking or moving fails, stw tries to put both layers back in every affected worktree.
A failed restore keeps its pin. When the error names `stw undo`, run that command first. Add
`--autostash` to carry edits already restored across the undo, or put them aside first.
Then recover each remaining pin on its original head as described below.

The command pins tracked edits under `refs/stw/autostash/ID/` before clearing tracked paths.
It leaves the Git stash list alone. A successful restore removes its pin. If edits conflict with
the new head, the output names the pin (`autostash[].kept` in JSON) and prints a command to
recover it. After an interruption or a conflict, run these commands from any worktree of the
repository. For a sync or undo outside a Change, use the owner printed by `stw edits list` in the ref
between `autostash/` and the next slash.

- `stw status` shows each saved ref. In JSON, `data.repos[].edits` holds the owner (`id`), full `ref`
  and stash object ID (`oid`). `stw edits list` lists the same refs in this repository.
- To return the edits to their original checkout on its current head, run
  `stw edits restore REF --dry-run` with the full ref. It lists conflicting files in the first
  layer that cannot be merged (`conflicts` in JSON). Use the separate checkout below to inspect
  both layers at the original commit when files conflict.
- `stw edits restore REF` requires a clean checkout. It checks both layers before applying the
  edits with their staging intact. A conflict in the preview leaves the index and files alone.
  If Git fails during application, inspect the files and index before retrying. The saved ref
  stays in place in either case. After checking `git diff --cached` and `git diff` and saving
  the edits, `stw edits drop REF` removes only that ref. Sync uses the checkout's line endings
  and leaves local edits inside submodules alone. Finish or abort pending Git operations first.
- `stw change recover ID --list` lists the full refs and stash object IDs, newest first, without writing.
- `stw change recover ID` uses the newest pin by stash time. If several pins share the latest second,
  choose one with `stw change recover ID REF`, using the full ref from the list. This also selects an older pin.
- Recovery creates a detached worktree in `.worktrees/stw-recover-<pin suffix>` at the original commit
  and restores the index and unstaged edits there. It leaves the original checkout and the pin in place.
  An existing directory blocks recovery, even when empty. The JSON fields are `ref`, `oid`, `head` and `worktree`.
  If recovery stopped after adding the worktree, inspect its index and files first. Save any edits.
  For a clean registered worktree run `git worktree remove PATH`, then repeat `stw change recover ID REF`.
  The pin stays in place. If only the directory was removed, inspect `git worktree list` and remove
  the missing registration with the same command before retrying.
- Check both layers with `git diff --cached` and `git diff` in the new worktree. Once you have saved the edits,
  `stw change recover ID --drop REF` removes only that exact pin. It leaves both worktrees in place.
  Only the owner of a claimed Change may drop its pins. A branch undo holds its pins until it finishes.
  Keep the printed object ID: it still identifies a dropped stash until Git prunes the object.

`stw undo --autostash` restores the previous saved heads and carries restored edits with them.
Without autostash, put those edits aside first. Undo leaves recovery refs in place.

### Replay one Change

`stw change rebase ID [--onto BRANCH]` records one. It replays the saved commits of the Change and does not stop at a
conflict: it ends with `rebased, N conflicts` in the first line and exit code 0. A file whose sides are text holds
marker blocks of all of them. Any other file (binary, deleted on one side, a submodule, a file against a folder) is the version of the new base; your version is then in no file, and the output names it with
`git show <oid>`. Without `--onto`, stw uses the branch or Change that this Change follows.
For an open Change below it, the target is its saved head, even after an amend. Only your own commits move.
Once that Change lands, its landing branch is the target. An abandoned Change must be reopened or a branch named.
Without a known target, stw uses the single local default branch. `--onto BRANCH` overrides the choice for one run.
The command refuses
unsaved work, a base that is not on the target and has not landed there (see "A Change on top of another Change"), merge
commits, and a Change that already holds an open conflict. `--dry-run` shows the plan and writes nothing. After a
conflict the first command under `next` is `stw change resolve ID`.

When a Change replaces a folder by a file, keeping the folder can also bring back a file the Change deleted.
If the new base left that file unchanged, `change rebase` reports `blocked-deletion` for it in JSON. The conflict
record keeps `modify-delete`. The report derives the reason from the three versions: the new base has the original
file and the Change deleted it. If a later commit brings the file back, the report shows its latest version and
the usual conflict kind.

A correction by hand in a further commit, an amend, a squash, an absorb or a `git rebase` does not lift the block: the
conflict belongs to the Change, and every new head of it keeps it. `stw change resolve` lifts it (below), and so does
`stw undo`, by returning to a stand from before the rebase (undo later saves first; `redo` brings them back).
Renamed files are kept too, one row per file, as `g (was f)`:

- One side renamed, the other edited: marker blocks under the new name.
- Both renamed to different names: both files stay, each with its own content.
- Renamed on one side and deleted on the other: the new base decides what is in the tree; your version is named
  with `git show <oid>` when it is in no file. The objects are pinned below `refs/stw/data/conflict-pins/`.
- A new file in a folder that the other side renamed stays at its own path; the output names the other place.

A rename can meet a folder, a file with the same destination, or a name already in use when
a later commit moves a conflict. In a rebase or restack the new base keeps the occupied paths.
The conflict records name the other files, including a third file in the way of two renames.
They also record a deletion that keeping the new base would otherwise undo. Use the printed
`git show <oid>` to read a version missing from the checkout. Choose where to put it before
finishing the resolution.

Every replayed commit is checked. Each version that the Change or the new base has changed,
created or renamed is in the new commit as it is, went into a clean merge or is a side of a
conflict that names it. If that check still fails or there are too many rename candidates to
pair, the command refuses before writing and names the paths.

`stw undo` in the worktree takes the rebase back like a saved stand: the earlier content comes back as a new commit,
without the conflict, and `stw redo` brings the conflict back; it blocks as before. When a rebase is stopped after the
worktree moved, `stw change save ID` records it, and `stw undo` works from there.

### Resolving

`stw change resolve ID` opens the oldest open conflict. It needs the worktree of the Change at its saved head and
without uncommitted work, and moves it (detached) to the conflict commit. The saved head does not move.

Before asking for edits, `resolve` tries Git rerere on each conflict block. The same file can have different
lines around a block. Each block needs one clear answer for the same path and the same three regular text
sides in the same order, including the base. Answers to different blocks can come from different Changes.
The recorded solution or a copy restored by redo must still be in the history of the Change that supplied it.
An undone solution is not an example. When you take back an automatic solution with `stw undo`, reopening
that conflict lets you edit the files even if another Change still has a matching answer.

Git runs with `-c rerere.enabled=true` in a temporary repository. Its private index and rr-cache disappear
after the attempt. Git must reproduce the recorded answers and the reconstructed file must pass the same
marker checks as a manual solution. If all paths pass, `resolve` finishes the resolution in that call,
including the Changes above it. Otherwise the command opens the files for editing. A file with both known and
unknown blocks keeps the known answers in the worktree and the other blocks as numbered markers. Reopening
the session leaves all edits in place. `--done` still requires every marker to be solved. The JSON field
`resolved_by_rerere` counts paths with at least one answer from Git, including when showing that open
session again. The text lists the paths written by rerere (`rerere_files` in JSON). When a solution moves
the saved stand, the report gives the operation ID, the command to undo it and the worktree in which
to run it (`operation`, `next[0].command` and `data.items[0].changes[0].undo_worktree`). For a single Change, run the command in its worktree,
even when you ran `resolve` from the main checkout. For a stack, use the checkout that started the operation.
If replay could not finish while the original session was still open, `rerere_refusal`
explains why.

- Edit: replace every marker block by the wanted text, then run `stw change resolve ID --done`. The files are read
  from the worktree and checked against the recorded sides: a block that is left is refused (`resolve-open-blocks`),
  and any change outside the blocks or a damaged marker line too (`resolve-parse-mismatch`). Nothing is written
  then.
- A file without marker blocks (binary, deleted on one side, mode, file against folder) has to be named: `--done
  PATH...` takes each named file as it is now, or as deleted. A file that Git ignores is taken too. A submodule
  conflict is not opened: `stw undo` takes the rebase back. A named file with a marker line of `stw` that no side
  has is refused.
- `--done` writes the conflict commit again and computes the commits above it from the commits that the rebase
  replayed. A conflict that remains is recorded and named as the next one; markers are never nested. After the last
  one the Change can land again, after a review: an older CLEAR does not carry.
- A commit or an amend made while the conflict is open is replaced by the solved commit, and kept: the output names
  it. A commit that also changes other files is refused with the command that takes it apart.
- Uncommitted work in other files stays and is no part of the resolution.
- Neither `--done` nor `--abort` removes or writes over anything in the folder that is not at HEAD or saved. Where a
  path is written, and in each folder above it, a file or link is free only with the content of HEAD or of the backup,
  and a folder only as a folder; anything else is in the way, unchecked. A submodule that would be replaced or removed
  is in the way unless its folder is empty, and so is a Git repository there.
- `--done` refuses and names what is in the way (`resolve-in-the-way`), and refuses a staged change that differs from
  its file (`resolve-staged`). `--abort` moves it as a whole to `.worktrees/.trash/<ID>-<time>/` and names the place;
  other files of your own stay where they are.
- `--abort` refuses before the worktree changes (`resolve-unsupported`) in three cases. A folder in the way that
  cannot be read or written cannot be moved. A repository in the way whose `.git` only points to its data cannot be
  moved: save what is yours in it and remove it, a submodule with `git submodule deinit`. Names that are not UTF-8
  among the files to be written are named escaped: take a commit of your own that adds one back with the
  `git reset --keep` that is printed, or `stw undo` when it belongs to the Change.
- `stw change resolve ID --abort` leaves the conflict open. What was edited is kept in a commit below
  `refs/stw/resolve-backup/`; an ignored file gets there only when it is staged. The ten newest of a Change stay.
- `stw change rewrite reword` refuses a Change with an open conflict (`conflicted`): a new commit id would leave
  only `stw undo`.
- While a resolve is open, `rewrite reword`, `save`, `commit`, `rebase`, `land`, `publish`, `abandon`, `absorb`,
  `stw undo` and `redo` refuse the Change with `resolve-open`. A `--done` that was stopped is finished by the next
  call. When the worktree folder is gone, `--abort` leaves the resolve and `abandon` goes on as without it; the
  saved head stays.
- `stw undo` takes a `--done` back. Opening and `--abort` save nothing and are no journal step.
- Refused: a conflict commit or a commit of the rebase that was rewritten since (`resolve-rewritten`), and a later
  commit of your own that changes a file that is in conflict below it (`resolve-later-commit`). Leave with
  `--abort`. If you saved a marker edit, keep the old commit ID. Replace that commit with one that leaves
  the marker file alone, then save the replacement. For a single last commit with other work, use
  `git restore --source=HEAD^ --staged --worktree -- FILE`, `git commit --amend --no-edit`, and
  `stw change save ID`. Keep an empty replacement with `--allow-empty` if the edit was the only change.
  When the conflict opens again, recover the edit with `git restore --source=OLD -- FILE` and check it before
  `--done`.

The commands named above also refuse with `conflict-markers` when those commits bring a new whole marker line of
`stw`, with or without a record: `<<<<<<< STW conflict 1 of 1` or `>>>>>>> STW end 1 of 1`, with at least seven
characters and nothing after the numbers. Resolve the block. An example of such a line in documentation or a test
passes when it is indented, or when anything else stands on the line. A line that the branch already had passes,
also in another file or with another line end.

An older `stw` does not know these refusals.

## Move a stack together

To put B on D and keep C above B, run `stw change restack B --onto D --dry-run`. The preview shows the new
link and conflicts. Omit `--dry-run` to move B and C and record that B follows D. D and the Changes below B
stay in place. A branch such as `--onto release` also works. A closed Change or a cycle stops the operation.
When the commits already sit on the target, only the link changes. The printed `stw undo` takes back the
link and the commits together. This replaces `change set --follows`.

After a manual Git rebase and `stw change save B`, use `stw change repair B --dry-run` to compare the
record with the parent of the Change's own commits. With one matching open Change or branch,
`stw change repair B` corrects the link without replay. With several matches, name the intended one
with `stw change restack B --onto ID` or `--onto BRANCH`.

`stw change restack ID --dry-run` lists the Changes from bottom to top and previews their new heads.
`stw change restack ID` saves outstanding commits, then replays the line onto the branch below it.
If B and C both follow A, naming A leaves all three in place and asks which line to move.
Naming B moves A and B and tells you beforehand that C stays on the old stand of A.

By default, uncommitted edits in any member stop the whole operation before the first save. Use `--autostash` to carry them as described above.
A published member that would move stops the run, because undo could not restore it. A merge in the line or a conflict that cannot be recorded without loss
stops the preview before any stand moves. Ordinary conflicts stay in the stack as replay continues
through the upper Changes. Use the printed `stw undo` command to return the whole line to its
previous stands, including the commits saved at the start.

After a restack, `stw change resolve ID` on any member opens the oldest conflict of that line
in the worktree that owns it. Edit there. Use the same ID or the owner's ID with `--done` or
`--abort`. Before `--done`, keep the worktrees above it clean. The solution becomes the new base
for their work, including any conflicts still open. Commits saved since the restack follow the
original work. A conflict in this saved work opens in turn, with later clean commits above it.
If an upper saved commit edits one of its open marker files, the lower `--done` stops before publishing
(`resolve-later-commit`). Abort the lower resolve, replace and save the upper commit without that edit as
described above, solve the lower Change, then take the edit from the old commit in the upper resolve.
A member that was closed or relinked, or whose saved commits were amended or
rewritten after the restack, stays behind with all the Changes above it.
The output names them. A stopped `--done` resumes with `stw change resolve ID` in the same checkout. Each `--done`
has its own `stw undo`. For the top Change, run `stw undo` in that Change's worktree even if you
ran `--done` in the main checkout. For a solution that moved higher Changes, run it where you ran
`--done`. Undo the solutions in reverse order, then undo the restack.

## Land a topic branch: `stw topic plan` and `stw topic apply`

`stw topic plan BRANCH --pr N --out FILE [--github OWNER/NAME] [-C PATH]` reads and writes one plan file outside the
repository: branch heads (local and remote), the commits with author, committer and `Stw-Id`, the review verdict of
every Change, the pull request (state, draft, head, base) and its checks, and the steps. The read starts with
`git fetch origin`, which may update local refs; nothing else is written. The plan is blocked (exit 1) unless
the topic is a linear fast-forward of `origin/main` with at least one commit, local and remote topic are equal, every
commit has one `Stw-Id` and the identity of the Git configuration, every Change has a CLEAR on the last topic commit
of that Change, the pull request is open, targets `main` and has the topic head, and every check is `SUCCESS` (skipped
and neutral checks block, as do running checks and failing or pending commit statuses; so does an empty list of checks).
The plan does not know which checks are expected: a check that was never started is not detected, and one green check is
enough. The owner checks that every expected check has run.

`stw topic apply FILE [--dry-run] [--resume]` is for the owner and refuses when `STW_ACTOR` is set (also empty). It reads
the whole state again and compares it field by field with the plan; a deviation after the fetch exits 1 (no push, no delete; the fetch may update remote-tracking refs).
The plan has no expiry. When equal it prints the summary, pushes `topic:main` (fast-forward, no force, no tags),
fetches, waits for the pull request to be `MERGED` (`STW_TOPIC_PR_WAIT` seconds, 0 to 600, default 30), deletes the
remote topic branch (lease on the planned head, full name) and the local one (only at the planned head, not checked out
in a worktree). A pull request that is not `MERGED` after the push ends with exit 1 and `pr-not-merged`; `--resume`
takes the steps after the push. `--dry-run` takes no step, also with `--resume`.
