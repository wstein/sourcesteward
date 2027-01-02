# Source Steward 101

[Source Steward](../README.md) · [Working model](working-model.md) · [Command reference](https://wstein.github.io/sourcesteward/reference/)

> [!WARNING]
> These examples are for [development builds](../README.md#installation) in disposable repositories only.
> There is no recommended public release. Applying a plan can rewrite Git history.

Each section shows a separate operation. Use the path to your development build for `stw`.
The Change and Git examples use different workflows from the Task examples.
Preview a plan before applying it.

## Start a Task

Run `stw task start ID` in the repository that owns the Task. The command prints the path of a detached
worktree under `.worktrees/REPOSITORY/` in that checkout. Submodules share the outermost
superproject’s `.worktrees/`. An independent clone inside another checkout keeps its own
`.worktrees/`. The repository folder uses the checkout name. A submodule gets a short
suffix when its name matches the superproject or another checked-out submodule.
Adding or removing a namesake can change the folder for the next Task.

Set `STW_TASK_WORKTREES` to an absolute directory to put new Task worktrees directly there.
Inside a checkout, stw adds a repository folder under that directory and excludes it locally
in the containing checkout’s `info/exclude`. Two independent repositories called `lib` using the same
configured directory inside a checkout can share its `lib/` folder. Each Task has a unique directory.

Bare repositories put worktrees beside the repository by default.

Existing worktrees stay where they are.
Use `git worktree list` in the Task’s repository to find them.

## Inspect a checkout

Run `stw status` or `stw st` in a Task worktree or a standalone repository registered by
`stw init`. The command reads the checkout and saved Records locally. An attached branch or
a checkout behind the saved tip comes with a recovery hint. Inspect the worktree before following it.

Repository status lists open Tasks, including finished Tasks with Records still missing from the Stream.
The summary counts landed and abandoned Tasks and finished Tasks with no Records or with every Record on the Stream.
Run `stw status --files --long` to see each Task. A finished Task stays visible in its own worktree.
The JSON list always includes all Tasks.

Schema 5 `status --json` returns local `data` with `repository`, `tasks`, `task` and `files` in those checkouts.
`task` is null outside a current Task. In a plain Git checkout, `status --files --json` returns
only `files` in `data`. A workspace scan with `status --root PATH --json` or `status PATH --json`
returns the workspace report with `repos`. All three forms use the [status schema](../schema/cli/5/status.json).

## Put staged fixes into the Records they belong to

```sh
stw change absorb
```

Stage the intended edits first, on your own Git branch or in the worktree of a
Change. `change absorb` shows which of your unpublished
Records would receive each hunk, which hunks it would skip, and how many
Record OIDs would change. To apply the reviewed plan, pass its checksum to
`stw change absorb --apply --plan-sum <sum>`. Apply rechecks the plan and the
resulting tree, leaves unstaged edits in place, and records a backup ref and
an undo command.

## Find rebase conflicts before moving a branch

```sh
stw restack plan --onto origin/main
```

Run this from a feature branch or name the branches from bottom to top.
The plan replays the stack in memory and reports the first conflicting
level, affected paths, and blocked descendants. Use
`stw restack conflict-report` to save the conflict and available blob versions
outside the source repository. A second person or agent can inspect them
with `stw restack show-conflict` and use that evidence to prepare a resolution.
When the rebase is complete, `stw prove` can check that the rewritten history
contains the same changes on the new base.

## Trace a rewrite and preview an undo

```sh
stw oplog timeline
stw oplog evolog HEAD
stw oplog undo-plan topic
```

The operation log combines Git reflogs and recorded ref updates into a
timeline. `evolog` follows recorded rewrites across amends and rebases.
Optional repository hooks capture future Git operations and make those
records available to the next person or agent. `undo-plan` checks whether
one local branch can return to an older reflog value. Applying the undo
checks the branch's expected current SHA and saves a backup ref.

## Commit selected changes and save a handoff

Run the first command in the worktree of an active Task. The checkpoint command is a separate example.

```sh
stw commit -m "fix: render the empty list" -- src/lib.rs
stw worktree checkpoint --task renderer-fix --plan --json
```

Use `stw commit` to commit tracked files, selected paths or individual hunks.
Preview the selection with `--dry-run --json`.
A checkpoint preserves the staged index and working-tree contents separately.
`stw worktree resume` restores them into a fresh linked worktree. For a published
pull request, `stw inspect github OWNER/REPO PR` reads the changed paths and
comparison context without checking out the branch.

## See what needs attention across a workspace

```sh
stw status --root . --offline
stw tidy plan --root . --offline
```

`status` reports local changes, branches, upstream divergence and submodule
pin drift. With GitHub access it can also list issues and review evidence.
`tidy plan` explains which branches qualify for cleanup and why.
`stw sync --plan` previews upstream updates. On `main`, `stw repo attach` registers an
existing GitHub repository as a submodule of the workspace.

Run `stw repo bump projects/demo --dry-run` to fetch origin and preview
a fast-forward of an existing submodule pin. Omit `--dry-run` to create
one local Record in the workspace with both ancestry checks. The index must match
HEAD. The submodule checkout stays in place. Use `--to <full-commit-id>`
to select an ancestor of the origin default branch tip. Check CI before
publishing, especially when the target differs from the CI head.

## Check a pull request before handoff

```sh
stw ready-check 42 --repo OWNER/REPO
```

`ready-check` reports the review, checks, base and merge conditions for the
current PR head. `stw review carry-over` checks whether prior review evidence
still applies after a rewrite, and `stw lint pr` checks the PR against the
working rules. Use `stw watch --stream --all` for a live stream of GitHub
activity.

## See the Tasks in a browser

STW Monitor (`stw serve`), the Task viewer, is in development on `main`.

```sh
stw serve path/to/repo another/repo
```

`stw serve` shows the Tasks of the named repositories (default: the current
one) at `http://127.0.0.1:8780/`. It lists what is your turn, the open Tasks and the
repositories. Folders of the same name are shown with their parent folder.
A click on a Task opens it beside the list with its Records, changed files and
diffs. Records of its checkout that are not assigned to the Task yet are listed
apart. Those of its Stream and of other Tasks are not counted as its work.

Backlog shows the current Work Items of the chosen repository's fixed place, with
text search and Open, Closed and All filters. Repositories that use the same place
show one backlog; with independent places, choose a repository. Open an item for
its description and links to the Tasks in the served repositories. Tasks outside
those repositories may also link it. A missing or unreadable place is reported.
The backlog is read-only, and its filter stays in the address when an item opens.

A card shows the state of the Task, the files and lines from its base to its
checkout, and the tools used by the author and holder. The page reads the holder's
name or falls back to the `Co-Authored-By` line of the youngest Record. Its twelve
bars count what stw recorded about the Task in the last hour (create, start,
commit). A Record made with plain Git counts once `stw` verifies that it belongs
to this Task and assigns it.
A star marks a Task in this browser. Records of a local default Stream that its
upstream lacks are your turn at the top, with the command to push them. The foot of the
page names what it does not have yet.

A Task that is finished and has all its Records on its Stream is done: it leaves
the list and stands under History on the Tasks page. That says nothing about a
landing. The same holds when the Stream has the Records only as copies with the
same patch ID, as after a cherry-pick. History holds only such Tasks and does not
repeat it in each row: the tooltip of a title and the page of the Task say
whether it is landed or on the Stream; where the Stream has copies, the tooltip of
the Record ID says so too. A finished Task whose
Records are not on the Stream yet stays under Open as "Finished". A Task that was
finished with `--no-change` has nothing to land and stands in History as
"Finished". With Records on the Stream but not finished, a Task stays in the list as
"On main, not finished".

Beside the list on the Tasks page a railroad draws what the open Tasks stand on.
Each repository has a column of squares, one for each Task on its Stream. An open Task is a
diamond, with a dot once it has a Record, and a line of its own down to the Task
whose work it builds on: the nearest one found below its base, which need not be
directly below it. A stack of Tasks stands together. A short dashed end says that this
Task is not in the list or not known, and the tooltip names the base. An
abandoned Task is a red cross without a line. A planned Task is a diamond without
a line, in a column of its own: nobody has claimed it, so it has no worktree and
no base yet. A Task that was started stands on its base and keeps its line, also
before its first Record. Pointing at a row, putting
the keyboard in it or tapping its place in the graph stresses its line.

The second line of the page names one repository, chosen in the list on the left,
and leads to its pages. "Records" draws its Streams and open Tasks, or everything,
as a graph with branches and tags on their Records. A Record opens with its
message, parents, children and diffs. "Files" lists the files at HEAD, at the
tip of a Stream or at the Record that was opened, and shows one with line
numbers, Markdown also as a page; it reads the Record, never a worktree. A file
with a secret name is listed and its content is not shown; symbolic links and
images, archives and fonts are not listed. A file over 10,000 lines or 1 MiB is
not shown. "Annotate" names the Record that brought each line; a renamed file
is followed, a line that was moved is listed at the Record that moved it. It is
not available where it would have to read more than 256 MiB of versions of the
file or takes too long. "History" lists the Records that changed the file, through
renames and copies, up to 200 of them; the search ends after 50,000 Records or
ten seconds, and the page says so.

The read-only page accepts only GET requests on this machine, under the names
`127.0.0.1` and `localhost`. The data is at `/api/v1/overview`, and
`/api/v1/events` says when to read it again. Only the push command names a
path of this machine.

The page is the Svelte app in `web/`. Its build is committed, so building
`stw` needs no Node. After a change there, run `npm ci`, `npm test`,
`npm run check` and `npm run build` in `web/`.
