+++
title = "SourceSteward"
+++

Plan Git changes, inspect branch history, and hand off work across repositories.

Source Steward is a Rust CLI for standalone Git repositories and workspaces
with submodules. Preview where staged fixes belong, see which files would
conflict in a rebase, and inspect the history of ref changes.

## Get started

There is no recommended public release. Releases v0.5.0–v0.7.0 are legacy and
not recommended. The next planned release is v0.10.0. Development builds are
for evaluation and testing in disposable repositories only.

[Read the development status](https://github.com/wstein/sourcesteward#development-status).

## Choose a guide

- [Prepare changes for review](docs/worktrees-and-handoff/) with Absorb, Restack, and worktree checkpoints.
- [Inspect and recover branch history](docs/cleanup-and-recovery/) with Tidy and Oplog.
- [Inspect and sync a workspace](docs/status-and-sync/) across the main repository and its submodules.
- [Review pull requests and watch GitHub activity](docs/review-and-watch/) with readiness checks and notifications.
