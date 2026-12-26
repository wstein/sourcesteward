# SourceSteward roadmap

`stw` is experimental. This roadmap states what comes next and in which order. It is a plan, not a promise.
Only the next milestone is binding. Later milestones are planned and may change.

Last reviewed: 2026-12-26.

## How this roadmap changes

- Only the next milestone is binding. Later milestones are planned and carry the date of the last review.
- The roadmap is revised at a milestone boundary. New ideas go to the [proposals](#proposals) list and are rated at the next boundary.
- Every change of order is recorded in the [changes](#changes) table with its date and reason.

## Principles

1. **Read first.** A command that writes has a plan preview, compare-and-swap on every ref it moves, a backup ref under `refs/stw/backup/<run>/<k>` and an entry in the operation log.
2. **Recovery through the operation log.** New writing commands should record recoverable changes for `stw oplog undo`. Existing `stw tidy restore` and `stw sync restore` remain available.
3. **Writing to GitHub only by push and own pull requests.** `stw` commands run once per task and print versioned JSON on request; `stw watch --stream` and the planned `stw serve` keep running until stopped. `stw` pushes own branches and creates or updates own pull requests; it never posts comments, marks ready, merges or changes settings. See [what `stw` does not do](docs/what-stw-does-not-do.md).
4. **New behavior is proved before it ships.** Behavior without a Go counterpart goes through a spike, live acceptance by the owner, product code, and an independent review of the exact head. Ports of Go behavior name each deviation.
5. **JSON schemas are versioned.** Changes are additive. A breaking change raises `schema_version`.
6. **Pragmatic for people and agents, on top of Git.** `stw` offers a short working model that does not require the index or Git vocabulary for everyday work. Objects, remotes and hooks stay Git's, so `git` and `gh` can read every result.

## Milestones

| Milestone | Status | Theme | Content | Done when |
| --- | --- | --- | --- | --- |
| 0.6.0 | released | Release | [SourceSteward v0.6.0](https://github.com/wstein/sourcesteward/releases/tag/v0.6.0) | The tag points to the checked build commit. The Linux x86-64 and macOS ARM64 archives passed smoke tests. |
| 0.7 | next | Change model | `stw change` as the unit of work instead of a branch ([#38](https://github.com/wstein/sourcesteward/issues/38); D-20261213-01, D-20261214-06; spike accepted D-20261214-03, CLI design D-20261214-09; port in [PR #77](https://github.com/wstein/sourcesteward/pull/77)), with local reviews, claims, `stw undo` and `stw redo` (D-20261215-02), `stw restack apply` and hunk selection ([#39](https://github.com/wstein/sourcesteward/issues/39), closed). Done: bundle 2 ([PR #78](https://github.com/wstein/sourcesteward/pull/78), merged 2026-12-20: work item and topic fields, conflict records, docs). Implemented on main: `stw watch --changes` (D-20261218-08, D-20261220-64), the data store `refs/stw/data` (D-20261219-11, D-20261220-11; spike accepted D-20261220-34), and `stw clone <url> [dir]` (D-20261221-10): it runs `git clone` with the options passed through (`--depth` warns that the data refs may be incomplete), then `stw data fetch`, and adds `.worktrees/` to `.git/info/exclude`; it writes no git config. Open scope: the four stw gaps (second work head after a rewrite, `land` of a commit that is landed upstream against `sync`, a reviewer cannot withdraw an own finding, a -1 that stays after the finding is resolved); build hygiene (warnings, yanked crates, test isolation with `GIT_CEILING_DIRECTORIES`); the release path (CI green on Linux and macOS, archives, smoke tests, changelog); documentation (working model of #38, command reference of `change`, `review` and `claim`, principle 3); the 13-character change ID (D-20261220-12) before the release; rework of hunks and restack ([#48](https://github.com/wstein/sourcesteward/issues/48), [#53](https://github.com/wstein/sourcesteward/issues/53), [#56](https://github.com/wstein/sourcesteward/issues/56)). | Every item above is on main, CI is green on Linux and macOS, and the release archives pass the smoke test. |
| 0.8 | planned | One data model and `stw serve` | One data model for `--json`, the web API and MCP, and `stw serve` with a new page shell for the web UI; see [0.8 and 0.9](#08-and-09-data-model-web-ui-and-mcp). The `--json` output for changes, reviews and status moves to the model in one breaking change, `schema_version` 4; the other outputs follow. | Not set yet. |
| 0.9 | planned | Web UI and MCP | The new web UI, written in TypeScript with Svelte, is complete. MCP on the same data model, over stdio; its first step only reads and does not include messages. | Not set yet. |
| Before 0.10 | planned | Conflict workflow, rewrite and revert | After the accepted data-store spike P0, implement conflicts as per-path formulas in local `refs/stw/data`, continuation through a conflicted rebase, resolution in the Change worktree, reviewed resolution and Git rerere during explicit resolution. `land` and `publish` refuse an open conflict (D-20261220-22, -29). Add `stw stats conflicts` and status conflict-rate reporting; saved-range hotspot prediction is already implemented. `stw change rewrite` edits the commits of an open change with squash, fixup, reword, drop and move: it prints a plan first, `--apply` carries it out, with a backup ref, operation log entry and undo; the CLEAR carries over when the overall diff is equal; Stw-Id trailers are kept or added; landed commits are never rewritten (D-20261221-11). `stw change revert` creates a new change that reverses a landed change and leaves the history untouched; `reopen` stays the way back of a local land before publication (D-20261221-14). Issue [#2](https://github.com/wstein/sourcesteward/issues/2). See [accepted conflict design](docs/migration-plan.md#conflict-workflow-decision-2026-12-20). | Product tests cover the accepted K1 scenarios, including overlapping commits, partial resolution, propagation across two stack levels, exact-head review gates and undo. Rewrite and revert cover their planned operations, review gates and recovery paths. |
| 0.10 | planned | Topic and shipping | Topic object: ordered changes, branch `topic/<slug>` coupled 1:1, rewritable with a lease (D-20261220-67 to -71). Shipping: `publish <selection>` (branch and pull request) and `land <selection> --ci` (wait for checks, fast-forward, push) (D-20261220-60 to -62; the spike `spikes/stw/ship/` is landed, live acceptance is open). Topic states in `stw watch`. | The owner sees a topic published and landed live, with the checks of the pull request. |
| After 0.10 | planned | Conflict diagnostics and handoff | `stw inspect --blast-radius` and a guide for handing a conflict to an agent. Issue [#10](https://github.com/wstein/sourcesteward/issues/10). | A real conflict can be inspected and handed to another agent with its recorded context. |
| 1.0 | planned | Evidence and stable | The open `needs-live-acceptance` issues ([#3](https://github.com/wstein/sourcesteward/issues/3), [#4](https://github.com/wstein/sourcesteward/issues/4), [#5](https://github.com/wstein/sourcesteward/issues/5), [#9](https://github.com/wstein/sourcesteward/issues/9)); the ref-drift rule of the recovery commands belongs to #5: a recovery that resets an existing ref refuses and keeps the newer value (`stw sync restore`, `stw oplog undo`, `stw tidy restore`; integration tests exist). The local CLEAR receipt contract ([#8](https://github.com/wstein/sourcesteward/issues/8)): schema, binding to head and repository, reviewer trust; the review storage is built, the contract is open. `stw prove` and `stw review carry-over` without GitHub. The push and workflow policy in Rust. All commands accepted. JSON schemas frozen and documented. Linux and macOS tested. One full mutation run. Security findings triaged. | Each acceptance label is removed or the open rest is named. A receipt is verified across the host and the reviewer environment. The documentation states the compatibility promise. |

### 0.8 and 0.9: data model, web UI and MCP

- **Data model.** A crate `stw-model` holds the model. TypeScript types for the web UI are generated from the Rust types with schemars. A repository is identified by its path relative to the workspace. Where a record and a Markdown file hold the same fact, the record takes precedence.
- **`stw serve`.** The backend of the web UI, in Rust with axum and tokio. It reads through in-process calls of the domain code, not by running `stw --json`. Live updates come from fingerprint polling, sent as server-sent events. It has no anonymous mode.
- **Access.** `stw serve` listens on loopback only, checks the request origin, and prints a URL with a token made at each start, which is exchanged once for a cookie. This does not keep out processes of the same user.

## Not planned

| Idea | Reason |
| --- | --- |
| A repository model of its own (jj style) | Decision of 2026-11-11: Git stays the model. The planned conflict workflow uses formulas in STW data and materialized marker text in Git commits. |
| In-memory rerere in the replay | [Decision 7 and its update](docs/migration-plan.md#conflict-workflow-decision-2026-12-20): Git rerere is used only during explicit `stw change resolve`, with command-local configuration. |
| Automatic sparse worktrees | Sparse checkout is [not covered by tests](docs/development.md) and is refused by `stw oplog undo --keep`. |
| Rule filtering by path glob | It belongs to the agent rules, not to a Git tool. |
| `stw change land --squash` | `land` stays fast-forward only. The tool offers the mechanics; the history policy is up to the people and the rules (D-20261221-12). |
| A top-level `stw absorb` | Removed. `stw change absorb` does its work in the worktree of a change and on your own branch; the old name exits 2 and names it. |
| A top-level `stw amend` | `stw change commit --amend`, `stw change absorb` and `stw change rewrite` (reword) cover it inside a change (D-20261221-13). |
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

Decided work without a milestone: branch interop (D-20261220-48 to -51): a bound remote branch with lease, `stw change import` of a branch or pull request, a pull request layer and stack publish. Not built.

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
