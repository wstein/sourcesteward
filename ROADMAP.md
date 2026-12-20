# SourceSteward roadmap

`stw` is experimental. This roadmap states what comes next and in which order. It is a plan, not a promise.
Only the next milestone is binding. Later milestones are planned and may change.

Last reviewed: 2026-12-20.

## How this roadmap changes

- Only the next milestone is binding. Later milestones are planned and carry the date of the last review.
- The roadmap is revised at a milestone boundary. New ideas go to the [proposals](#proposals) list and are rated at the next boundary.
- Every change of order is recorded in the [changes](#changes) table with its date and reason.

## Principles

1. **Read first.** A command that writes has a plan preview, compare-and-swap on every ref it moves, a backup ref under `refs/stw/backup/<run>/<k>` and an entry in the operation log.
2. **Recovery through the operation log.** New writing commands should record recoverable changes for `stw oplog undo`. Existing `stw tidy restore` and `stw sync restore` remain available.
3. **No daemon and no writing to GitHub.** `stw` runs once per task and prints versioned JSON on request. See [what `stw` does not do](docs/what-stw-does-not-do.md).
4. **New behavior is proved before it ships.** Behavior without a Go counterpart goes through a spike, live acceptance by the owner, product code, and an independent review of the exact head. Ports of Go behavior name each deviation.
5. **JSON schemas are versioned.** Changes are additive. A breaking change raises `schema_version`.
6. **Pragmatic for people and agents, on top of Git.** `stw` offers a short working model that does not require the index or Git vocabulary for everyday work. Objects, remotes and hooks stay Git's, so `git` and `gh` can read every result.

## Milestones

| Milestone | Status | Theme | Content | Done when |
| --- | --- | --- | --- | --- |
| 0.6.0 | released | Release | [SourceSteward v0.6.0](https://github.com/wstein/sourcesteward/releases/tag/v0.6.0) | The tag points to the checked build commit. The Linux x86-64 and macOS ARM64 archives passed smoke tests. |
| 0.6.x | next | Close acceptances | The open `needs-live-acceptance` issues ([#3](https://github.com/wstein/sourcesteward/issues/3), [#4](https://github.com/wstein/sourcesteward/issues/4), [#5](https://github.com/wstein/sourcesteward/issues/5), [#9](https://github.com/wstein/sourcesteward/issues/9)). The ref-drift rule of the recovery commands belongs to [#5](https://github.com/wstein/sourcesteward/issues/5): a recovery that resets an existing ref refuses and keeps the newer value (`stw sync restore`, `stw oplog undo`, `stw tidy restore`; integration tests exist). | Each label is removed or the open rest is named. |
| 0.7 | planned | Working model and stack | A short working model for people and agents on top of Git ([#38](https://github.com/wstein/sourcesteward/issues/38)). Selecting hunks for a commit without staging ([#39](https://github.com/wstein/sourcesteward/issues/39)). `stw restack apply`: conflict-free, compare-and-swap per ref, backup refs, `range-diff` of the result; undo through the operation log; the stack input contract from [#9](https://github.com/wstein/sourcesteward/issues/9). | The owner sees all three live on a real task: a commit made from hunks without staging, a restack of a real stack, and an undo. Restack acceptance also covers abort and a ref that moved after planning. |
| 0.8 | planned | Evidence | Stable identity of a change across rewrites ([#40](https://github.com/wstein/sourcesteward/issues/40)), deferred from 0.7 until the Gerrit and STB discussion is done. Direction (owner, 2026-11-28): an evolution graph recorded in refs is the source, a resolver matches rewrites made outside stw, and a trailer is written only when a commit leaves the repository; a spike (`spikes/stw/change-identity/` in whr-anchorage) comes first and decides what is built. The earlier trailer spike ([whr-anchorage#53](https://github.com/wstein/whr-anchorage/pull/53)) is merged in the workspace; the lookup is `stw change show ID-or-hash` (D-20261215-01), built in [#72](https://github.com/wstein/sourcesteward/pull/72), which supersedes the Rust draft [#42](https://github.com/wstein/sourcesteward/pull/42); neither is merged. The local CLEAR receipt contract ([#8](https://github.com/wstein/sourcesteward/issues/8)): schema, binding to head and repository, reviewer trust. `stw prove` and `stw review carry-over` without GitHub. Then the push and workflow policy in Rust. | The decision on #40 is recorded: built, or dropped after the Gerrit discussion. The decision on #8 is recorded. A receipt is verified across the host and the reviewer environment. |
| Before 0.9 | planned | Conflict workflow | After the accepted data-store spike P0, implement conflicts as per-path formulas in local `refs/stw/data`, continuation through a conflicted rebase, resolution in the Change worktree, reviewed resolution and Git rerere during explicit resolution. Add `stw stats conflicts` and status conflict-rate reporting; saved-range hotspot prediction is already implemented. Issue [#2](https://github.com/wstein/sourcesteward/issues/2). See [accepted conflict design](docs/migration-plan.md#conflict-workflow-decision-2026-12-20). | Product tests cover the accepted K1 scenarios, including overlapping commits, partial resolution, propagation across two stack levels, exact-head review gates and undo. |
| 0.9 | planned | Conflict diagnostics and handoff | `stw inspect --blast-radius` and a guide for handing a conflict to an agent. Issue [#10](https://github.com/wstein/sourcesteward/issues/10). | A real conflict can be inspected and handed to another agent with its recorded context. |
| 1.0 | planned | Stable | All commands accepted. JSON schemas frozen and documented. Linux and macOS tested. One full mutation run. Security findings triaged. | The documentation states the compatibility promise. |

## Not planned

| Idea | Reason |
| --- | --- |
| A repository model of its own (jj style) | Decision of 2026-11-11: Git stays the model. The planned conflict workflow uses formulas in STW data and materialized marker text in Git commits. |
| In-memory rerere in the replay | [Decision 7 and its update](docs/migration-plan.md#conflict-workflow-decision-2026-12-20): Git rerere is used only during explicit `stw change resolve`, with command-local configuration. |
| A daemon or MCP server | Another kind of product with its own permission and token model. Revisit after 0.8 as a thin wrapper around `--json`. |
| Automatic sparse worktrees | Sparse checkout is [not covered by tests](docs/development.md) and is refused by `stw oplog undo --keep`. |
| Rule filtering by path glob | It belongs to the agent rules, not to a Git tool. |
| Automatic retargeting of child pull requests | It writes to GitHub. `watch` reports the event; a person or an agent runs the command. |

## Proposals

Propose a change as a [GitHub issue](https://github.com/wstein/sourcesteward/issues) and say which milestone it would affect. Proposals are rated at the next milestone boundary.

Open proposals, not scheduled into a milestone (decision of 2026-11-28: `stw` takes ideas from [GitButler](https://github.com/gitbutlerapp/gitbutler), no code and no dependency; GitButler is not a supported target):

| Proposal | Issue | Next step |
| --- | --- | --- |
| Design from the GitButler documentation: persistent hunk assignment, hunk dependency, conflicts as data | [#60](https://github.com/wstein/sourcesteward/issues/60) | Rate at the next boundary. |
| Coexistence guard: `stw` detects a `gitbutler/workspace` branch and refuses writing commands there with a named reason | [#61](https://github.com/wstein/sourcesteward/issues/61) | Spike first. The existing `stw absorb` plan already refuses GitButler checkouts with `unsupported-backend`. |
| Measure agent turns, Git against `stw`, ourselves | [#62](https://github.com/wstein/sourcesteward/issues/62) | Rate at the next boundary. |
| `but-gerrit` as a reading reference for the Gerrit question of [#40](https://github.com/wstein/sourcesteward/issues/40) | [#40 comment](https://github.com/wstein/sourcesteward/issues/40#issuecomment-7244240540) | Reading only. Issue #40 itself stays in 0.8. |

Open for the owner: whether using GitButler crates or the `but` binary is a Competing Use under its license (FSL-1.1-MIT; a legal question) and whether GitButler becomes a supported target. Sources: [Cargo.toml](https://raw.githubusercontent.com/gitbutlerapp/gitbutler/master/Cargo.toml), [LICENSE.md](https://raw.githubusercontent.com/gitbutlerapp/gitbutler/master/LICENSE.md).

## Changes

| Date | Change | Reason |
| --- | --- | --- |
| 2026-11-26 | Roadmap created. | Plan the work after the cutover to Rust (0.5.0) and the 0.6.0 release. |
| 2026-11-26 | Issue #2 moved from 0.6.x to 0.9. | It covers deferred conflict resolution, which the roadmap places in 0.9. Issue #10 is listed under 0.9 as well. |
| 2026-11-27 | 0.7 now covers the working model (#38), hunk selection without staging (#39), stable references after rewrites (#40) and `restack apply`. | Owner decision: establish early an interface that is pragmatic for people and agents, and reduce the cost of changing commit hashes. The milestone is large; it can be split at the boundary. |
| 2026-11-27 | Stable references after rewrites (#40) moved from 0.7 to 0.8. 0.7 covers #38, #39 and `restack apply`. | Owner decision: focus on the core properties and settle the Gerrit and STB direction first. The earlier row of this date is superseded for #40. |
| 2026-11-27 | 0.6.x no longer lists stable macOS tests and the ref-drift check on worktree apply. | No macOS-only CI failure since a0a8563; the two earlier ones are fixed. `stw worktree add-apply` pins the commit by design and the owner confirmed that. The ref-drift rule concerns the recovery commands and is covered by integration tests. |
| 2026-11-28 | The direction of #40 (0.8) changed from a minted Change-Id trailer to an evolution graph in refs with a resolver and an optional trailer. | Owner decision: a first-class change identity without a hook and without noise in the message, kept by the stw operations and shared through refs. A spike (matrix of Git and GitHub behaviour, graph from the operation log) comes before any build. |
| 2026-11-28 | Four GitButler proposals listed without a schedule: #60, #61, #62, and the `but-gerrit` reading reference. Issue #40 itself stays in 0.8. | Owner decision: `stw` takes ideas from GitButler, no code and no dependency. Milestones stay the owner's. |
| 2026-12-20 | The conflict workflow moves before 0.9, after P0. `inspect --blast-radius` and agent handoff remain in 0.9. | Owner decisions D-20261220-21 through -25, -29 through -32; P0 and K1 accepted in D-20261220-34 and -41. The [conflict workflow decision](docs/migration-plan.md#conflict-workflow-decision-2026-12-20) records the product stages. |
