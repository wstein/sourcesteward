# SourceSteward (stw)

![SourceSteward — Explainable version control](docs/assets/banner.svg)

[![CI](https://github.com/wstein/sourcesteward/actions/workflows/stw-ci.yml/badge.svg)](https://github.com/wstein/sourcesteward/actions/workflows/stw-ci.yml)
[![Docs](https://img.shields.io/badge/docs-SourceSteward-0b2545)](https://wstein.github.io/sourcesteward/)
[![Line coverage](https://wstein.github.io/sourcesteward/coverage.svg)](https://github.com/wstein/sourcesteward/actions/workflows/stw-pages.yml)
[![GitHub release](https://img.shields.io/github/v/release/wstein/sourcesteward?sort=semver)](https://github.com/wstein/sourcesteward/releases)
[![License EUPL-1.2](https://img.shields.io/badge/license-EUPL--1.2-0b2545)](LICENSE)

SourceSteward helps you stay in charge of a codebase that coding agents write.
Its command-line tool, `stw`, keeps each piece of work separate, ready for
review and easy to take back until it lands. It works on top of the Git
repository you already have.

Coding agents work through SourceSteward; you watch the facts, not their
reports. [See what your coding agents are doing](docs/why-sourcesteward.md).

> **Experimental software, provided without warranty.** Preview commands
> such as `stw change absorb` and `stw restack plan` leave the repository untouched.
> Commands such as `stw change absorb --apply` can rewrite Git history. Review the
> plan and try write operations on a disposable clone first.

## Why SourceSteward?

Coding agents write more code than one person can follow. Git records the
result, but it does not tell you which agent is working on what, which commits
someone has reviewed, or whether the code changed after the review.

SourceSteward adds that. The unit of work is a **Change**: one task, from the
first commit to landing on your main branch.

- **Agents stay out of each other's way.** Each Change has its own worktree, so
  several agents can work in one repository at the same time.
- **You see what is going on.** `stw status` lists the open Changes and where
  their reviews stand; `stw claim --list` shows who is working on which one.
- **A review counts for the code that was reviewed.** Another agent or a person
  reviews the exact commits. If the code changes afterwards, it needs a new
  review. We see review as essential for the quality of agent-written code.
  With `stw change land --reviewed`, a Change lands only after such a review
  has approved it.
- **History stays simple.** Landing moves the branch forward to the commits of
  the Change and creates no merge commit.
- **Mistakes can be undone easily until they land.** `stw undo` takes back a
  rebase or a fix folded into the wrong commit.

Git shows the history you chose to tell. Patch sets remember how you got there.
A patch set is one saved version of a Change. When you amend or rebase and save
again, the earlier versions stay on record, and `stw review status` lists them
with the verdict each one received. This record is local: a normal clone or push
does not carry it.

The [working model](docs/working-model.md) shows the whole path of a Change.

## Use it with stock Git

A SourceSteward repository is a Git repository. There is nothing to convert,
and the commits you make with `stw` are normal Git commits. You can use `git`
and `stw` side by side:

- Your editor, your Git client and your CI keep working.
- You can commit in a Change with plain `git commit`; `stw change save` picks it up.
- Teammates who do not use `stw` clone, pull and push as usual.

You can go back to Git alone at any time. Landed work is already on your
branch. An open Change has no branch of its own, so commit its work and run
`git branch my-work` in its worktree first.

Plain Git does not know about Changes and reviews: it will not stop you from
merging unreviewed work, and a normal clone or push carries your code but not
the review history. [What `stw` does not do](docs/what-stw-does-not-do.md)
lists the exact limits.

## GitHub integration

`stw` brings GitHub into the same view as your local work:

- `stw status` counts open pull requests and issues for each repository.
- `stw ci` shows the CI runs of the default branch.
- `stw ready-check` tells you what a pull request still needs before it is ready.
- `stw watch` reports new activity as it happens, for you or for an agent.

A Change can also name the GitHub issue it works on.

`stw` writes to GitHub only by pushing with Git, when you run a command that
pushes. It does not open pull requests yet, and it never comments, marks a pull
request ready or changes settings; use `gh` or the website for that.

GitHub is the only platform with this integration today. Changes, reviews and
landing are local and work without it. Support for further platforms such
as Gitea and Forgejo is intended for later.

## Install

With Homebrew, run the following command. The tap may lag behind the latest release.

```sh
brew install wstein/tap/stw
```

On macOS and Linux, the install script downloads the latest release and
checks the archive's SHA-256 checksum. Make sure the default installation
directory `~/.local/bin` is on your `PATH`.

```sh
curl -fsSL https://wstein.github.io/sourcesteward/install.sh | sh
```

For a manual installation, download the archive for your platform and
`SHA256SUMS` from the same [release](https://github.com/wstein/sourcesteward/releases).
Verify the archive's SHA-256 checksum against its entry in `SHA256SUMS`
before extracting it. Put the `stw` binary in a directory on your `PATH`.

Install from this checkout with Cargo and the pinned Rust toolchain.

```sh
cargo install --locked --path .
stw --version
```

## SourceSteward 101

### Put staged fixes into the commits they belong to

```sh
stw change absorb
```

Stage the intended edits first, on your own branch or in the worktree of a
Change. `change absorb` shows which of your unpublished
commits would receive each hunk, which hunks it would skip, and how many
commit SHAs would change. To apply the reviewed plan, pass its checksum to
`stw change absorb --apply --plan-sum <sum>`. Apply rechecks the plan and the
resulting tree, leaves unstaged edits in place, and records a backup ref and
an undo command.

### Find rebase conflicts before moving a branch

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

### Trace a rewrite and preview an undo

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

### Commit selected changes and save a handoff

```sh
stw commit -m "fix: render the empty list" -- src/lib.rs
stw worktree checkpoint --task renderer-fix --plan --json
```

`stw commit` commits the tracked files of a Task, or only the named files or
hunks; `--dry-run --json` shows what it would take.
A checkpoint preserves the staged index and working-tree contents separately.
`stw worktree resume` restores them into a fresh linked worktree. For a published
pull request, `stw inspect github OWNER/REPO PR` reads the changed paths and
comparison context without checking out the branch.

### See what needs attention across a workspace

```sh
stw status --root . --offline
stw tidy plan --root . --offline
```

`status` reports local changes, branches, upstream divergence and submodule
pin drift. With GitHub access it can also list issues and review evidence.
`tidy plan` explains which branches qualify for cleanup and why.
`stw sync --plan` previews upstream updates. `stw repo attach` registers an
existing GitHub repository as a submodule of the workspace.

Run `stw repo bump projects/demo --dry-run` to fetch origin and preview
a fast-forward of an existing submodule pin. Omit `--dry-run` to create
one local workspace commit with both ancestry checks. The index must match
HEAD. The submodule checkout stays in place. Use `--to <full-commit-id>`
to select an ancestor of the origin default branch tip. Check CI before
publishing, especially when the target differs from the CI head.

### Check a pull request before handoff

```sh
stw ready-check 42 --repo OWNER/REPO
```

`ready-check` reports the review, checks, base and merge conditions for the
current PR head. `stw review carry-over` checks whether prior review evidence
still applies after a rewrite, and `stw lint pr` checks the PR against the
working rules. Use `stw watch --stream --all` for a live stream of GitHub
activity.

### See the Tasks in a browser

```sh
stw serve path/to/repo another/repo
```

`stw serve` shows the Tasks of the named repositories (default: the current
one) at `http://127.0.0.1:8780/`: what waits for you, the open Tasks and the
repositories. Folders of the same name are shown with their parent folder.
A click on a Task opens it beside the list with its Records, changed files and
diffs. Records of its checkout that are not assigned to the Task yet are listed
apart; those of its Stream and of other Tasks are not counted as its work.

A card shows the state of the Task, the files and lines from its base to its
checkout, and the signs of the tools of author and holder: from the holder's
name, else from the `Co-Authored-By` line of the youngest Record. Its twelve
bars count what stw recorded about the Task in the last hour (create, start,
commit); a Record made with plain `git commit` is seen once stw assigns it. A
star marks a Task in this browser. Records of a local default Stream that its
upstream lacks wait at the top, with the command to push them. The foot of the
page names what it does not have yet.

The page only reads: it answers GET requests on this machine, under the names
`127.0.0.1` and `localhost`. The data is at `/api/v1/overview`, and
`/api/v1/events` says when to read it again. Only the push command names a
path of this machine.

The page is the Svelte app in `web/`. Its build is committed, so building
`stw` needs no Node. After a change there, run `npm ci`, `npm test`,
`npm run check` and `npm run build` in `web/`.

## Guides

| Guide | Covers |
| --- | --- |
| [The stw working model](docs/working-model.md) | The path of a Change for people and agents: start, save, review, land, claims, undo |
| [Glossary](docs/glossary.md) | The terms of `stw`, one or two sentences each |
| [Worktrees and handoff](docs/worktrees-and-handoff.md) | Absorb, restack conflicts, rebase proof, checkpoints, and selective commits |
| [Status and sync](docs/status-and-sync.md) | Submodules, GitHub issues, JSON output, fast-forward, and sync recovery |
| [Branch cleanup and recovery](docs/cleanup-and-recovery.md) | Cleanup evidence, applying and restoring plans, backup refs, and the op log |
| [Resolve a blockage in the stw data](docs/unblocking-records.md) | Find and remove one damaged record that blocks `stw` for every Change, with a copy, approval, and backup |
| [Pull request review and watch](docs/review-and-watch.md) | Review evidence, carry-over, readiness, lint, watch events, and messages between agents (`stw message`) |
| [Development and compatibility](docs/development.md) | Build and test, Git requirements, implementation details, and known limits |

See the [roadmap](ROADMAP.md) for planned milestones and
[what `stw` does not do](docs/what-stw-does-not-do.md).

Use the [command reference](https://wstein.github.io/sourcesteward/reference/) for flags and
syntax. The [migration plan](docs/migration-plan.md) tracks the cutover from
[SourceSteward Go](https://github.com/wstein/sourcesteward-go).
[Brand assets](brand/README.md)
