![Source Steward. Explainable version control for humans and AI agents.](docs/assets/banner.svg)

# Source Steward (`stw`)

**Explainable version control for humans and AI agents.**

*Git-native. AI-first. Review-driven. Trunk-first.*

> [!WARNING]
> **Development status: architectural transition**
>
> Source Steward is undergoing a major architectural modernization. Previous releases (v0.5.0–v0.7.0) are retained for
> historical reference but are no longer recommended for use. The next planned release is **v0.10.0**, introducing the
> new architecture. There is currently no recommended public release. Development builds are intended for evaluation and
> testing in disposable repositories only. The architecture and workflows described below represent the intended direction
> of Source Steward. Some capabilities are still under development.
>
> Homebrew installation is disabled until v0.10.0. There will be no v0.8 or v0.9 release.
> The [roadmap](ROADMAP.md) makes v0.10.0 conditional on meeting the transition and release criteria.
> Plans call for stabilization in v0.10.x, incremental development from v0.11.0 and a stable v1.0.0 later.

[![CI](https://github.com/wstein/sourcesteward/actions/workflows/stw-ci.yml/badge.svg)](https://github.com/wstein/sourcesteward/actions/workflows/stw-ci.yml)
[![Docs](https://img.shields.io/badge/docs-Source%20Steward-0b2545)](https://wstein.github.io/sourcesteward/)
[![Line coverage](https://wstein.github.io/sourcesteward/coverage.svg)](https://github.com/wstein/sourcesteward/actions/workflows/stw-pages.yml)
[![Historical releases](https://img.shields.io/badge/releases-historical-lightgrey)](https://github.com/wstein/sourcesteward/releases)
[![License EUPL-1.2](https://img.shields.io/badge/license-EUPL--1.2-0b2545)](LICENSE)

Source Steward is a Git-native version control and collaboration system for people
and autonomous coding agents. It is being developed to bring structured work,
independent reviews, traceable revisions and controlled integration to the Git
repositories teams already use.

Agents work autonomously. Humans stay in control.

## Development Status

Holtwerk and Steenwerk are internal development codenames, not product versions.

| Status | Workflow |
| --- | --- |
| Legacy, not recommended · Holtwerk | v0.5.0–v0.7.0 are retained for historical reference. The last of these used Changes and patch sets. |
| In development on `main` · Steenwerk | Register a Stream, pull updates, create and start a Task, commit changes, finish and save a Revision, and inspect Tasks in the browser. |
| Planned | Review a Revision and land the Task, alone or with others in a Topic. |

[Quick Start](#quick-start) · [Installation](#installation) · [Examples](docs/examples.md)

## Why Source Steward?

AI agents can produce software faster than humans can review, coordinate and
understand it. Git records the resulting code, but does not inherently explain
who is working on what, which revision was reviewed, or why work was integrated.
Source Steward is being developed to make that work and its evidence visible.

Suppose one agent fixes a parser and another reviews the fix. The author then
changes how the parser handles empty input. Does the review still cover what you
are about to land? In the target workflow, the review identifies the saved
Revision. A behavior change needs a new review; the earlier verdict stays in the
history with the version it covered.

## Core Principles

### Git-native

Git is the infrastructure. Source Steward uses native Git objects and worktrees,
so editors, Git clients and CI remain part of the workflow.

### AI-first

Agents are participants in the workflow. Separate worktrees, ownership and
machine-readable output support independent work alongside people.

### Review-driven

The target workflow binds independent review to a saved Revision. Findings,
fixes and votes explain how work reached an integration decision.

### Trunk-first

Authors work in parallel. The goal is to land their work by fast-forward so the
team can follow one line of development.

**Distributed development. Centralized integration.**

## Working Model

The target model groups Records by purpose. A Task can land on its own or as part of a Topic.

```mermaid
flowchart LR
    R1[Record] --> A[Task A]
    R2[Record] --> A
    R3[Record] --> B[Task B]
    A -->|land alone| S[Stream]
    A -.-> T[Optional Topic]
    B -.-> T
    T -->|land together| S
```

| Concept | Meaning |
| --- | --- |
| Record | The immutable result of committing, stored as a native Git commit and identified by its Git OID. |
| Task | The Records that belong together as one unit of work with a target Stream. |
| Revision | A saved, immutable state of a Task. |
| Topic | An ordered group of Tasks that can be integrated together. |
| Stream | The authoritative history into which work is integrated. Enforcing an append-only history is planned. |
| Work Item | A versioned description of the intended work, planned for the Task workflow. |

## Quick Start

**Target workflow · partly implemented.** Use a disposable Git repository with an upstream.
In its first clone, run `stw init` on `main` to register the default Stream.
For a repository already registered elsewhere, see `stw init --help` before using another clone.
Only the steps below marked `on main` are available in development builds. The author gives
the saved Revision to an independent reviewer. The coordinator lands the approved Task.

```sh
# Author
stw pull --recursive                                  # on main
stw task create "Handle empty parser input" --start    # on main
# Enter the new Task worktree, implement the fix and test it.
stw commit -m "fix: handle empty parser input"         # on main
stw task finish --save                                # on main

# Independent reviewer
stw review start "$REV"                               # planned for Tasks
# Inspect the saved Revision and run the relevant tests before approving.
stw review finish --clear -m "Tested empty input"     # planned

# Coordinator
stw land "$TASK"                                      # planned
```

Here `REV` is the saved Revision reference and `TASK` is the Task ID.

For historical reference, see the [v0.7.0 documentation](https://github.com/wstein/sourcesteward/blob/v0.7.0/docs/working-model.md).

## Human and Agent Collaboration

The planned Task workflow gives each author a separate worktree and each reviewer a
specific Revision to check. A coordinator can then compare the evidence with the project's
review policy before landing. You choose how to run and coordinate the agents.
Source Steward coordinates work, not workers.

**Repository-centric storage. Workspace-centric collaboration.**

[See what your coding agents are doing](docs/why-sourcesteward.md).

## Web Interface

On `main`, STW Monitor ([`stw serve`](docs/examples.md#see-the-tasks-in-a-browser)) provides a read-only
view of work across repositories. Select a Task to see its Records, changed files and diffs.
Review progress for Tasks is planned.

## Git Compatibility

You can use Git alongside `stw`. In a development build, a Record made with plain Git
in a Task worktree joins the Task only when `stw` can verify that the work belongs to it.
The next successful `stw commit` can do this. An unrelated tip or missing evidence
can prevent assignment.

Git itself does not enforce review policy. A normal Git clone or push transfers code
without the local review history. See [the limits of Git integration](docs/what-stw-does-not-do.md).

## Installation

> [!WARNING]
> **For evaluation in disposable repositories only.** There is no recommended public release.
> Homebrew installation is disabled. A build from `main` is experimental.

To evaluate the development build locally, use the pinned Rust toolchain from the
repository root. These commands build the executable and print its version.

```sh
cargo build --locked --bin stw --target-dir target
./target/debug/stw --version
```

The [examples](docs/examples.md) use `stw` as shorthand for the path to this executable.

## Documentation

[Documentation site](https://wstein.github.io/sourcesteward/) ·
[Source Steward 101](docs/examples.md)

| Guide | Covers |
| --- | --- |
| [The stw working model](docs/working-model.md) | Tasks on `main` (Task review is planned, so `stw task land` refuses every Task for now) and the earlier Change workflow |
| [Compare work](docs/diff.md) | Task, Revision, Record and worktree comparisons with Git-compatible patches |
| [Glossary](docs/glossary.md) | The terms of `stw`, one or two sentences each |
| [Worktrees and handoff](docs/worktrees-and-handoff.md) | Absorb, restack conflicts, rebase proof, checkpoints, and committing selected changes |
| [Status and sync](docs/status-and-sync.md) | Submodules, GitHub issues, JSON output, fast-forward, and sync recovery |
| [Branch cleanup and recovery](docs/cleanup-and-recovery.md) | Cleanup evidence, applying and restoring plans, backup refs, and the op log |
| [Resolve a blockage in the stw data](docs/unblocking-records.md) | Find and remove one damaged record that blocks `stw` for every Change, with a copy, approval, and backup |
| [Pull request review and watch](docs/review-and-watch.md) | Review evidence, carry-over, readiness, lint, watch events, and messages between agents (`stw message`) |
| [Development and compatibility](docs/development.md) | Build and test, Git requirements, implementation details, and known limits |

See the [roadmap](ROADMAP.md) for planned milestones and
[what `stw` does not do](docs/what-stw-does-not-do.md).

Use the [command reference](https://wstein.github.io/sourcesteward/reference/) for flags and
syntax. The [migration plan](docs/migration-plan.md) tracks the cutover from
[Source Steward Go](https://github.com/wstein/sourcesteward-go).
[Brand assets](brand/README.md)

## License

Source Steward is licensed under the [European Union Public Licence, version 1.2](LICENSE).

---

**Flexible development. Strict integration. Explainable history.**
