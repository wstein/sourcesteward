# Source Steward roadmap

Source Steward is undergoing an architectural transition. Releases v0.5.0–v0.7.0 are
legacy, retained for historical reference and not recommended for use. There is
no recommended public release. Development builds are for evaluation and testing
in disposable repositories only. v0.8 and v0.9 were not released.

This roadmap is a plan, not a release promise. The first release of the new
architecture is planned as v0.10.0, only when the agreed cutover and release
criteria are met. Later milestones may change.

Last reviewed: 2026-12-31.

## Milestones

| Milestone | Status | Planned scope |
| --- | --- | --- |
| v0.10.0 | In development; not released | Complete the Git-native Task and Record workflow, saved Revisions, Work Items, independent revision-bound review, integration into Streams and optional Topics, data migration and public/private separation. Complete the agreed cutover, tests and release checks before publishing. |
| v0.10.x | Planned | Stabilize the new architecture after v0.10.0: fixes, operational experience, compatibility and documentation improvements. |
| v0.11.0+ | Planned | Develop the model step by step: richer web and MCP access, branch and pull-request interoperability, conflict diagnostics and handoff, and other features listed below. The order and scope are not fixed. |
| v1.0.0 | Planned, later | A stable product version with documented compatibility, agreed evidence and acceptance, supported-platform checks, security review and a full mutation run. |

## Release history

| Release | Status | Historical record |
| --- | --- | --- |
| [v0.5.0](https://github.com/wstein/sourcesteward/releases/tag/v0.5.0) | Legacy; not recommended | Rust cutover. |
| [v0.6.0](https://github.com/wstein/sourcesteward/releases/tag/v0.6.0) | Legacy; not recommended | Linux x86-64 and macOS ARM64 archives were smoke-tested. |
| [v0.7.0](https://github.com/wstein/sourcesteward/releases/tag/v0.7.0) | Legacy; not recommended | Change model, local review, stacks and recovery; four archives with checksums. See the [release notes](docs/release-notes-0.7.md). |

## Work carried forward

The former 0.8 and 0.9 plans were not released. Their work is carried into the
new architecture or retained below for later planning, without claiming that it
is already available:

- A consistent CLI, versioned JSON, clear refusals, messages and wake-up, and
  review-gated integration belong to the v0.10.0 cutover. The cutover must also
  preserve required review evidence, carry-over, undo and recovery semantics.
- The shared data model and read-only web view are in development; their complete
  Task, Revision, review and integration views are part of the cutover work.
- MCP reading, and web or MCP writing after a design of authorization, remain
  planned. A web view does not by itself imply a write interface.
- Branch import and interoperability, copying work to another Stream, release
  branches, Topic publication and pull-request shipping remain planned.
- Conflict handoff and diagnostics, conflict statistics, further rewrite and
  revert operations, checkpoints belonging to a Task, `unland`, and restoration
  of earlier saved work remain to be designed or completed. Landed work is not
  rewritten by these plans.
- The existing acceptance items [#3](https://github.com/wstein/sourcesteward/issues/3),
  [#4](https://github.com/wstein/sourcesteward/issues/4),
  [#5](https://github.com/wstein/sourcesteward/issues/5),
  [#9](https://github.com/wstein/sourcesteward/issues/9) and the evidence
  contract [#8](https://github.com/wstein/sourcesteward/issues/8) remain open
  until individually satisfied or explicitly rescheduled.

## Principles

Git remains the storage and interoperability foundation. Planned write operations
must explain their effects and refusal conditions; recovery, review and evidence
are checked before release. JSON changes require documented versioning. The web
interface currently reads; further access is planned separately.

## Not planned

| Idea | Reason |
| --- | --- |
| A repository model of its own (jj style) | Decision of 2026-11-11: Git stays the model. The conflict workflow uses formulas in STW data and materialized marker text in Git commits. |
| In-memory rerere in the replay | [Decision 7 and its update](docs/migration-plan.md#conflict-workflow-decision-2026-12-20): Git rerere is used only during explicit `stw change resolve`, with command-local configuration. |
| Automatic sparse worktrees | Sparse checkout is [not covered by tests](docs/development.md) and is refused by `stw oplog undo --keep`. |
| Rule filtering by path glob | It belongs to the agent rules, not to a Git tool. |
| `stw change land --squash` | `land` stays fast-forward only. The tool offers the mechanics; the history policy is up to the people and the rules (D-20261221-12). |
| A top-level `stw absorb` | Removed. `stw change absorb` does its work in the worktree of a change and on your own branch; the old name exits 2 and names it. |
| Automatic retargeting of child pull requests | It writes to GitHub. `watch` reports the event; a person or an agent runs the command. |

## Proposals

Propose a change as a [GitHub issue](https://github.com/wstein/sourcesteward/issues) and say which milestone it would affect. Proposals are rated at the next milestone boundary.

Open proposals, not scheduled into a milestone (decision of 2026-11-28: `stw` takes ideas from [GitButler](https://github.com/gitbutlerapp/gitbutler), no code and no dependency; GitButler is not a supported target):

| Proposal | Issue | Next step |
| --- | --- | --- |
| Design from the GitButler documentation: persistent hunk assignment, hunk dependency, conflicts as data | [#60](https://github.com/wstein/sourcesteward/issues/60) | Rate at the next boundary. |
| Coexistence guard: `stw` detects a `gitbutler/workspace` branch and refuses writing commands there with a named reason | [#61](https://github.com/wstein/sourcesteward/issues/61) | Spike first. The existing `stw absorb` plan already refuses GitButler checkouts with `unsupported-backend`. |
| Measure agent turns, Git against `stw`, ourselves | [#62](https://github.com/wstein/sourcesteward/issues/62) | Rate at the next boundary. |
| `but-gerrit` as a reading reference for the Gerrit question of [#40](https://github.com/wstein/sourcesteward/issues/40) | [#40 comment](https://github.com/wstein/sourcesteward/issues/40#issuecomment-7244240540) | Reading only. Issue #40 is built (change ID and lookup: #72, main). |

Intended without a version: support for Gitea and Forgejo. Today `stw` supports GitHub. An operation log for plain Git commits beyond the existing `stw oplog` commands may also come later, and so may checkpoints that belong to a Change, beyond the existing `stw worktree checkpoint`. Whether `stw undo` and `stw redo` are extended is open.

Decided work without a milestone: branch interop: a bound remote branch with lease, `stw change import` of a branch or pull request, a pull request layer and stack publish. Not built.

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
| 2026-12-20 | Milestones reordered. 0.6.x is dissolved; the live acceptances #3, #4, #5 and #9 move to 1.0 as a gate. 0.7 is "Change model", the next milestone, with a release. 0.8 is "Topic and shipping". The conflict workflow stays before 0.9 (D-20261220-25) and 0.9 stays "Conflict diagnostics and handoff". 1.0 is "Evidence and stable" (#8 receipt contract, push and workflow policy, the earlier 1.0 criteria). | Owner decision, D-20261220-73. |
| 2026-12-20 | 0.7 scope: bundle 2, four stw gaps, build hygiene, release path, documentation, `stw watch --changes`, 13-character change ID and data store before the release, rework of #48, #53, #56. The done-when names main, green CI on both platforms and a smoke-tested release. | Owner decision, D-20261220-74. |
| 2026-12-20 | Principle 3 reworded: `stw` writes to GitHub only by pushing own branches and creating or updating own pull requests, never comments, ready marks, merges or settings. | Owner decision, D-20261220-75. |
| 2026-12-20 | #40 marked as built and removed from the open points; #8 stays open in 1.0 (storage built, receipt contract open). Issues stay open until the pull request closes them. | Owner decision, D-20261220-76. |
| 2026-12-20 | The conflict workflow row moves from before 0.9 to after 0.7: "Before 0.8" follows 0.7 directly, 0.8 (Topic and shipping) follows it, 0.9 stays "Conflict diagnostics and handoff". The data store is done by then; D-20261220-25 holds. | Owner decision, D-20261220-81. |
| 2026-12-21 | Added `stw change rewrite` and `stw change revert` before 0.8 and `stw clone` to 0.7; listed `stw change land --squash` and a top-level `stw amend` as not planned. | Owner decisions, D-20261221-10 to -14. |
| 2026-12-26 | New 0.8 (one data model, `stw serve`, new page shell) and 0.9 (new web UI, MCP). Topic and shipping moves from 0.8 to 0.10. Conflict diagnostics and handoff stays a milestone of its own, after 0.10 and before 1.0. The "Not planned" row for a daemon or MCP server is removed, and principle 3 no longer says "No daemon". | Owner decisions, D-20261226-05 to -07, -12, -13, -17, -18, -26 and -27. |
| 2026-12-26 | The conflict workflow, rewrite and revert row moves from before 0.8 to before 0.10. 0.8 and 0.9 do not wait for it. | Owner decision, D-20261226-28. |
| 2026-12-27 | 0.7 is released. New order: 0.8 one CLI, data model and JSON; 0.9 missing features and MCP reading, with a trial of `stw serve`; 0.10 `stw serve` and the new web UI, reading; 0.11 writing; 0.12 topic and shipping; 0.13 conflict diagnostics and handoff; then 1.0. The conflict workflow, rewrite and revert row stays before topic and shipping. 0.8 requires a CLEAR to land by default. Support for Gitea and Forgejo is listed as intended. Principle 3 says what is not built yet. | Owner decisions of 2026-12-26 and 2026-12-27: all breaking changes come in one milestone, and the web UI builds on a settled data model. |
| 2026-12-27 | 0.8 is reduced to one CLI, a shorter way to a landing, and the changed behavior of landing and patch sets. The data model and the new JSON move to 0.9, so breaking changes come in two milestones. Checkpoints have no milestone. 0.9 will be planned again and is probably too full. This replaces the 0.8 and 0.9 parts of the row above. | Owner decision: keep the next milestone small. |
| 2026-12-27 | 0.8 removes the old command names at once instead of naming the new ones for two versions. | Owner decision: `stw` has been a pilot so far, with very few users. |
| 2026-12-31 | v0.5.0–v0.7.0 are legacy; v0.8 and v0.9 are not released. The next planned release is v0.10.0, followed by v0.10.x, v0.11.0+ and later v1.0.0. | Owner decision D-20261231-64: publish only after the agreed architectural cutover and release criteria are met. |
