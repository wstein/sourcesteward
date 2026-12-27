# SourceSteward (stw)

![SourceSteward — Explainable version control](docs/assets/banner.svg)

[![CI](https://github.com/wstein/sourcesteward/actions/workflows/stw-ci.yml/badge.svg)](https://github.com/wstein/sourcesteward/actions/workflows/stw-ci.yml)
[![Docs](https://img.shields.io/badge/docs-SourceSteward-0b2545)](https://wstein.github.io/sourcesteward/)
[![Line coverage](https://wstein.github.io/sourcesteward/coverage.svg)](https://github.com/wstein/sourcesteward/actions/workflows/stw-pages.yml)
[![GitHub release](https://img.shields.io/github/v/release/wstein/sourcesteward?sort=semver)](https://github.com/wstein/sourcesteward/releases)
[![License EUPL-1.2](https://img.shields.io/badge/license-EUPL--1.2-0b2545)](LICENSE)

`stw` is a Rust CLI for working on Git changes before, during, and after
review. It helps you put a late fix into the right commit, find conflicts
before rebasing a branch stack, see how refs and commits changed, and
hand off work without losing the difference between staged and unstaged
changes.

> **Experimental software, provided without warranty.** Preview commands
> such as `stw change absorb` and `stw restack plan` leave the repository untouched.
> Commands such as `stw change absorb --apply` can rewrite Git history. Review the
> plan and try write operations on a disposable clone first.

## Why SourceSteward?

Coding agents write more code than one person can follow. SourceSteward
makes each piece of work a Change with its own worktree, a review bound to
the exact commits, and a fast-forward landing. You see who works on what and
what has been reviewed, and mistakes can be undone easily until they land. It
stays fully compatible with Git.

A late fix, a rebase and a handoff each get a preview you can read, save, or
pass to another person or agent. The same tools work in a standalone Git
checkout or across a workspace with submodules where the command supports
workspace scope.

## Use it with stock Git

A SourceSteward repository is an ordinary Git repository. Its commits,
branches and worktrees are plain Git, so `git`, your editor and your forge
keep working. There is nothing to convert, and you can stop using `stw` at any
time; give open work a branch first, since a Change has none. You may commit
with `git commit` in a Change; `stw change save` picks it up and adds the
Change's `Stw-Id` line if it is missing.

What plain Git does not do: it does not apply `stw`'s checks, and a normal
clone, fetch or push leaves out the records under `refs/stw/`.

## GitHub integration

`stw` shows what happens on GitHub next to your local work: pull requests,
issues and CI runs. It changes GitHub only by pushing with Git: branches and,
on request, records. It does not open pull requests yet, and it never comments,
marks ready, presses merge or changes settings. The owner-only `stw topic apply`
pushes a topic branch to `main` and then deletes that branch.

GitHub is the only supported platform today. Support for Gitea and Forgejo is
intended for later. Plain Git remotes work for the local workflow.

## SourceSteward 101

Install from this checkout with Cargo and the pinned Rust toolchain.

```sh
cargo install --locked --path .
stw --version
```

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

### Save a handoff or review only the selected changes

```sh
stw worktree checkpoint --task renderer-fix --plan --json
stw worktree commit-plan --source index src/lib.rs --json
```

A checkpoint preserves the staged index and working-tree contents separately.
`stw worktree resume` restores them into a fresh linked worktree.
`commit-plan` previews a commit limited to the selected paths. For a published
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
`stw sync --plan` previews upstream updates. `stw add` registers an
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
