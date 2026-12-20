# SourceSteward roadmap

`stw` is experimental. This roadmap states what comes next and in which order. It is a plan, not a promise.
Only the next milestone is binding. Later milestones are planned and may change.

Last reviewed: 2026-12-20 (main at `01ec74a`, after [PR #77](https://github.com/wstein/sourcesteward/pull/77)).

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
| 0.6.x | next | Close acceptances | The open `needs-live-acceptance` issues ([#3](https://github.com/wstein/sourcesteward/issues/3), [#4](https://github.com/wstein/sourcesteward/issues/4), [#5](https://github.com/wstein/sourcesteward/issues/5), [#9](https://github.com/wstein/sourcesteward/issues/9)). The ref-drift rule of the recovery commands belongs to [#5](https://github.com/wstein/sourcesteward/issues/5): a recovery that resets an existing ref refuses and keeps the newer value (`stw sync restore`, `stw oplog undo`, `stw tidy restore`; integration tests exist). Status 2026-12-20: #3, #4, #5 and #9 are still open. Work on 0.7 and 0.8 content ran in parallel (see the changes table). | Each label is removed or the open rest is named. |
| 0.7 | planned | Working model and stack | A short working model for people and agents on top of Git ([#38](https://github.com/wstein/sourcesteward/issues/38)). Selecting hunks for a commit without staging ([#39](https://github.com/wstein/sourcesteward/issues/39)). `stw restack apply`: conflict-free, compare-and-swap per ref, backup refs, `range-diff` of the result; undo through the operation log; the stack input contract from [#9](https://github.com/wstein/sourcesteward/issues/9). Status 2026-12-20: hunk selection ([#39](https://github.com/wstein/sourcesteward/issues/39)) is closed; `stw restack apply`, `stw undo` and `stw redo` exist (`redo` moved into 0.7, D-20261215-02); `stw change` (change instead of branch as the unit of work: start, save, prepare, commit, absorb, land, publish, abandon, reopen, purge, show) is the working model of [#38](https://github.com/wstein/sourcesteward/issues/38) (D-20261213-01, D-20261214-06, D-20261214-09; spike accepted, port in PR #77). Issue #38 stays open. | The owner sees all three live on a real task: a commit made from hunks without staging, a restack of a real stack, and an undo. Restack acceptance also covers abort and a ref that moved after planning. |
| 0.8 | planned | Evidence | Stable identity of a change across rewrites ([#40](https://github.com/wstein/sourcesteward/issues/40)), deferred from 0.7 until the Gerrit and STB discussion is done. Direction (owner, 2026-11-28): an evolution graph recorded in refs is the source, a resolver matches rewrites made outside stw, and a trailer is written only when a commit leaves the repository; a spike (`spikes/stw/change-identity/` in whr-anchorage) comes first and decides what is built. The earlier trailer spike ([whr-anchorage#53](https://github.com/wstein/whr-anchorage/pull/53)) is merged in the workspace; the lookup is `stw change show ID-or-hash` (D-20261215-01), built in [#72](https://github.com/wstein/sourcesteward/pull/72) (merged), which supersedes the Rust draft [#42](https://github.com/wstein/sourcesteward/pull/42) (closed). Status 2026-12-20: the change ID (`Stw-Id` trailer, changes under `refs/stw/changes/<ID>/`, D-20261214-01, D-20261220-12) and the local review per change and patch set (`stw review`, `refs/stw/review/`, local only, D-20261217-07, D-20261219-01) with CLEAR carried over a pure rebase exist in main; [#40](https://github.com/wstein/sourcesteward/issues/40) and [#8](https://github.com/wstein/sourcesteward/issues/8) are open and their decisions are not recorded. The local CLEAR receipt contract ([#8](https://github.com/wstein/sourcesteward/issues/8)): schema, binding to head and repository, reviewer trust. `stw prove` and `stw review carry-over` without GitHub. Then the push and workflow policy in Rust. | The decision on #40 is recorded: built, or dropped after the Gerrit discussion. The decision on #8 is recorded. A receipt is verified across the host and the reviewer environment. |
| 0.9 | planned | Conflicts | Deferred conflict resolution, without in-memory rerere. Conflicts are stored as a formula per path like jj (D-20261220-21, -30, -31): a rebase of a change does not fail on a conflict, conflicts live on detached change heads and `land` and `publish` refuse an open conflict (D-20261220-22, -29). `stw change resolve` uses Git rerere through `-c` only (D-20261220-23). Conflict handling is planned before the rest of 0.9, right after the data-store spike (D-20261220-25); spike K1 is accepted (D-20261220-41), conflict records are in [PR #78](https://github.com/wstein/sourcesteward/pull/78) (open). `stw inspect --blast-radius`. A guide for handing a conflict to an agent. Issues [#2](https://github.com/wstein/sourcesteward/issues/2) and [#10](https://github.com/wstein/sourcesteward/issues/10). | A real conflict is resolved over two stack levels, including the formula view of a conflicted change. |
| 1.0 | planned | Stable | All commands accepted. JSON schemas frozen and documented. Linux and macOS tested. One full mutation run. Security findings triaged. | The documentation states the compatibility promise. |

## Not planned

| Idea | Reason |
| --- | --- |
| A repository model of its own (jj style) | Decision of 2026-11-11: Git stays the model. Functions such as undo and conflict handling are added to `stw`. |
| In-memory rerere in the replay | Decision 7 of the [migration plan](docs/migration-plan.md). Git's rerere works during resolution without `stw`. |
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

Decided work without a milestone (owner decisions of 2026-12-12 to 2026-12-20; the owner assigns the milestone):

| Work | Decision | Status 2026-12-20 |
| --- | --- | --- |
| Claims: role and Git name per claim, `stw claim --prune`, writing commands refuse while another agent holds the claim | D-20261220-46, -47 | Claim record, `--prune` and `--steal` in main (PR #77); refusal of writing commands on a foreign claim not verified. |
| Work item and topic fields on a change (`--wi`, `--topic`) | D-20261220-52, -53 | In PR #78 (open). |
| `stw watch --changes`: local events of changes, no network, no `gh` | D-20261218-08, D-20261220-64 | In review. Topic events and viewer grouping follow as separate changes. |
| Topic object: ordered changes, branch `topic/<slug>` coupled 1:1, rewritable with a lease | D-20261220-67 to -71 | Not built. |
| Shipping: `publish <selection>` (branch and PR) and `land <selection> --ci` (wait for checks, fast-forward, push) | D-20261220-58 to -62 | `stw change publish` and `land` exist; the spike `spikes/stw/ship/` is landed, live acceptance is open. |
| Branch interop: bound remote branch with lease, `stw change import` of a branch or PR, PR layer and stack publish | D-20261220-48 to -51 | Not built. |
| Data store `refs/stw/data` (JSON per entry, records of landed changes, 13-character change ID) | D-20261219-11, D-20261220-11, -12 | Spike accepted (D-20261220-34); product not built. |

Open for the owner: whether using GitButler crates or the `but` binary is a Competing Use under its license (FSL-1.1-MIT; a legal question) and whether GitButler becomes a supported target. Sources: [Cargo.toml](https://raw.githubusercontent.com/gitbutlerapp/gitbutler/master/Cargo.toml), [LICENSE.md](https://raw.githubusercontent.com/gitbutlerapp/gitbutler/master/LICENSE.md).

Open owner questions after the review of 2026-12-20:

1. Milestone for the table above, and whether 0.6.x stays next while 0.7 work continues. Recommendation: keep 0.6.x next, record the table as 0.7 (change model, claims, topic, shipping) and 0.8 (data store, branch interop).
2. Principle 3 and [what `stw` does not do](docs/what-stw-does-not-do.md) state no writing to GitHub; `publish` pushes a branch and the shipping decision names a pull request. Recommendation: limit principle 3 to comments, ready marks and merges, and name `git push` and PR creation as the exception.
3. Decisions on #40 (built through the change ID, recommendation: close as built) and #8 (local review storage exists, receipt contract open).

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
| 2026-12-20 | 0.6.x, 0.7 and 0.8 carry a status line; the order is unchanged. 0.7 now records that `stw change`, `stw undo` and `stw redo` are built and that `redo` moved into 0.7. | D-20261214-06, D-20261214-09, D-20261215-02. Work on the change model started before 0.6.x closed. |
| 2026-12-20 | 0.8: the lookup of #40 is built (#72 merged, #42 closed); the change ID form and the local review storage are listed as built. | D-20261215-01, D-20261214-01, D-20261217-07, D-20261219-01. |
| 2026-12-20 | 0.9: conflict handling is described as conflict formulas on change heads and planned before the rest of 0.9. | D-20261220-21, D-20261220-25. |
| 2026-12-20 | Seven decided work packages listed without a milestone; three open owner questions added. | The milestones stay the owner's. |
