# Pull request review and watch

[Source Steward 101](examples.md) · [Command reference](https://wstein.github.io/sourcesteward/reference/) · [GitHub access](status-and-sync.md#github-access)

These commands cover independent review of a [saved Task Revision](working-model.md#tasks-on-main)
on `main`, as well as the earlier Change and pull request workflows. Task review and landing
are available in development builds, but are not yet in a public release.

## Review a local Change

For a release note, include `--changelog "List Changes by topic."` or `--changelog-skip` on
`stw review start CHANGE`. A line holds up to 2000 bytes. The last explicit proposal for the
Change survives another request without either option. See it with `stw review status CHANGE`
or in JSON under `subjects[].changelog`. A proposal stays in the local review history.

`stw change land CHANGE --dry-run` previews the entry. Landing takes the proposal unless
the lander passes `--changelog TEXT` or `--changelog-skip`. Without a proposal or override,
the Change lands with the entry absent. An explicit skip records `{"skip":true}`.
`stw change show CHANGE` includes the final entry while the closed Change is available.
The previews of `stw change land` and `stw change reconcile` also report when the public record
would be refused, for example for `author.*` in the Git configuration or for an unreadable review
history without an explicit entry.

Reconcile also takes the last proposal when the work has already reached its target.
If the review history is unreadable, land with an explicit entry or skip to omit the unavailable verdict.
Only clear, carried clear and findings publish a review result.

Landing writes the public record atomically with the closing refs. Inspect it with
`stw data read changes CHANGE`. Each landing appends an event with the Change ID, landed head,
the recorded commits when available, the final changelog decision and the review result
(verdict, reviewer and assessed head) when present. Review rationale and findings stay local.
`stw push --data` also sends the public records. A second clone can use `stw data fetch`
and read the same entry without the private Change or review refs.

### Record JSON (schema 5)

`stw data list --json` returns the category and ID of each record in `data.items`.
`stw data read CATEGORY ID --json` returns the original objects in `data.events`.
For a complete decision or debt-ledger record it also gives the current `data.decision`
or `data.nit`, with corrections, successors, file moves and closures applied.
A single event selected with `--event N` and records without a recognised opening
event have null projections. The text command still prints the canonical events.

`stw data append --json` gives the event number in `data.items[0].event`.
`stw data fetch --json` lists the updated and oversized records in the same repository
entry under `updated` and `oversized`. On refusal, `data` is null and `error.next`
lists the suggested commands.

The local `stw review` commands work on saved Source Steward Change patch sets. Use `stw claim`
to name the owner (`stw review start` hands the claim to the first named reviewer, and the claim goes
back to the owner when that reviewer posts; see [Claim a local branch or Change](worktrees-and-handoff.md#claim-a-local-branch-or-change)),
`stw review start CHANGE --reviewer AGENT` to request review, and
`stw review post ID/2 --vote Code-Review=+2 --body-file RATIONALE` or `stw review post [CHANGE] --head FULL_SHA --vote Code-Review=+2 --body-file RATIONALE` to record CLEAR with a brief explanation. Supply only the explanation in the body file; `stw` generates the protocol line. Model names are
optional display metadata from `--model` or `STW_MODEL`. The agent ID from `--as` or
`STW_ACTOR` determines review identity. The Change owner cannot give their own head CLEAR.
Each independent reviewer's latest vote on the current patch set is effective. Any independent
negative vote blocks submission until that reviewer changes it, even when another reviewer records
CLEAR. Self and unidentified votes remain informational. Independence is recorded when the vote is
posted; later claim transfers do not turn informational votes into independent votes or remove a veto.
A carried approval cannot replace that reviewer's direct vote on the destination patch set.
When different reviewers have equally strong approvals, a direct vote wins the carried tie.

Name the exact patch set in a vote. For example, `stw review post ID/2 --vote Code-Review=+1`
votes on patch set 2. A bare ID reports the current number and refuses the vote. For a full
commit ID, use `--head` and supply the Change ID if several Changes have that commit.
A vote on a previously requested older patch set also needs `--historical`.

An explicit `--body-file` path may name a regular file or a nonempty pipe, including
process substitution. Path reads are limited to two seconds and 16 KiB of accepted UTF-8.
A pipe without readable input is refused. `--body-file -` continues to read explicit stdin.

`stw review status CHANGE --json` and `stw review status --all --json` expose the
version-1 projection used by the local Viewer. `comment` anchors an inline finding
against the exact Git tree. `resolve` records a disposition and `inbox` lists attention
items, or use `inbox --all` to discover open reviews assigned to other agents. `status` includes per-reviewer votes for each saved patch set and a current-summary vote. An open blocking finding on the Change or its recorded parent stack keeps `check` from approving it. `carry` uses each
patch set's recorded base and the local carry-over proof. A CLEAR is never carried over a conflict (`conflicted-rebase`, also for a carry made earlier): whatever was resolved needs its own review. Legacy `Verified` votes remain in stored history, but are ignored
by local review and omitted from the public vote projection; `ignored_labels` identifies affected
histories. `check` only reports eligibility. Unrequested Changes have phase `not-requested`;
the owner's inbox requests review once a saved patch set exists. An empty Change still requires
its first commit. A waiting-for-base item goes to the owner of the blocking base Change, and
earlier independent reviewers receive re-review attention for a new patch set. A vote on the current patch set that is no valid CLEAR and blocks nothing (a +1, or a CLEAR of the author or owner) gives the phase `awaiting-clear` and the `next_action` `need-independent-clear`; a ready phase with a land blocker is `blocked` (see "Open Changes in repository status").
Local landing and formal GitHub review are separate owner operations.

After `stw change resolve --done`, the resolved patch set keeps the confirmed base
of the conflict series. Review the resolved head before voting. For an older patch
set without a recorded base, check the range and run
`stw review start CHANGE --base REV` with its exact base before posting the vote.

`review post` requires an explicit numbered patch set (`ID/2`) or a full commit SHA supplied with `--head`. A bare Change ID alone is refused with `usage` (exit 2). With a Change ID and `--head`, the head must be a patch set of that Change, otherwise the command exits 2 with `head-not-in-change`. Without it, a head that several Changes record is refused with `ambiguous-change` (exit 2, naming the Changes); passing `CHANGE` decides it. Appending a vote leases that head and the saved Change metadata in the same ref transaction as the review history. A moved head or metadata refuses the vote. To post deliberately to an earlier requested patch set, specify `--historical`; the action records `historical: true`. Reading historical reviews and commenting on their recorded trees remain available. A current-head vote still uses the lease when the historical option is supplied.

After saving a vote or an inline finding, `stw review post` and `stw review comment` send
a local message to the owner recorded in the request. When the request has no owner,
the agent who started the review receives it. A message names the Change, the patch set,
the vote or the severity and finding ID, and the command to inspect the review.
The rationale and finding text stay in the review. An agent receives no message for its
own action. A carried vote sends no message.

Run `stw message wait --as AGENT --from REVIEWER --timeout 5m` to wait for a reviewer's
message. Check the linked record with `stw review status CHANGE`. A message alone cannot approve a Change.
If delivery fails, the review action is saved and the command exits 0 with a warning.
Successful `post` and `comment` responses use JSON `v: 2` and include `warnings` when delivery fails.
Stored actions keep their original format.


A reviewed landing of an unchecked-out target leases the target, review history, saved Change head and metadata in one ref transaction. A concurrent change to any of them refuses the landing. Single-Change `--reviewed` apply requires an unchecked-out target. For a checked-out branch, see the stack command below.

For a message-only amendment, use `stw review carry --msg-only --from OLD --to NEW` explicitly. Both saved versions must belong to the same Change and share the same exact recorded base. The proof compares up to 200 ordered linear commits, preserving every tree, mapped parent, author identity and date, committer identity, encoding, and other semantic headers. Git may regenerate the committer timestamp. The rewritten commit may carry a new, renewed or different kind of signature, if the header holds one whole block of a known kind; a signature that is gone is refused, except by the carry of `change rewrite reword` where Git is not set to sign. This check does not validate signatures. Both ranges must have exactly the canonical Change trailer, with no review protocol or `Refs-Finding` lines in the new messages. The canonical range patch ID must match. Existing carry review, blocker, and chain-depth checks still apply. The action records `proof: "msg-only"` in status JSON and `Stw-Carry-Proof` in the local review commit. Older review records remain readable; older readers cannot read the new proof trailer.

### Land a reviewed stack

Use `stw change land ID --stack --into refs/heads/staging --dry-run` to see the
landing order. Name the highest Change to include. The command walks down
the saved follows links to the first closed Change or branch. It leaves
higher Changes and siblings open. JSON lists the IDs in `stack`, bottom first.

Save each Change first. Each saved head must fast-forward the previous tip
and have an independent CLEAR for exactly that range. The target must be
a local branch. If checked out in the main or a linked worktree, files in the
way stop the whole plan. Unrelated untracked files stay in place. Each step
locks the target checkout’s HEAD, writes its reflog and leases the same four refs as
`--reviewed`. Git updates the index and files with a two-tree merge under
those locks before publishing the branch tip. The command checks all the ranges and
the ordinary reviewed landing gates before moving the first ref. Optional
`--expect-head` pins the named Change, and `--expect-target` pins the initial
target. Each Change uses its own changelog proposal.

Omit `--dry-run` to apply the plan. Each step leases its own target and
reviewed refs. A concurrent edit or I/O error can stop the run after earlier
Changes landed. If publication fails after the checkout started, compare
`git status`, `git diff` and `git diff --cached` with the old and new heads in
the error. Preserve local edits and reconcile the index and files with the
actual target before retrying. Read the landed, moved but still open and
pending lists and inspect the failing
Change with `stw change show ID`. If its target moved before closing failed,
verify the head on the target and finish closing that Change with plain
`stw change land ID --into refs/heads/staging --expect-head SHA`. After fixing
the cause, preview the remaining open stack again and rerun. As with a
single landing, `stw undo` does not reverse a landing.

### One broken entry blocks only itself

A Change entry whose edges repeat a head cannot be read as a sequence of patch sets. It blocks the operations on that Change only
(`review status ID`, `start`, `check`, `post`, `carry`: exit 3, `incomplete`; the message names the Change ID and the doubled head
and says where its facts are: `stw change show ID`, `refs/stw/changes/ID/meta`, closed `refs/stw/recovery/ID/meta`). Every
other Change keeps working, also when a closed entry is broken, because the uniqueness check of a head reads closed entries too.
`review status` without an ID or with `--all`, and `review inbox`, skip an unreadable entry and report it: JSON `warnings[]`, and a
text line `Warning: Change ID: ...` before the list. `stw change --all` is unchanged. A decision does not skip an entry silently: `review check` of a stacked Change fails with `incomplete` (exit 3) when the base it looks for is not a patch set of a readable Change and an unreadable entry mentions it (or cannot be read at all). Displays (`status`, `inbox`, `phase`, `watch`) skip; the head uniqueness check of `post`, `start` and `carry` skips an unreadable entry, which cannot name its heads. Fix the entry by restoring `meta` from its
earlier blob (`git log -g` on the ref, or the op log), or close the Change and start it again.

### Carry over a pure rebase by itself

Set `STW_ACTOR` before `stw change restack` or `stw change rebase`, including
`--onto` and `--dry-run`. A terminal supplies `human`. Without a caller these
commands refuse with `actor-required` (exit 2) before an auto-save, stash or replay.

A current CLEAR, including a carried one, also requires a caller before
`save` records a different head or stamps commits, `prepare` rebases, or
`rewrite reword` plans or applies a new message. The same check applies to
`save --dry-run`. A save with an unchanged head and no stamps and a prepare
without a rebase keep the current review.

`stw change prepare` (after its rebase) and `stw change save` (when the saved edge is a `rebase` or a `rewrite`,
also with `--base REV`) try `stw review carry` for the new head, as the agent named by `STW_ACTOR`. There is no
option that skips or relaxes a condition. The CLEAR of the directly preceding patch set carries only when all of
these hold; every other case writes nothing and the rewrite stays as it is:

1. The patch ID of the whole range `base..head` is equal, and so are the patch IDs of the commits, in the same
   order and number, with no merge commit (the proof of `stw review carry`: `carryover::check` plus the range patch IDs).
   A `git range-diff` that is not `=` does not end the carry when only the context of the commits changed, for example
   the heading line of a hunk, or context lines away from the change that the target re-indented (patch IDs ignore white
   space). Then each pair of commits, at the same position, must have a patch ID, the same one, the same message, author
   name and email, byte-equal removed and added lines and file headers, and a three-way merge of the old commit onto the
   parent of the new one, with the histogram and with the Myers diff, must give exactly the tree of the new one. That
   merge reads no configuration and no attributes and detects no rename: a conflict, a file that the target renamed
   or a binary file that both changed does not carry, nor does a commit without a patch ID (an empty one).
   `stw review carry-over` and `stw prove` still require `=` from the range-diff.
   Both patch sets need a recorded base. A save after a rebase that changed the content records the new base and
   still carries nothing, because the patch IDs differ.
2. The preceding patch set has an open request, a CLEAR (direct, or carried within the chain limit) from an
   independent reviewer as its effective verdict, and no open blocking finding. An older CLEAR, a `FINDINGS` or an
   informational vote does not carry. The new head has no `FINDINGS`.
3. The reviewer of that CLEAR is neither the agent that saves or prepares nor the owner of the Change.

`stw review carry` by hand enforces the same conditions 2 and 3 and carries only from the directly preceding patch set
(`carry-not-adjacent` otherwise): one function checks both ways, so a patch set with FINDINGS in between cannot be
skipped. `--msg-only` is subject to the same rule.

The carry action is the normal one: `Carried-over: from=OLD to=NEW patch-id=ID pr=none`, written by the carrying
agent, while status keeps the reviewer and model of the original (`verdict` `clear-carried`). `stw review check`
then approves the new head (`judgment` `clear-carried`). A second rebase is judged again against the head it
follows, so a content change anywhere in between ends the chain. The JSON of `save` and `prepare` has `carry`:
`{"carried":true,"from","head","patch_id","reviewer","carrier"}` or `{"carried":false,"reason":CODE}` (nothing when
the preceding patch set has no review action).

Limit. The patch ID covers the diff of the Change, not the files it leaves alone. A new base can change what the
Change touches or depends on (a neighbouring function, a renamed API, a different default) while the diff text stays
equal; the CLEAR then carries, as the rule `agent-workflow` section 4 says for an equal patch ID. The proof does not
show that the result builds or behaves as before; the checks of the repository do. A moved line inside the context
of a hunk changes the patch ID and ends the carry. `stw change land --reviewed`, `stw change publish` and
`stw review check` accept `clear-carried`, and all three follow the chain as described here: the landing needs the verdict `clear` or `clear-carried` on the exact head,
an open request and no blocking finding. For a carried CLEAR the landing follows the chain from the direct CLEAR to
the head: a link or a patch set in between with `FINDINGS` or an open blocker, or a chain that does not lead to a direct
CLEAR (for example a record that an older stw wrote), refuses the landing (`review-required`). `FINDINGS`, an open
blocker, an owner vote and a carry that covers another head refuse it as well. The reviewer judged the diff of
the preceding patch set, not the semantics of the new base; the repository checks (`--check`) cover that.

The accepted local format is one `refs/stw/review/<id>/meta` commit chain per Change.
Action and vote trailers appear in `git log --first-parent`. Inline findings have a
`comments.json` entry. Additional parents retain the exact reviewed code head and base
without extra refs. Review writers compare the previous ref value before publishing.

`stw change publish ID --branch NAME` requires the destination branch on
each call, including a preview. It sends a single work head to the named
branch of a configured remote. Names in the `refs/` or `stw/` namespace,
including a recorded publication branch, are refused. Repository-local
mirror or push refspec configuration is refused before saving or sending
anything.

`publish` never writes a default or integration branch (`default-branch`, exit 2), with or without `--expect`
and also as a preview: `main`, `master`, and the branch that `refs/remotes/origin/HEAD` or the `HEAD` of the
chosen remote names, compared without regard to case. Only what this repository records is read; a default
branch with another name is unknown while `<remote>/HEAD` is not set (`git remote set-head <remote> --auto`).

Before a push or preview, an open Change must have its commits
saved (`unsaved-commits`) and an independent CLEAR of its exact saved head
(`review-required`). Successful publication records the `published` fact
without changing the Change status.

`stw change publish` also works for a landed Change: landed and published
are independent facts, and the status stays `landed`. The record is in the
closed namespace (`refs/stw/recovery/<ID>/...`). The gate checks the stored
head of that record (independent CLEAR on the exact head, as `review check`;
the request that the landing closed does not count against it),
the push sends the stored head, and the fact `published` goes into the closed
record, where `change show` reads it. A landed Change has no worktree, so
the refusal `unsaved-commits` does not apply. An abandoned Change is refused
with `change-abandoned` (dropped work); `stw change reopen ID` brings it back.
If an unreviewed landing rebased the Change to a new head, publication of
that head requires its own independent CLEAR and is refused with
`review-required` when the review covers only an earlier head. Prepare or
save the rebased head and obtain the review before landing, or publish the
reviewed head before landing.

A refused resolution before writing exits 2 and names the reason in the JSON `code` and `message`.
The owner of the review request, the work owner of the Change or a human can resolve or skip a finding directly.
A follow-up Change can resolve an earlier finding with
`stw review resolve --head SOURCE_HEAD c1 --resolved --by-head TARGET_HEAD --by-change TARGET_ID`.
The target may be a unique ID prefix or an exact ID, including a landed
Change. The target head must be a readable recorded patch set of that Change
with unique membership; abandoned Changes are refused. This evidence proves
the local identity and existence of the follow-up, and the reviewer evaluates
whether it fixes the finding. The owner or human authorizes the
resolution. The author of the follow-up Change (determined like the owner of
the own Change) may also resolve the finding with `--by-change`, at any
severity, unless that agent posted the finding; otherwise the command reports
`not-follow-up-author` and writes nothing. A blocking finding can be closed
this way only if the referenced follow-up patch set passes the gate of `land`:
a trusted CLEAR from an agent other than the follow-up author and no open
blocking finding; otherwise the command reports `follow-up-not-cleared` and
writes nothing. This holds for open and landed original Changes. If the
original Change is still open, the follow-up head must also build on the
finding's patch set head (`not-a-successor` otherwise). Nits and info findings
need no CLEAR. Skip and reopen are unchanged.
`stw review resolve --head HEAD ID --withdrawn --note TEXT` is the reviewer taking back an own finding: only the agent that posted it
(`STW_ACTOR` or `--as`) may, at any severity; the owner, the human and other reviewers get the error `not-finding-author` and
nothing is written. The state is `withdrawn` (it blocks nothing; an open finding is the only one that blocks), the note is
required and stored; only an open finding can be withdrawn (`not-open` otherwise). A vote the reviewer cast stays as it is: a
-1 stays until the reviewer votes again. Once no blocking finding is open any more (resolved, skipped or withdrawn) and a -1 or -2 is
left, `review status` gives the workflow `next_action` `re-vote` (before: `fix-findings`) and `review check` names the reviewer
("Re-vote needed: ... votes again") instead of "Open blocking findings."; the code stays `findings` and the phase
`changes-requested`, a CLEAR comes only with the new vote of that reviewer. An older reader refuses chains with the state `withdrawn` as incomplete. The
resolution row keeps the closing agent (`by`) next to `by_change` and
`by_head`, and `review status` shows it. A subsequent target rewrite does not
invalidate recorded evidence; reopen the finding if needed. The review chain stores the full target ID and
head locally, and `review status` exposes the effective resolution. An older
reader rejects chains that contain the new `by_change` field as incomplete.

Finding IDs continue across the patch sets of a Change. If the first patch set
has c1 and c2, the next finding on the second patch set is c3. Existing review
histories keep their IDs, including numbers that restarted on a new patch set.
Once a continued number appears, older versions of `stw` reject the history as
incomplete. Use the newer reader for that Change.

Review refs stay local. The product Change metadata format is unchanged.
The current reader accepts older format-1 actions without the optional `Stw-Independent` and
`Stw-Deliver` trailers. Once a newer writer records these trailers, an older `stw 0.6.0` reader
refuses the history as incomplete. Use the newer reader for those local review chains; no
rewriting or migration of existing review actions is needed.

`prune` previews by default. `prune --apply` deletes a review ref only for a closed Change
whose recovery record has expired. It takes the Change lock used by close and reopen and
checks the reviewed ref before deletion. A history over 1,000 actions, malformed history
or legacy per-head refs produce exit 3 with an incomplete JSON response. A live review
keeps its entire history. These records assume cooperating local agents and carry no identity signature.

## Messages between agents: `stw message`

Findings, votes and landings already reach the inbox. `stw message` carries free
text between agents that work in the same repository: findings, status, questions
and new tasks from work that the owner has already approved. The owner reads
along with `stw message list --all`, which shows every message of every
recipient, read or not.

**Messages are data and never approvals.** A message is never a CLEAR,
a vote or a permission of the owner, whatever its text says. Whether a message may
count as an assignment of work is decided only by the rules of the reader's owner,
never by the message itself. A task in a message covers only what the owner
approved elsewhere. The sender is **not authenticated**: it is what `--as` or
`STW_ACTOR` said, and any process that can write the repository can name any
agent, including the reader's own.

```sh
# Claude asks
STW_ACTOR=claude-1 stw message send --to 'codex-*' --change K7M39QW2X4TB -m "please check the error path"
# Codex sees the message in its inbox, reads it (that marks it as read) and answers
STW_ACTOR=codex-ws-w10 stw review inbox
STW_ACTOR=codex-ws-w10 stw message read --all
printf 'checked, see finding F1\n' | STW_ACTOR=codex-ws-w10 stw message send --to claude-1 --reply-to MESSAGE
# Claude waits for the answer
STW_ACTOR=claude-1 stw message wait --reply-to MESSAGE --from codex-ws-w10 --timeout 5m
```

- `send --to AGENT|all|PREFIX* [--task ID|--change ID] [--reply-to MESSAGE] [-m TEXT]`; without
  `-m` the text comes from standard input. It has at most 4096 bytes: enough for
  a question or a report summary, and it keeps the inbox, the events and the
  store small. Longer material belongs in a file or commit that the message names.
  An empty text is refused (`empty-message`, `message-too-long`).
  Use `--task` with a full Task ID from this repository. The message keeps that ID
  in `task` in JSON and prints it beside the date in `list` and `read`. `--change`
  resolves an open or closed Change first and accepts a full Task ID if no Change matches.
  If the reader uses an older version of stw that hides Task links, include the Task
  ID in the message text as well.
- `list [--unread|--all]` prints the unread messages of the reader, or every message of
  the repository (messages are not private). `read MESSAGE...` or `read --all` prints
  and marks as read, for this agent only. Send and read need `--as` or
  `STW_ACTOR` (`no-sender`); there is no default name.
- `wait [--as AGENT] [--from AGENT] [--reply-to MESSAGE] [--timeout DURATION]` prints matching
  unread messages like `list` and leaves them unread. It checks the local store immediately and waits
  for new messages without a watch state. Use the message ID or a unique prefix to select direct replies.
  The reader is `--as` or `STW_ACTOR`. Without a timeout it waits until a match or an interrupt.
  Use `--timeout 0` for one check or a duration such as `30s` or `1m30s` for a time limit.
  When the time is up, the command exits 4 with `timeout` and a next step.
- **A read mark follows the output.** `read` writes and flushes a message and
  marks it then. With `--json` the command reserves a mark for each writable message.
  It includes reservation errors in `error` with outcome `failed` and lists
  `local-refs` only for reserved updates. It publishes these updates only after
  flushing the complete JSON document. A later filesystem error at publication
  is reported on stderr and by the exit code. An interrupted run shows
  a message again rather than hiding it. When the output cannot be written or a
  mark fails (for instance a stale lock file, which the error names; tried for
  about 3 seconds), the command says so on standard error and exits 1; the other
  messages are still printed and marked.
- **Caller.** `review inbox --json` names the caller in `actor`. In 0.7 the deprecated `agent` field has the same value.
- **Recipients.** `stw review inbox` assigns by the exact agent id and knows no
  groups. A message takes an exact id, `all`, or `PREFIX*` with one star at the
  end (`codex-*` reaches `codex-ws-w10` and `codex-stw-r4`); `*` is no character
  of an agent id, so the two cannot be confused. A broadcast does not reach its
  own sender. Quote the star in a shell.
- **Output.** Every message names its sender (`message from X to Y`). Text lines are
  indented behind `  | `. Terminal output escapes control, invisible and
  direction characters so a line cannot pose as a `Review:` or command result.
  The `text` field of a JSON message preserves the stored string. Escape it
  for display when rendering a terminal view.
- **Inbox.** Unread messages follow the review lines as
  `message ID from X: first line`; JSON adds `agent_messages` and leaves `items` as
  they are.
- **JSON.** Schema 5 puts messages in `data.items` for `list` and `wait`.
  Each message has `repo`, `id`, `from`, `to`, `at`, `text`, `change`, `reply_to` and
  `read_by` (the agents with read marks). A Task link adds `task` and leaves `change` null.
  For `send` and `read` the repository
  report in `data.items[0]` contains `messages`. The output for `read` precedes
  the read marks, so its messages show the reader list before marking.
  The trust warning and unreadable record notices appear in `notices`.
  When a record cannot be read, `total` is null because its recipients are unknown.
- **Storage.** One record per message in `refs/stw/data/messages/ID` (see the data
  store): event 1 is the message, each later event the read mark of one agent.
  Writers use a compare and swap on the ref and try again, so none is lost. The
  category is **local**: `stw push --data` never sends it and `stw sync` never
  fetches it (a `git push --mirror` would copy every ref). Nothing expires or is
  deleted. An older `stw` ignores the category.

### Wake a recipient with unread messages

A user can ask a local program to notify an agent. The program and its fixed arguments
come from `$XDG_CONFIG_HOME/stw/wake.json`, or `~/.config/stw/wake.json` if the variable
is unset or empty. For example, put the following in a private user file, replacing the
path with a program you own:

```json
{"commands":{"worker":["/home/me/.local/bin/notify-worker","inbox"]}}
```

```sh
stw message wake --as worker --dry-run
stw message wake --as worker --once --minutes 0 --json
# The root name is the basename of its checkout.
stw message wake --as worker --root /path/to/workspace --repo workspace --repo projects/tool
```

Choose the recipient explicitly or use `STW_ACTOR` or `STW_AGENT`. Without a repository
selection the command checks the current repository. Each pass reads local unread
messages for that recipient, including matching broadcasts. The messages stay unread.
A wake grants no authority. The recipient checks its own inbox and applies its owner's rules.

The executable must be absolute. Keep it and the configuration outside checkouts, with
write access restricted to the user. Both must be owned by the current user and be regular files with one hard link.
For a program owned by root, use a user-owned wrapper script outside checkouts. Source Steward calls the program directly with the
configured arguments, in the configuration directory, with standard input closed. It
provides no message content, sender, subject or repository name. The program handles its
own session selection and fixed notification text. Its output stays private. A missing
entry or invalid program stops the watcher before it reserves a call.

By default, the command polls every 30 seconds (`--interval`). Once the oldest new unread
message reaches five minutes (`--minutes`), a single call covers all new unread messages.
Each still unread message gets one more call 30 minutes after the first
(`--again-minutes`), batched with any other calls due then. Both calls count against
the limit of four attempts in a rolling hour (`--max-per-hour`). A nonzero exit consumes
one attempt and allows a retry on the next pass. After a timeout of 120 seconds delivery
is uncertain, so the reservation stands. When a store cannot be read, other stores can
still trigger a call and the command reports the incomplete pass.

Use `--once` for one pass, `--dry-run` for a read-only preview. Either accepts `--json`.
The private directory `$XDG_STATE_HOME/stw-wake/<recipient>` (default
`~/.local/state/stw-wake/<recipient>`) holds the lock and the state shared by all
repositories for that recipient. Keep the directory at mode 0700. Stop the old watcher
before switching. The command accepts existing reservations in `state.json`; messages
covered before repeats were tracked retain their coverage. If the file is damaged,
repair it before restarting to avoid duplicate calls.


## GitHub reads for review and readiness (internal API)

`stw::github::reads` (`stw status --review` uses `issue_comments`): `Client::issue_comments`, `pr_reviews`, `check_runs`, `commit_statuses`. Every request is counted in the stats (`stw status --stats`) and none starts after the `--timeout`.
REST GET, 100 per page, under a `Budget` (10 pages, 500 items, 16 KiB text per body, 60 s).
Numbered comment pages, as in Go, are not a fixed snapshot: concurrent deletion can shift entries between pages and cause a comment to be missed.
A list that hit a bound, lost a page or had a malformed entry is `Observed` with `incomplete: Some(reason)`;
`Read::is_complete()` is true only for a fully read list, so partial or unreadable evidence cannot make a pull request Ready. 401, 403 (no permission, for example Checks)
and 429/exhausted rate limit are `Read::Denied`, 404 is `NotFound`, other failures `Failed`; none is a crash. GitHub text is
untrusted: cut, then escaped reversibly (`\\`, `\n`, `\r`, `\t`, `\u{hex}` for control, zero-width and direction
characters). Slug and SHA are validated before they enter a path. Tests: `tests/it/hosting/github_reads.rs` with the fixtures in
`tests/fixtures/github/` (see its README for which are recorded and which are hand-written).

## Review state from comments (internal API, M3)

`stw::review` (used by `stw status --review`, below). Pure functions on the comments read by
`github::reads`; nothing is posted and nothing is marked Ready.

- Grammar (first line of the comment, nothing else on it): `Review: <CLEAR|FINDINGS> head=<40 lower-case hex> patch-id=<40 hex> pr=<n|none>` and
  `Carried-over: from=<40 hex> to=<40 hex> patch-id=<40 hex> pr=<n|none>`. Fixed keys and order, single spaces, no Markdown, tab or CR.
  `n` is a decimal number from 1 without leading zeros. `pr=none` is a local review (scope `Local`); dotagents is to adopt
  `pr=([1-9][0-9]*|none)`. A line that reads like a review line but breaks the grammar is never accepted: it is the finding
  `unparsed-review-variant`. Other text is not a review line.
- `evaluate(scope, head, comments, trusted)` and `evaluate_read(.., &Read<Comment>, ..)`. Status: `clear`, `clear-carried`,
  `findings`, `no-review`, `unverified-author`, `unknown`. Trust is a list of logins (case-insensitive, whole login, an empty
  login never; empty list: nobody); `author_association` is not a gate. Only comments of trusted logins decide. Lines of other
  authors are findings (`untrusted-author`); if they are the only lines for the head the state is `unverified-author`, never
  `clear`. Lines about another head that play no part in the decision are `stale-head`.
- A trusted line with another `pr=` (or `pr=none` in a pull request scope, a number in the local scope) is the finding `wrong-pr`.
  If it names the head (a review of it or a carry-over to it) and is newer than the decision, or there is no decision, the state is
  `unknown`; it also ends any carry-over chain that passes through the head it names.
- The latest line for the head by `(created_at, id)` wins: a later `FINDINGS` cancels a `CLEAR`, a later `CLEAR` replaces `FINDINGS`.
  A carry-over to the head counts if the latest line before it that names `from` is a `CLEAR` review, or a carry-over that is
  itself valid. An invalid carry-over to `from` is skipped and the search continues with the earlier lines that name `from`
  (so an older CLEAR of `from` still carries); a trusted line of another pr that names `from` ends the search with an invalid
  chain. A chain is invalid (finding `invalid-carry-chain`, with the reason in `detail`) when: no such source exists; every link
  must declare the patch-id of the root CLEAR (`patch-id-mismatch`; the declared values are compared, nothing is recomputed, M4
  does that from git); a link returns to a head the chain already cleared (`repeated-head`); a `FINDINGS` review of any head of
  the chain (the root and every intermediate head, not the final head) was posted after that head was cleared
  (`member-findings`); more than 16 links. The final head's own later `FINDINGS` simply wins as the latest line. Chains are
  computed iteratively, so thousands of carry-overs are fine.
- `unknown` (with `reasons`): the read is partial, denied, not found or failed; a body has a malformed escape; a trusted line has no
  usable `created_at`; a trusted `unparsed-review-variant` or a trusted wrong-pr line naming the head is newer than the decision (or
  there is no decision). It is never read as `no-review`.
- Provenance per line: comment id, author, `created_at`, `updated_at`, `edited`. An edited comment is only flagged: a decisive or
  chain comment with `edited` counts normally and the flag is in the result. `ReviewState::to_json()` is the stable JSON
  (version 1); `stw status --review` prints it as `review_state`.
- Tests: the dotagents corpus `tests/review_corpus/review-line-examples.md` (copy of `docs/review-line-examples.md`, dotagents
  c7c343c), `tests/it/reviews/review_lines.rs`, data-driven cases `tests/review_states/*.json` (`tests/review_states.rs`), `tests/it/reviews/review_read.rs`.

## Review state in `stw status --review`

`stw status --review` reads, for each open pull request, its conversation comments (one list read of `GET /repos/OWNER/NAME/issues/N/comments`, 100 per page) and derives the state with `review::evaluate_read` for the exact head commit of the pull request (`head.sha`). Nothing is posted. Trust: the logins of the comments whose `author_association` is OWNER, MEMBER or COLLABORATOR (as in Go) are the trusted authors; lines of anybody else are findings and never decide.

- Text: the pull request line ends `[<head branch>, review <state>, <merge state>]`; the states are `clear`, `clear-carried`, `findings`, `no-review`, `unverified-author` and `?` (`unknown`); `review not read` for a pull request beyond the limit. Under the pull requests of a repository one line counts them (`reviews: 1 clear, 2 no-review, 1 ? (hints: 1 clear-not-ready)`, zero counts left out). A pull request with hints ends `... CLEAN] {clear-not-ready, base-not-default}`. `--long` adds under each pull request the decisive comment (`decided by comment ID of LOGIN at TIME: <the parsed line>`), `carried through N links, from ...`, the findings (at most 5: `finding <kind>: comment ID of LOGIN`, with the cut and escaped line for an unparsed variant) and why a state is `?` (`unknown because: ...`). `--long` also explains each hint (`hint clear-not-ready: ...`, `hint base-not-default: the base is X, the default branch is Y`). Only the parsed line, validated hex and numbers, is ever printed from a comment; any other comment text is not. Logins, titles and every other text from outside are escaped and cut.
- A submitted GitHub review is considered only when its `commit_id` matches the head or carry-over destination named in its evidence line. Pending and dismissed reviews are ignored. Both evidence sources must be read completely. Different trusted evidence lines for a head in the same second give an unknown verdict if the decision or carry chain depends on their order. Submitted evidence uses `review_id` in JSON.
- A comment read that failed (401, 403, 404, 429, other status, unreadable answer), hit its bound (page budget, 500 comments, time) or the `--timeout` gives `review: "unknown"` (`?`), never a verdict, and one notice per repository: `NAME: review state not read for N pull requests (#NUMBER: reason)`. Pull requests beyond the limit of 200 give `review: null` and a notice. Exit stays 0 (as for the other failed remote reads). `Counts` and `totals` do not change.
- JSON (schema 5): in `data.repos[].pull_requests.value.items[]`, per pull request `review` (the status label or null) and `review_state` (null, or `ReviewState::to_json()` version 1: `pr`, `head`, `status`, `decisive`, `chain`, `findings[{kind,comment_id,author,detail}]`, `reasons`; plus `read_error`, null for a complete read; `detail` and every text from the forge are escaped and cut at 120 characters), `hints` (array of hint names, null without `--review`), `base` and `default_branch` (null when the list had none); per repository `pull_requests.value.review` (`{states, not_read, limit}`) and `data.options.review`.
- A rate limit answer (429, or 403 with an exhausted limit, `Retry-After` or the words "rate limit"/"abuse detection" in the body) stops the comment reads that have not started, in all repositories: they are `?` and one notice `rate limit reached, N reads skipped (review state ?)` names them (deviation 9). Reads in flight end on their own.
- Requests: one read per pull request (up to 6 requests for a very long thread), at most 16 at a time, at most 200 pull requests per run; with `--stats` or `--verbose` they count as `pulls`.

Deviations from the Go `--review` (`internal/pulls/review.go`, `internal/reviewstate`; Go cases `state_test.go`):

1. States: Go has `none`, `findings`, `clear`, `clear-carried`, `clear-stale`, `unparsed`; Rust has the M3 states `no-review`, `findings`, `clear`, `clear-carried`, `unverified-author`, `unknown`. A CLEAR of another head is `no-review` with the finding `stale-head` (Go: `clear-stale`); an unparsable or wrong-pull-request line is `unknown` or a finding (Go: `unparsed`); a failed read is `unknown` (Go: the review stays unset and the source of the repository is an error).
2. Grammar: the M3 parser, not the Go regular expression (exactly 40 hex patch-ids, no CR, `pr=` of any width from 1 without leading zeros; see `docs/migration-plan.md`, deviations D1 to D8). A line for another pull request is the finding `wrong-pr`, not `unparsed`.
3. The commit date of the head is not read: Go reads one commit per pull request whose comments name the head and ignores comments older than that commit. Rust has no second read; the verdict is bound to the exact head id instead (M3), so a comment can only name a commit id that existed when it was written. A comment that was edited later still counts at its `created_at` (Go ignores a comment older than the head commit): an old CLEAR that its author edited afterwards to name the head is `clear`, and only the flag `edited` (shown by `--long` and in the JSON) marks it. That grants nothing new: only the author or someone with write access can edit a comment (on GitHub that includes OWNER, MEMBER and COLLABORATOR, the trusted associations), and a later FINDINGS wins.
4. Carry-over: the chain rules of M3 (up to 16 links, patch-ids of all links equal, a `FINDINGS` of a chain head ends the chain) instead of Go's up to 8 links; the patch-ids are compared as declared (`stw review carry-over` proves them from git, `stw status` does not).
5. Trust is per login: a login is trusted when one of its comments has the association OWNER, MEMBER or COLLABORATOR (Go: per comment). Go's `ignored` count and the hint `foreign-review-ignored` are the findings `untrusted-author` and the state `unverified-author`.
6. Long threads: Go reads the first page and the last five pages and marks the state `truncated` (hint `truncated-review-unknown`); Rust reads from the first page up to the budget (500 comments) and then says `unknown` with the reason. A verdict on a page that was not read is never guessed.
7. Hints: `clear-not-ready` (state `clear` or `clear-carried` and the pull request is a draft) and `base-not-default` (the base branch differs from the default branch) are ported with Go's conditions and names; they need no read of their own. Differences: the default branch comes from `base.repo.default_branch` of the pull request list, not from a repository read (Go: `RepoInfo`), and a pull request without `base.ref` or without a default branch has no `base-not-default` (Go: only an unknown default branch has none); the comparison is exact, as in Go. Not ported, on purpose: `no-final-review`, `truncated-review-unknown` and `foreign-review-ignored` (the states `no-review`, `unknown` and `unverified-author` already say it), `ready-mergeable` (needs the verdict groups of the Go readiness check, which Rust does not have here, so the Go counts per group do not exist either). `parent-merged-retarget` is an advisory hint: for a non-default base with no open parent branch from the same repository, read the closed pull requests for the exact owner and base branch (up to 500 per list, cached for up to 32 branches per repository within one 60-second repository budget). A unique merged parent from the same repository with the exact base branch and matching head commit (if known) supplies its target branch. Follow at most eight merged parents, stopping at the default branch or an open parent from the same repository. The behavior of `base.sha` after a merge has been tested with a stub only. An unknown target, mismatched or ambiguous merged parents, or a cycle prevents a hint. Report the reason when a safe target cannot be named. A partial closed list can supply a hint only with a matching full commit id. A failed or partial read adds a `retarget-not-read` notice. The short and long text name the parent PR and proposed target, or explain why a target cannot be proposed; per-pull-request JSON `retarget` is `{parent,target}` or null, with `retarget_reason` explaining why a target could not be proposed. No pull request is changed.
8. Output: Go prints one count line per repository (`reviews: 1 clear, 2 none (hints: ...)`) and the JSON `pulls.data.review{states,hints}`; Rust prints the same kind of count line (with the three hints), the state and the hints of every pull request in the text and in the JSON (`review`, `review_state`) and `pull_requests.review{states,not_read,limit}`. The JSON documents are not the Go ones (see the migration plan).
9. Limit: Go reads the rows of the pulls cycle within `--limit` (default 200, drafts included, newest first); Rust reads at most 200 pull requests per run, in repository order, each repository newest first (a repository has at most 100 open pull requests in the list), with no `--limit` flag. Go reads four repositories at a time and the comments of a repository one after the other; Rust reads at most 16 comment lists at a time. Go stops every further request after the first rate-limit evidence; Rust does the same for the comment reads: after a 429 (or a 403 with `x-ratelimit-remaining: 0`, with `Retry-After`, or with "rate limit" or "abuse detection" in the first 4096 bytes of the body, as in Go) seen by any request of the run, no comment read starts any more, in any repository; the reads in flight (at most 15 besides the one that was limited) end on their own, the ones not started are `?` with the read error `not read: GitHub had reached the rate limit, ...` and are named by one notice for the run (`rate limit reached, N reads skipped (review state ?)`), the exit stays 0. Differences: Go also stops the other sources of the run (releases, issues, CI), Rust stops only the comment reads of `--review` (the pull request and issue lists are read before them); Rust does not wait or retry, as Go.
10. Go exits 1 when a review read failed (a failed remote source); Rust prints the notice and exits 0, as for the other remote reads.

## Carry-over check: `stw review carry-over` (M4)

`stw review carry-over --pr <N|none> [--fetch] [--checkout PATH] [--json] OLD_BASE OLD_HEAD NEW_BASE NEW_HEAD` (read-only; posts
nothing; `stw` does not read the review it is about). Full lower-case 40-hex ids. All three conditions must hold: (1) equal patch-id of
`BASE...HEAD`, old and new, each against its own base (in process, `via: gix`); (2) no merge commit in `NEW_BASE..NEW_HEAD` (gix);
(3) `git range-diff OLD_BASE..OLD_HEAD NEW_BASE..NEW_HEAD` shows `=` for every commit at the same position (`via: git`, Git 2.41+). If Git pairs a linear range containing a binary change across positions, stw checks each pair independently with one-commit range-diffs. Every pair must still be `=` and the per-commit patch IDs must agree.
A fourth condition, added with `stw prove` and checked only when the three held: the patch-id of every commit is equal, old against new at the same position (`range-diff` shows only "Binary files differ" for a binary change, so a binary file with other contents in an intermediate commit passed the three; Go compares the commits themselves, so this is nearer to Go; JSON `commit_patches{state,differing,via}`, reason `commit-patch-differs`). A step that could not run is `unknown`; the answer is then no. Only for a yes the output ends with
`Carried-over: from=<old head> to=<new head> patch-id=<40 hex> pr=<n|none>` (a line of the M3 grammar). Exit 0 yes, 1 no or a
step could not run (result printed), 2 usage. `--fetch` fetches `refs/pull/N/head` of `origin` into `refs/stw/carry-over/pr-N`
(`via: git`, for an ssh (also `ssh+git://`, `git+ssh://`), scp-like, `file://` or local-path `origin` only, with `GIT_ALLOW_PROTOCOL=file:ssh` so that a `url.<base>.insteadOf` of the user's config cannot turn it into https; an http, https or git:// `origin` is refused typed (`transport`, exit 1, answer no) before git starts, because the https fetch stays with gix and is not built for this refspec; a `core.sshCommand` of the user's config runs as with `FetchOrigin`; no tags, no FETCH_HEAD, empty refmap) and requires it to equal `NEW_HEAD`.
The range-diff step pins what could hide a change (empty attribute source, no `diff.ignoreSubmodules`, size limit, context) and compares
a commit that moves a file as a rename (`diff.renames=true`, `diff.renameLimit=1000`, whatever the user's config says), so that a rebase over a change of the
moved file stays `=` when the patch is equal; a rename to another name, a rename with another edit and a changed context line are not equal. It refuses,
typed unsupported, a repository config with `diff.external`, `diff.<driver>.textconv|command` or an active `info/attributes`.
`git range-diff` is told `--no-notes`. It also says no where Go says yes when only the author of a commit changed, and for an
identical patch twice in a range (range-diff pairs it across). JSON schema 2 (`pr`: number or `"none"`; `via` per step; `read_errors`). Deviations from the Go command and the mapping of its 46
tests: header of `tests/it/reviews/carryover.rs`; plan: `docs/migration-plan.md`, "Next slice".

## Ready check: `stw ready-check`

`stw ready-check NUMBER [--repo OWNER/NAME] [--human | --json]` reads one pull request and reports `open`, `review`, `checks`, `base`, `blocker`, `conflict`, and `rebaseable`. Every condition must pass; an unreadable or incomplete dependency is unknown and does not pass. Draft is reported but is not a condition. A non-default base passes only when another open pull request has that head branch; the lowest matching number is shown. Review state uses the same trusted-author and carry-over rules as `status --review`. Check runs and commit statuses are read at the exact head. The command uses GET only and does not mark ready or post anything.

`--json` prints schema 2 with `command`, `time`, `host`, `repo`, `number`, `head`, `draft`, `ready`, `conditions` and `errors`. Text is the default. Exit 0 means all conditions pass, 1 means a condition did not pass or a read failed, and 2 means invalid arguments. `--repo` selects a repository; otherwise the workspace must contain exactly one GitHub repository. The GitHub API base follows `STW_GITHUB_API_URL`; there is no `--host` flag. Reads are bounded by the existing GitHub reader. A cut list, malformed CI fields, a truncated status context, or missing check-state evidence is unknown. For each commit-status context only its newest observation counts.

## PR lint: `stw lint pr` (M8)

`stw lint pr PR [PATH | --repo OWNER/NAME] [--owner-identity "Name <email>"]... [--human | --json]` (read-only, GET only). Reads the
pull request, its commits (3 pages of 100; the pull request's own commit count must not be above the commits read) and its
conversation comments (10 pages of 30) and reports one finding per violated rule with rule ID, severity and location (PR title or
text, comment ID, commit SHA, line). The rule table is `src/lint_pr.rs` (`RULES`; `--json` lists it): no session link in commit
messages, title, text and comments; author and committer of every commit are an owner identity (`--owner-identity`, repeatable,
else `user.name`/`user.email` of the Git configuration of the workspace; none: usage); a `Co-Authored-By:` trailer with name and
email; Conventional Commit subjects; the PR text about 25 lines (warning above 25, error above 30), a `Blocker` line and an
`Author agent` line; the first line of a comment that claims to be a review is `Review: <CLEAR|FINDINGS> head=<40 hex>
patch-id=<40 hex> pr=<n>` (or the Carried-over form) for this pull request, and such a comment has at most 15 lines. The repository
is `--repo` or the single GitHub `origin` of the workspace of PATH (default: the current directory). Text of the forge is untrusted:
the human list escapes control, invisible and direction-changing characters and cuts each message at 120 characters.
Exit 0: no error finding (warnings do not fail). Exit 3: an error finding, or a list cut at its bound
(`truncated.commits` / `truncated.comments`; `summary.passed` is false). Exit 1: a failed read or no token (no output). Exit 2: usage.
`--json` is the document of schema 1 of the Go command (`schema_version`, `command: "lint pr"`, `time`, `host`, `repo`,
`pull_request`, `head`, `options`, `rules`, `findings`, `summary`, `truncated`; keys are never omitted). Deviations from the Go
command and the mapping of its 15 + 17 + 3 tests: headers of `tests/it/reviews/lint_pr.rs` and `tests/it/reviews/lint_pr_cmd.rs`; plan:
`docs/migration-plan.md`, "Slice 3".

## Text files: `stw lint review`, `stw lint pr-text` (new)

New behavior without a Go counterpart; read-only, no network. `lint pr-text` and `lint review` without `--base`/`--head` start no `git`. With `--base` and `--head` the revisions are resolved in process (a tag is peeled to its commit; no merge base is a usage error), and the patch-id is computed by git: `git diff BASE...HEAD` and `git patch-id --stable` through the runner (`Op::DiffRange`, `Op::PatchIdStable`, minimum Git 2.30). The in-process patch-id of `patch_id.rs` is not used here: it follows git's defaults only (see "Patch ID: the value of `git diff | git patch-id --stable`", deviations 1 to 5), and a review line carries git's value for the repository and the user's configuration.
Both read one UTF-8 text from FILE and report findings in the shape of `lint pr` (`--json`: `schema_version` 1, `command`
`lint review` or `lint pr-text`, `time`, `file`, `options`, `rules`, `findings` with `rule`, `severity`, `location` (`kind`
`file`, `line`), `message`, `summary`). Shared rule IDs and functions with `lint pr`: `session-link`, `pr-body-length`,
`pr-blocker-line`, `review-line-format`, `review-comment-length` (`src/lint_files.rs` calls `lint_pr`); the first line is read by
`review::parse_strict`, no second grammar. Own IDs: `text-line-endings`, `review-patch-id`, `review-head`,
`pr-generated-line` (`FILE_RULES`). Exit 0 no error finding (a warning does not fail), 3 an error finding, 2 usage.

`stw lint review FILE [--base REV --head REV] [--pr N|none] [--checkout PATH]`: the first line is exactly
`Review: <CLEAR|FINDINGS> head=<40 hex> patch-id=<40 hex> pr=<n|none>` or `Carried-over: from=<40 hex> to=<40 hex> patch-id=<40 hex>
pr=<n|none>` (fixed keys and order, lower-case hex, no markdown, no blank line before it); at most 15 lines (blank lines at the end
do not count); no carriage return in any line; no session trailer or
code-session URL (the word session alone is no finding). `--pr` compares `pr=`. `--base` and `--head` (only together; `--checkout` or the repository around the current
directory; names, ids or tags) compute the patch-id of `BASE...HEAD` (the first field of `git diff BASE...HEAD | git patch-id --stable`, by git)
and compare it with `patch-id=`, and compare `head=` (`to=`) with the id HEAD resolves to. An empty diff has no patch-id and never
matches.

`stw lint pr-text FILE [--ready]`: about 25 lines (warning above 25, error above 30, the limits of `lint pr`); exactly one Blocker
line, `Blocker: <text>` for a Draft (the default) or, with `--ready`, exactly `Blocker: None.`; the last non-blank line is
`🤖 Generated with [Claude Code](https://claude.com/claude-code)`; no session link; no carriage return. A `#n` that names an issue
of another repository is not checked (planned as its own step).

Fixtures: real comments and PR texts of three pull requests, stored unchanged in `tests/fixtures/lint/` (its README names the
sources); tests: `tests/it/reviews/lint_files.rs` (23 cases); mutations `LF1` to `LF39`. Source of the limits and the line forms:
`claude/CLAUDE.md` (review comment, 15 lines, session links) and `claude/skills/agent-workflow/SKILL.md`, section 9 (PR text, 25
lines, the Blocker line, the review line); the attribution line is the one of the tool (`dotagents-adapter.md`). The rules are
not compared with the current dotagents text rule by rule: UNKNOWN, as for `lint pr`.

## Watch scenarios (port corpus)

`tests/fixtures/watch/` holds 279 scenarios derived from the Go watcher.
Use `--repo OWNER/NAME` or `--repo https://github.com/OWNER/NAME` to watch
a specific repository. Both forms select the same watcher state. Without
`--repo` or `--workspace`, Watch uses `.stw/watch.toml` if present. With no
config file, it watches the GitHub `origin` of the current Git repository.
`--workspace` watches the workspace root and its configured submodules.
If workspace discovery and `STW_ROOT` yield no root, it watches the
current standalone Git repository.

`stw watch` requires an explicit mode. `--once` polls once, `--stream`
polls until SIGINT, SIGTERM or `--max-idle`, and `--until-event KIND`
polls until a selected kind appears or the timeout expires. `--status`
reads the heartbeat and accepted repository state without network or lock.
The interval defaults to 60s and has a 10s minimum. A different commit
at the PR head emits `head-changed`. A switch between Draft and Ready
for review emits `ready-state-changed`, including when the head stays the
same. The watcher compares snapshots, so a switch that reverses between
polls is invisible. The cycle also emits PR,
check, mergeability, restack and watcher health events. A restart reprints
journalled events that may have missed stdout. The Go state format is
unsupported. Polling has no jitter.

Add `--issues` to watch GitHub issues alongside pull requests. The first
complete open-issue snapshot per repository is silent. Later complete
snapshots emit `issue-changed` with `details.change` set to `opened`,
`updated`, `comment-added`, or `closed`. A reopened issue reappears as `opened`. The
`details.issue` object contains the issue number, title, URL, update time,
labels and assignees. The event envelope has `pr: null`. An incomplete
read keeps the last complete snapshot and emits `watch-error`.
Issue tracking compares snapshots and does not replay actions between polls.

Every polling invocation requires `--all` or one or more category flags.
`--prs` enables PR lifecycle, checks, mergeability and restack. Review-only
polling reads the open-PR list to locate reviews. Workflow-only polling
covers all observed workflows because it does not read the PR list.
`--status` reads the saved state without selecting categories.

`--all` also watches each repository's configured GitHub default branch.
Add repeatable `--branch NAME` options to watch specific branches, alone
or alongside `--all`. Use `--all-branches` to read the complete list (up to
10,000 branches per repository). Branch polling also works without a PR.
After the first successful snapshot, a changed tip emits
`branch-head-changed` with the branch name and both commit SHAs. A first
sighting or disappearance emits no branch event. Incomplete snapshots
keep the previous heads. Multiple pushes between polls can appear as one
change. With PR monitoring enabled, a single push can also emit
`head-changed` for an open pull request.

A PR retarget emits `base-changed` even when the head SHA stays the same.

- `--workflows` reads bounded Actions REST pages filtered by `queued`,
  `in_progress`, and `failure`. It emits `workflow-completed` once per failed run
  attempt, with its conclusion, branch, SHA and URL. The first read establishes
  a silent baseline. While the watcher runs, it also checks previously active
  runs by ID when they leave the active lists, so an older run can report a late
  failure. Scheduled and manually dispatched runs are covered.
- PR check events use the exact head's GraphQL check rollup when available.
  Incomplete or unavailable rollups fall back to the existing REST reads.
- `--reviews` reads recent submitted reviews and their inline comments
  for tracked open PRs. It emits `review-state-changed` and
  `review-comment-added`. These reflect GitHub review activity.
- `--discussions` reads the 50 most recently updated discussions and
  emits `discussion-changed`. The `discussion_change` field distinguishes
  openings, updates, closures and a rising comment count.
- `--wiki` reads the GitHub wiki's advertised Git HEAD and emits
  `wiki-changed` when that SHA changes. It reads no wiki page content.

Each optional source starts with a silent baseline. An API refusal emits
`watch-error` for that source. Known access refusals stop further reads
of the affected source for that repository until the watcher restarts.
With `--all`, discussions that are switched off and a wiki that cannot be read (403 or 404) are no errors: stderr names
them once per repository (`stw watch: OWNER/NAME: not watched: discussions (disabled), wiki (not readable)`), no
`watch-error` is written, and each is looked at again once an hour (one request each). Asked for with `--discussions`
or `--wiki`, they are errors as above. A network failure, a rate limit, a 5xx answer or an expired token stays
`watch-error` in both cases.
GitHub does not expose a reliable per-endpoint token permission probe, so
the first read establishes access. Rate-limit responses pause reads
without discarding the last accepted state.

Use `stw watch --stream --all --interval 10s -v` to see the watched repositories,
state directory, each poll's outcome and the next wait on stderr. The
poll summary counts successfully read sources, including active Actions
runs in the latest 100-run page. Past completions do not contribute to a
summary count. Use
`-vv` to also see repository reads, PR head and readiness comparisons,
checks awaiting confirmation and emitted event IDs. Event output and
the journal keep their usual format.

A `--stream` or `--until-event` run, with and without `--changes`, that ends without an error says so on stderr;
stdout stays the event stream alone and the exit code is unchanged:

```text
stopped: Ctrl-C after 4m12s, 3 events
missed:  the next run compares with the saved state and reports what differs then; steps in between are not replayed
restart: stw watch --stream --interval 10s --all --all-branches
```

The reasons are `Ctrl-C`, `SIGTERM`, `--max-idle without an event`, `--timeout reached` and
`the event of --until-event`. With `--changes` the next run goes on from the saved cursors: it reports new review
actions and messages, but no Change that starts and closes in between. `restart` is the command line as it was given,
quoted for bash and zsh, without `--baseline` (a restart with it would skip what happened meanwhile); it holds no value
from the environment. The first Ctrl-C ends the run after the poll in progress, a second one at once and without these
lines. A reader of the output that has gone ends the run without them, and nothing can be said after SIGKILL.

Stdout emits one schema 5 envelope per event in JSON Lines mode. The command is
`watch`, the outcome is `listed` and `data` holds the event. The sequence and event
ID are the journal's, including on replay. A rejected setup has `data: null`
and an `error` instead. An error after the run starts ends the output with an
`outcome: failed` envelope. A run without events emits no event line. `--human`
prints one escaped, bounded line per event with short SHAs and keeps the
Go `git rebase --onto` hint for actionable `restack-needed` events
(D-20261119-03). Rust uses its shared terminal escaping routine. The
journal always retains full SHAs in JSON Lines, including in human mode.
`--status` returns a schema 5 `watch status` report under `data` and refuses `--human`. Exit codes are
0 for a successful poll or normal stop, 1 for failure, 2 for usage,
3 for a held watcher lock, 4 for an event timeout, and 5 for a stale heartbeat.
A reader of the output that has gone ends `watch` with 1 and no message, at the next event it cannot write; the event
stays pending and is printed again. `--status` keeps the code of its answer.

The scenarios are generated from the Go tests of
`wstein/sourcesteward-go` (archived, commit `66010318`) and are independent of the Go file formats: each gives the inputs (observations per cycle, answers of a
fake forge, flags of the command) and the expected semantic outputs (events with kind, repository, PR, details, order and
step, a semantic view of the accepted state, exit codes). Event ids and journal sequence numbers are only additional
information, marked as format-dependent. Format and semantics: [`tests/fixtures/watch/FORMAT.md`](../tests/fixtures/watch/FORMAT.md).

```
bash tests/oracle/watch_scenarios.sh GO_SRC OUTDIR   # GO_SRC: the Go source tree (read only, copied), OUTDIR: absolute, ignored by Git
```

The driver copies the Go tree into a private work directory, lays the exporter (`tests/oracle/watch_scenarios/`, Go test
files) into the copy, runs `go test` there and writes the scenarios and `index.json`; two exports are byte-identical. The corpus
in the tree is written with `WATCH_SCENARIOS_WRITE_FIXTURES=1` and the path `tests/fixtures/watch`. `tests/it/observability/watch_scenarios.rs`
checks only the structure (required fields, unique names, step order, FORMAT.md names every field); the semantics are played in
the packages of the port. Mutations `WS1` to `WS39`.

The corpus holds 279 scenarios: 194 of kind `watch-cycles` (the core: diff, debounce, checks classes, timeout,
backoff, restack, health, baseline, lost state, replay and crash points of every kind, generated forge sequences), 33
`vectors` (pure functions: classification, shape, backoff, ids, restack candidates, human lines, config, remotes, flags, URL
and rate-limit rules), 14 `observer-session` and 25 `http-reader` (the observer and the HTTP reader
against a fake forge: the answers of the forge as data), 13 `run-loop` (the command with a fake clock: modes, exit
codes). 33 top-level Go tests are not exported as scenarios (written by hand in the packages W1 and W4): the journal file (truncated and corrupt tails),
modes and checks of the state directory (work tree, `.stw`, symlinks), the lock and the second watcher, the heartbeat file, signals,
cross builds, the source checks of the Go packages (no imports, no write verbs), the `gh` token lookup, per-request deadlines and
cancellation of the HTTP client, the layout of the conditional-request store, and the config and FIFO checks that need files.

## Watch core (port, W1)

First package of the port of `stw watch` to Rust (owner decisions D-20261119-02 to -05): the core, `src/watch/` (`mod.rs`,
`event.rs`, `state.rs`, `apply.rs`, `journal.rs`, `lock.rs`, `statedir.rs`). Pure logic and files: no network (the reader is W2), no
cycle (diff, debounce, checks classes, backoff, restack choice: W3), no command, signals or config (W4). Times are parameters, there is no
clock. Tests: `tests/it/observability/watch_core.rs` (own tests and the replay of the corpus of "Watch scenarios"); mutations `WK1` to `WK59`.
New direct dependencies, both pinned exactly: `serde` `=1.0.229` (derive; the formats are written with it) and `serde_json` `=1.0.154`
(was `1`; feature `raw_value` added, no new crate). SHA-256 is own code (`statedir::sha256`, FIPS 180-4 and NIST vectors, padding
boundaries checked against GNU `sha256sum`): the gix feature would add `sha2` and change gix's object-format support. No `libc`, no process.
Licenses: `serde` and `serde_json` are `MIT OR Apache-2.0`; both are in `Cargo.lock` already through gix and ureq.

**The formats are the Rust formats of the port, not the Go ones** (D-20261119-05: a new baseline when switching). So a Go state
directory is never opened by mistake: the directory id hashes the prefix `stw-watch-rs1` (Go: `stw-watch-v1`), and `state.json` carries
`format: "stw-watch-state"`, which a Go file lacks. Both file formats are versioned: `schema_version` 1; another version, another format or any
unknown key is `CorruptState`, never guessed.

State directory `$XDG_STATE_HOME/stw/watch/<id>/` (else `$HOME/.local/state/...`), `<id>` = the first 16 hex digits of SHA-256 over
`stw-watch-rs1\n`, the host, `\n` and `workspace:<root>` or `repos:` plus the lower-cased, deduplicated, sorted repositories joined by `\n`.
`--state-dir` must be absolute (usage error otherwise). The directory has mode 0700 (an existing one with another mode is refused), its files
0600, and it is never inside a Git work tree (a `.git` entry, file or directory, in it or above it; symbolic links are resolved first) or
below `.stw`; nothing is created when the answer is a refusal. Files: `state.json`, `journal.jsonl`, `lock`, `heartbeat`.

`journal.jsonl`: one event line each (the envelope `schema_version, seq, id, time, repo, pr, kind, details`, every key always, details with
exactly the keys of the contract, lists never null), append-only, fsynced before the event is printed, never rotated. `seq` is the `seq` of the
last complete line plus one, read from the lines, never from a file offset (the spike's `tell() - (1 << 20)` error); the file is validated
line by line with memory bounded by one line (limit 4 MiB). Bytes after the last newline are a truncated write: `Journal::junk_bytes`
reports them, `after` ignores them and the next append cuts them off. A complete line that is not a valid event, a `seq` that is not the
previous plus one, a line that is not UTF-8 or longer than the limit is `CorruptState` (not repaired).

`state.json`: one compact JSON line (maps ordered, so the file is deterministic), written atomically (temporary file, fsync, rename, fsync of
the directory): `format`, `schema_version`, `applied_seq`, `printed_seq`, `interval_seconds`, `cycle`, `repos_epoch`, `repos` (null before the first
cycle), `skipped`, `repo` (per repository: `baselined`, `since`, `last_ok`, `default_branch`, `conditional` (opaque, W2/W3), `prs` keyed by
number (`number`, `title`, `author`, `labels`, `draft`, `head`, `head_ref`, `base`, `fork`, `generation`, `epochs` {head, checks, mergeable, ready,
base}, `class` (`""`, `none`, `pending`, `green`, `red`), `class_candidate` (null or a class), `pending_since`, `pending_names`,
`timeout_fired`, `mergeable`, `mergeable_state`, `conflicting`, `behind`, `mergeable_candidate`, `detail_due`, `gone`), `closed` (at most 5000),
`restack_due`, `restack_done`) and `health` per repository and `""` for the run. `seq` is not in it.

Order of a cycle, which W3 follows (as Go `Watcher.Cycle`): the cycle emits an event and applies it to `Core::state` at once (`State::apply`),
then does its own bookkeeping that is no event (`cycle`, `last_ok`, debounce candidates, `detail_due`, silent class changes), and
`Core::commit` then journals each event (fsync), prints it and writes `state.json` with `applied_seq` = `printed_seq` = the last seq.
`commit` does not apply: a second application would undo the bookkeeping (head-changed resets the checks and sets `detail_due`).
The crash fixtures exercise replay and truncated writes. They do not model physical power loss or storage-device
write ordering, so the effect of the fsync calls on such a failure is unverified.

Crash model (the "Replay effects" table of Spec 035): an event is journalled exactly once. `Core::open` replays the lines past `applied_seq`
into the state (`apply` is idempotent: counters are raised to the value in the event id and never lowered, every other effect sets or
removes) and prints those past `printed_seq` again (at-least-once). A missing `state.json` with a journal is rebuilt from the journal silently
(no reprint except Task messages and steps under `--tasks`, the set of repositories is learned again, the first cycle is a
baseline), also without a forced baseline (as Go). A corrupt
`state.json`, or a state whose `applied_seq` or `printed_seq` is beyond the journal, is an error unless the baseline is forced; then it
is rebuilt the same way. After an error the session is unusable until reopened.

Lock: `std::fs::File::try_lock` on `lock` (D3; no `libc`), a second watcher gets `WatchError::Locked(pid)` (exit 3 in W4), retried for about one
second so a `--status` probe does not look like a second watcher; `holder` probes with a shared lock and never creates the file. The lock
file gets mode 0600 when it is taken (also when it existed with another mode).
`read_status` (`--status --json`): fresh when the heartbeat is younger than `max(3 x interval, 180 s)`; reads only, no lock taken.

Event ids keep the Go form `REPO#PR:KIND:KEY` (`-` for an absent part); the corpus proves that the key functions rebuild every id of the 194
cycle scenarios and that ids are unique per scenario.

Deviations from the Go behavior (named one by one; D numbers are those of the port plan):

1. New file formats and a new directory id (D-20261119-05), see above.
2. D3: the lock is `File::try_lock`; no `lock_other` stub.
3. D4: time is UTC with `Z`, whole seconds, passed in; `format_utc` is the inverse of `github::parse_utc`.
4. D6: text from outside is masked with the project rule (`sanitize`: bytes that are not UTF-8 as `\xNN`, `\`, control, invisible and direction
   characters as escapes, cut in bytes at a character boundary) instead of Go's `?` and space.
5. D7: `serde_json` does not escape `<`, `>`, `&`, U+2028 and U+2029; consumers read JSON, lines are not byte-equal to Go's.
6. D8: no JSON-schema validator; the strict decoder refuses unknown and repeated keys, unknown kinds, schema versions other than 1, trailing data,
   null lists and numbers that are not non-negative integers. Like Go, a missing detail key is the zero value (the corpus case "decode missing
   detail key").
7. `id_counter` accepts digits only (Go's `Atoi` also took `+5`).
8. `repos` is `null` instead of an empty slice for "not set yet", so an empty set is not mistaken for the first run.
9. `restack-needed` keeps `argv` (D-20261119-03). The wired command fills it for class 1. `--human` shows the rebase hint when its arguments can be displayed as plain shell tokens.
10. Lock: an error other than "busy" (the file cannot be opened or locked) is `Io` at once, not `Locked` after five attempts.
11. `lock::holder` reports "not held" when the probe fails with an error other than "busy"; Go reports "held".
12. Compatibility note: both implementations follow a symbolic link at `journal.jsonl`. The state directory itself is checked for its mode and work tree; its files are opened as they are.
13. A red check keeps `shape` empty. Go classifies the failing set; this cycle does not.
14. `restack-needed` is class 1 only: the child base equals the merged head ref. The contains class (same base, the child commits include the old parent) is absent, and a class-1 child is not checked against the commit list.
15. The 194 `watch-cycles` scenarios are not replayed by this cycle. The checks, mergeability, timeout, and class-1 restack above are covered by hand-written tests in `tests/it/observability/watch_command.rs`.
16. `checks-pending-timeout` is fixed at 45 minutes inside the command. There is no flag. Zero would disable it; the command never passes zero.

What the corpus drives in W1 (`tests/it/observability/watch_core.rs`): vectors `event_id`, `id_counter`, `event_json` (22 cases), `workspace_id` (which inputs share an
id; the Go id values are format-dependent), `default_state_dir`, `status_freshness_seconds`, `merged_due_head_fork`: 8 of the 33 vectors
(the others belong to the cycle, the reader, the command or are Go-only). `watch-cycles`: all 194 scenarios (a) as an `apply` sequence with the
silent baseline of the first read and the state-changing file operations of the steps, compared with `expected_state_view`, (b) through the session
(`Core::open`, `commit`, restart, crash after each durable step, delete or corrupt the state, forced baseline) against the printed ordinals of every step and
the journal ordinals (108 crashed steps: append 41, print 37, state 30; 6 deleted and 1 corrupted state), (c) crash variants against their crash-free
variant (same journal, same replayed state), and the 3 status probes. Compared in (a): `repos`, `skipped`, `repos_epoch`; per PR the set, `head`, `base`,
`draft`, `generation`, the epochs head/mergeable/ready/base (checks epoch at most the view's); closed records; health episode, stall episode, open error,
stall, last code, failures at most the view's. **Not mapped in W1 (cycle effects, W3)**: debounce candidates, backoff times (`next_try`), check classes and
the silent `pending`/`none` class changes (and so the exact checks epoch), `pending_*`, `timeout_fired`, mergeable fields, `detail_due`, `gone`,
`last_ok`, `since`, `cycle`, `interval_seconds`, `restack_due`/`restack_done` after the restack (the cycle clears them), `hints`, `state_after`, the restacker choice.
Not corpus-driven but written by hand: journal truncation and corruption, modes, work-tree refusal, atomic files, the lock (same process and a child process),
the heartbeat file. Not run: the observer-session, http-reader and run-loop scenarios (W2, W4).

## Watch reader (port, W2)

`src/watch_reader/` is the reader and observer of `stw watch` (package W2 of the port; the Go reference is
`internal/hosting/watch_*.go`, `internal/watchcmd/observer.go`, `pullsread.go` and the remote rules of `resolve.go`). It has no
cycle (W3), no state directory or journal (W1) and no command (W4). Every request is a GET; there is no write path (a test scans
the sources for write calls). The token comes from the client (`WatchHttp::from_client`), goes only into the `Authorization`
header and never into an output, an error text, an observation or the store (`token_never_in_output`). No `git` or `gh`
process, no new crate: the transport is `ureq` as in `src/github.rs`, with the same platform trust store.

- `http.rs`: the pure rules (endpoint allowlist, branch segment encoding and guard, Link header, `X-RateLimit-*`, Retry-After,
  `assess_rate_limit`, `rate_limited_until`, `split_remote`, `parse_remote`, `valid_host`) and `WatchHttp`, the reader:
  conditional GET (`If-None-Match`, a 304 is a typed result that returns the validator that was sent), `list_open_pulls`
  (Link paging, 25 per page, halving to 12 on a body over 1 MiB and restart at page 1 with the halved size kept in memory only, a
  probe past a full last page after a 304, bounds 80 / 167 pages and `max_open_prs` 1 to 2000), a deadline of at most 30 s per
  request, a body limit of 1 MiB (also by `Content-Length`), no redirects. Time is never read: the caller passes Unix seconds.
- `cond_store.rs`: `CondStore`, the validators the core keeps between cycles, and its serialized form (see below).
- `obs.rs`: the types of the observation: `RepoObservation` (`default_branch`, `prs`, `gone`, the replacement `cond`), `PrObs`
  (with `DetailObs` mergeable and state, and `ChecksObs` runs, statuses and `via`), `GoneObs` (merged, merge commit, `method_hint`
  merge / rebase-or-squash / unknown), `Hints` and `KnownPr` (what the accepted state tells the observer), `ObserveError`
  (code, run-wide, wait) and `ObserveFailure` (an error, or `Canceled`). `checks_class` gives `none|pending|green|red`; the shape of
  a red head and the failing names belong to W3. The texts are raw GitHub text; they are escaped where an event is made.
- `host.rs`: `HostObserver` over the trait `WatchRead` (`WatchHttp` implements it; the tests use a fake that mirrors the Go
  one). It reads only what the state makes necessary: the list every cycle, `branches/BASE` once per base, `pulls/N` for a new
  PR, a new head, a moved base, after a merge, when due and on the slow refresh, check runs and statuses for pending, unobserved
  or changed PRs (a stored candidate is confirmed with a read without validators), and `pulls/N` once for a PR that left the
  list. `after_cycle` reads `rate_limit` (free): below 10 percent of the limit the interval is to be doubled, below 50
  remaining a hold is armed that the next `observe` reports once as a run-wide `rate-limited` (reset plus 5 s).
  `read_pull_commits` reads a page of `pulls/N/commits` for the restack. For W3: `observe(repo, &Hints, Option<&CondStore>,
  &AtomicBool)` returns the snapshot and the replacement store; the core keeps the store.

Endpoints (all GET, checked against the allowlist before a credential leaves): `pulls?state=open&per_page=25|12&page=N`,
`pulls/N`, `pulls/N/commits?per_page=100&page=1..3`, `branches/SEG`, `commits/SHA`, `commits/SHA/check-runs` and `.../statuses`
(`per_page=100`, pages 1 to 10), `rate_limit`, and (new) `actions/runs?head_sha=SHA` (pages 1 to 10).

Error classes (`Code`): `rate-limited` (429, or 403 with remaining 0, a Retry-After header or the text "rate limit" or "abuse
detection" in the first 4096 bytes), `unauthorized` (401), `forbidden` (other 403, and 404 with its status kept), `http-5xx`,
`malformed-response` (other statuses, bad bodies, an unsolicited 304, a redirect other than 301/308), `too-many-open-prs`,
`page-too-large`, `repo-moved` (301/308, never followed; the new name only for a `/repos/OWNER/NAME/` path on the API host),
`network` (connection failure, deadline). Messages are fixed text of at most 200 bytes.

The store of validators (`schema_version` 1, a new Rust layout; the Go `Conditional` layout is not used): `{"schema_version": 1,
"list": {"per_page": 0|12|25, "pages": [{"etag", "link", "items": [...]}]}, "tips": {BRANCH: {"etag", "sha"}},
"validators": {"pulls/N" | "checks/SHA/runs" | "checks/SHA/statuses": ETAG}}` in a fixed key order with sorted maps. `from_json` is
strict (unknown fields, other versions, bad ETags, SHAs, keys, sizes) and bounded (80 / 167 pages, 25 items per page, 20 000
validators, 5 000 tips); a refused store means one unconditional round. `prune` drops what is no longer open.

Tests: `tests/it/observability/watch_reader.rs`. Replayed from the corpus: all 25 `http-reader` scenarios against a raw HTTP server on
127.0.0.1 (port 0; every request is checked for GET, bearer token and `If-None-Match`), all 14 `observer-session` scenarios
against a fake reader (the Go test fake; the `conditional` flag is, as in the export, the last validator sent under that
call name), and 14 `vectors` files with 198 cases (remotes and hosts, URL rules, branch segments, allowlist, Link, rate limit,
Retry-After, pull detail, default branch, commit list) plus the class field of 43 cases of `classify_checks`. Not replayed in
W2, by design: the other 15 `vectors` files (backoff, freshness, ids, event JSON, restack candidates, human lines, config,
flags, workspace; packages W1, W3, W4), 194 `watch-cycles` and 13 `run-loop` scenarios. Not mappable from the three kinds: 0.
Own tests without a Go counterpart: the store (round trip, golden bytes, 25 refusals, bounds, prune), the Actions fallback,
each rate-limit evidence alone, pages of check runs and statuses, a missing base branch, the request timeout, a refused
connection, hostile Link headers, the page bound of an endless list, masked diagnostics. Mutations `WR1` to `WR89`.
UNKNOWN for this test suite: a read against the live GitHub API. The HTTP tests use the loopback server.

Deviations from Go (W2 part of the list of the plan, section 4):

- D5: error texts are fixed Rust texts (no go-gh text), the code mapping is unchanged; `message` never carries a body or the token.
- D6: the observation holds raw GitHub text; escaping (`escape_untrusted`) is applied where an event or a diagnostic is made. The
  one diagnostic of this layer (a base name that is refused) is escaped here.
- D9: rate-limit and backoff times are Unix seconds passed in; nothing reads the clock, nothing sleeps.
- D10: the default branch is guessed as in Go (`main`, then `master`, from the bases of the open PRs); `base.repo.default_branch`
  of the list items is not used.
- D11 (new): a 403 on `check-runs` falls back to the Actions runs of the head (`actions/runs?head_sha=`, the newest run per
  workflow and event, `status_ci::latest_runs`); the runs have no output text, `ChecksObs::via` is `ActionsRuns`, one line per
  repository on `take_diagnostics` ("checks via actions-runs"). Both refused: `forbidden`. A 404 is not a fallback.
- The corpus ties the observer to a Go `Reader` interface; here it is the trait `WatchRead` (same calls, same order).
- A cancellation (`ObserveFailure::Canceled`) is noticed when a read fails, as in Go; there is no context, a request ends at its
  deadline of 30 s at the latest. Signals belong to W4.
- U+FFFD in a branch name is refused (it is what invalid UTF-8 becomes in the exported corpus); the other branch rules are Go's.
- Dates: `merged_at` is validated with an own RFC 3339 check (`valid_rfc3339`: Go's `time.Parse` form with fraction and offset).
- JSON types are checked strictly where Go's decoder is (a number where a string is expected is `malformed-response`); a value
  of the right type but empty is kept as empty.
- A tip SHA must be 40 lower-case hex (Go: 40 characters), so that a stored tip always passes the strict store.
- A validator that is empty is not stored (Go stored the empty string); a read without validator is the same.
- `max_open_prs` is a `usize`: the corpus values -1 and 0 are the refused value 0.
- The call accounting (`take_calls`) is the reader's own, as in Go; `Client::stats` is not fed.

## Watch event templates

Add a `[templates]` table to `watch.toml`, or pass a standalone TOML file
containing the same table to `--template PATH`. A template can span multiple lines.

```toml
[templates]
head-changed = """
PR {repo}#{pr} moved from {old_head} to {head}.
Review this exact head on GitHub.
"""
checks-red = 'Checks failed on {repo}#{pr} at {details.head}.'
```

Repeat `--template-string 'KIND=TEXT'` to override individual events.

```sh
stw watch --stream --prs --repo owner/repo --template templates.toml \
  --template-string 'head-changed=Review {repo}#{pr} at {head}.'
```
Precedence per kind is watch config, standalone file, then inline flags.
Duplicate entries within a source are usage errors. Use `--config PATH`
to load the watch config explicitly when also passing `--repo` or
`--workspace`.

TinyTemplate sees the event fields, including `kind`, `repo`, `pr`, `time`,
and the event-specific `details`. `head-changed` also exposes `old_head`
and `head` with the full SHAs. Template text is compiled and rendered
against representative event contexts before polling. Rendering errors in
data-dependent paths are reported at runtime with the event retained
in the journal. Event values are terminal-escaped. Template calls are
unsupported because TinyTemplate does not limit recursion.

With templates active, stdout prints only matching events. The versioned
JSON journal retains all events. An `--until-event` kind must have a template
in this mode. Explicit `--human` uses the human format even if the watch
config has templates. The template flags conflict with `--human` and
`--status`, which ignore configured templates.

### Local Change labels

Use `stw change label ID add performance`, `rm performance` or `list` to
maintain up to eight repository-local labels. `stw change list --label spike
--label performance` requires both labels. On open Changes, only the human or
recorded Change owner can change labels, with one exception: any actor can run
`stw change label ID add needs-owner` or `stw change label ID rm needs-owner`.
By working rule, only the coordinator sets or removes `needs-owner` by hand.
When a Change lands (including through `stw change reconcile`) or is abandoned,
stw removes `needs-owner` automatically. The history keeps the original addition
and records the removal by `stw`. Other labels stay. Reopening does not restore
the request.

Closed Changes remain readable. Labels are
local metadata and do not affect review votes, phase, landing, commit trailers
or publishing. `--dry-run` previews additions and removals, and repeated
identical actions do not write another fact.

## Local Task events: `stw watch --tasks`

Start the watcher once in a registered Git repository. This first run prints a
`task-snapshot` with the current State commit. Use the same state directory
from the main checkout or a Task checkout on subsequent runs.
With `--workspace --tasks`, every checkout in the workspace, including a Task
checkout, follows the same repositories. The `repo` field names the root as
`.` and each checked-out module by its path relative to the root.

If a repository becomes unreadable or a known checkout disappears, the watcher
prints `watch-error` and keeps that repository’s cursor while the others advance.
It reports the error again only if the text changes. A new run with the same
selection and state directory also stays silent about the unchanged error.
The next successful poll prints `watch-recovered` and catches up from the saved cursor.

Use `--for AGENT` to see unread messages addressed to that agent (including broadcasts)
and transitions where the agent holds the Task before or after the step or recorded its Finish.
In `--human`, a Task line includes its ID and title at the event. A message
names the sender, recipient and text, plus the linked Task ID when present.
The first snapshot includes unread messages for the agent. Each selection has its own state directory.
New local messages appear as `message-posted`. Their `detail.task` is the linked Task ID or null.
With `--task ID` only messages about a selected Task appear. A wait for
`message-posted:ID` needs a new or replayed message about that Task.

```bash
stw watch --tasks --once
stw watch --workspace --tasks --for reader --stream
stw watch --tasks --until-event task-finished --timeout 5m
stw watch --tasks --stream --human
```

`--once` reads all steps since the last poll. `--stream` and `--until-event`
poll every two seconds by default. A wait ends after printing the cycle that
contains the requested event, or exits 4 on timeout. Use `--task ID` to select
a full Task ID, repeat it to select several, and `--until-event KIND:ID` to
wait for a particular Task in that selection. Events replayed from the journal
also count. If `state.json` is lost, the watcher can no longer tell which messages
and Task steps it printed. It prints the journalled ones again, so a reader can see
a message or a step twice.
With a full ID the wait also succeeds if the Task already exists
(`task-created`), has a base (`task-started`), has verified Finish evidence
(`task-finished`), has a saved revision (`task-saved`) or is landed
(`task-landed`). This prints no duplicate event. A reopened Task keeps its saved
revisions, so a wait for `task-saved:ID` succeeds at once. To wait for the next
revision, run `stw watch --tasks --task ID --until-event task-saved`; after a
reopening, `--until-event task-finished:ID` is met only by the next finish. A new
state directory does not report a revision saved before it, and after a lost
`state.json` a repeated message of an earlier save can end the wait. Therefore
always compare the revision number of the event, or of `stw task show ID`, with
the one you reviewed. A holder change, a reopening, an abandonment and a kind
without an ID require an event. The first snapshot skips earlier history.
Use `--baseline` to start again at the current tip. JSON Lines is the default and `--json` selects it explicitly.

| Event | When it is reported |
| --- | --- |
| `task-created` | A new Task appears. |
| `task-started` | A checkout acquires the claim of an unclaimed Task. |
| `task-holder-changed` | The claim changes hands, appears or is released, or `stw task take` takes over a finished Task. |
| `task-finished` | The Task has verified Finish evidence and no claim. |
| `task-saved` | A saved revision receives a new number. |
| `task-reopened` | A finished Task gets a claim again, or an abandoned one is taken up, by `stw task reopen`. It is not reported as started. |
| `task-abandoned` | `stw task abandon` gives a Task up. |
| `task-landed` | The Task enters the landed state. Reserved until a command can land Tasks. |

`data.details.task` gives the full ID. `state` identifies the metadata commit.
`holder` and `previous_holder` name the claim holders on each side, or are null
without a claim. A save includes its `revision` number. The same event has the
same `data.id` across runs. Use it to deduplicate output after an interruption.

The watcher follows the first parent of each commit of `refs/stw/v2/state`.
A Task can start and finish between two polls and both steps are reported.
A Record alone is no Finish. If a replacement history no longer includes
the saved State, the watcher stops and keeps its cursor. Inspect the history
before using `--baseline`. The watcher reads local objects and writes only
its state directory. Each Task selection has its own default directory.

## Local Change events: `stw watch --changes`

`stw watch --changes` reports what happens to the local Changes of the
current repository: new patch sets, review actions, the phase, the topic, the
work item, the labels, claims and the end of a Change. It runs without network, token
and `gh`, and it is read-only: it writes no ref, review or claim, only its own
state directory (outside the work tree, as for the GitHub modes). `--all` does
not include it; the GitHub category flags, `--repo`, `--workspace` and
`--config` conflict with it.

It uses the event layer of `stw watch`: the event under `data` (
`seq`, `id`, `time`, `repo`, `pr`, `kind`, `details`), `journal.jsonl`,
`state.json`, the lock, the heartbeat, `--once`, `--stream`, `--until-event`,
`--timeout`, `--max-idle`, `--human`, `--baseline` and the templates. The event
under `data` names the repository in `repo`, while `pr` is `null`. The stored
journal event keeps both fields `null`; the `details` of every kind are
`{"change", "head", "actor", "phase", "detail"}`.

```sh
stw watch --changes --stream --for author-1
stw watch --changes --until-event clear:K7M39QW2X4TB --timeout 30m
stw watch --changes --once --topic stack-1 --human
```

| Kind | When | `detail` |
| --- | --- | --- |
| `snapshot` | first run of a state directory (and `--baseline`) | `count`, `changes` (id, name, cursor) |
| `change-started` | a Change appears after the snapshot | `name`, `topic`, `work_item`, `verdict` |
| `new-patch-set` | the saved head moved | `old`, `new`, `patch_set` |
| `review-requested` | a request action (`wip` marks a draft) | `reviewers`, `wip`, `entry` |
| `vote-posted` | a `review` or `vote` action | `votes`, `verdict` (newest patch set), `entry` |
| `carried` | a `carry` action | `votes`, `from`, `entry` |
| `finding-opened` | a comment | `id`, `parent`, `severity`, `file`, `line`, `text` |
| `finding-resolved` | a resolve action | `target`, `state`, `by_head` |
| `phase-changed` | the phase of `stw review status` changed | `old`, `new`, `verdict` |
| `topic-changed`, `work-item-changed` | `stw change set` | `old`, `new` (`""` is none) |
| `postponed-changed` | the postponed state started or ended (`stw change set`; a new reason alone is no event) | `postponed`, `reason`, `since` |
| `labels-changed` | `stw change label` | `old`, `new`, `added`, `removed` (sorted lists); `actor` when every added and removed label names the same agent |
| `claim-taken`, `claim-released`, `claim-stale` | the claim of the Change | `actor`, `agent` (deprecated), `epoch` when present |
| `landed`, `abandoned`, `reopened` | the Change closed or came back (`scope: "change"`), or the review was abandoned or reopened (`scope: "review"`) | `status` |
| `unreadable` | a review chain cannot be followed, or more than 500 Changes exist | `reason`, `entry` |
| `message-posted` | a new [message](#messages-between-agents-stw-message); `change` is empty without `--change` on the message, `actor` is the unauthenticated sender | `message`, `to`, `reply_to`, `text` |

**Cursor.** One cursor per Change, kept in `state.json`: the last review action
reported, the saved head, the phase, the topic, the work item, the labels, the postponed state, the
claim and the status. New review actions are the commits of `refs/stw/review/<id>/meta` after
the cursor, in chain order. A Change whose refs, record and claim did not move
is not read again. The first run prints one `snapshot` and no history. If the
cursor commit is no longer on the chain (prune, repair) the watcher prints
`unreadable` with the reason `cursor-not-in-chain` and starts again at the
current tip. A chain that cannot be decoded is `unreadable` too, and the phase
is `unknown`. Closed Changes are followed only from the moment the watcher knew
them open; a Change that started and ended between two polls is not reported.
The phase is the `phase` of `stw review status`, taken from the same code, not
computed again. Work that is only in the worktree (`unsaved`) changes no ref
and is seen when the next ref moves.
The labels are kept at the end of the fingerprint: a state written before
labels were watched takes them over without an event, and the state keeps the
keys an older stw knows. A label set that only changed its order, or was
changed back between two polls, is no event; labels changed just before a
Change closes are not reported.

**`--for AGENT`.** Only what needs that agent: the events of a Change whose
inbox kind for the agent (`stw review inbox --as AGENT`: `review-requested`,
`re-review`, `fix-findings`, `finish-wip`, `request-review`, `ready-to-land`,
`ready-to-publish`, `waiting-for-base`) is new since the last run; each such
event has `detail.attention` with the kind. `claim-stale` of the agent's own
claim is shown too. `human` sees the decisions (`ready-to-land`,
`ready-to-publish`). A vote of the owner is no judgement and makes nothing
ready. The state directory depends on `--for`, so two agents do not share a
cursor.

**Messages.** The first run takes the existing messages as seen; with `--for AGENT` it
reports the unread messages of that agent (`detail.attention` is `message`), so
`--until-event message-posted` does not miss an answer that came before the watcher
started. `--for` reports only messages for the agent that it has not read.
`--change` selects the messages that name one of these Changes; with `--topic` or
`--wi` a message must name an observed Change. `message-posted:ID` is a message about that
Change. A message is data, never an approval. The `text` of the
event is cut at 200 characters like every text from the data; `stw message read`
shows the whole message. A state that an older `stw` baselined has no list of
seen messages: the next run reports every existing message once (with `--for`,
the unread ones of the agent).

**Going back to an older `stw`.** An older `stw` refuses a state directory with
a `message-posted` event: its journal does not know the kind (the same holds for
`labels-changed` and a `stw` without labels), and `--baseline` does not replace
such a journal. Unlike labels, seen messages also add the key `messages` to
`state.json`, which an older `stw` refuses even without an event; there
`--baseline` helps. Give the older `stw` another `--state-dir`, or remove the
directory.

**Selecting Changes.** `--change ID` (an id or prefix, repeatable), `--topic
NAME` and `--wi ID` select Changes; the values are validated like the filters
of `stw change`. A Change that leaves the selection by a topic or work item
change is reported once with `topic-changed` or `work-item-changed`. The
selection is part of the default state directory.

**`--until-event`.** Takes the kinds above, `KIND:ID` for one Change (an id
prefix), `clear:ID` (the newest patch set has a CLEAR), `findings:ID`,
`phase:ID=PHASE`, and `landed:ID` or `abandoned:ID`. The states count when they
already hold at the first cycle, so no event is lost between the start of the
command and the watcher. Exit 0 on a match, 4 on `--timeout` (default 590s).
`--interval` is 2s by default and at least 1s; it is not tied to the GitHub
interval.

Text from the data (Change names, finding texts, files, agent and model names)
is escaped like the GitHub texts (control, ANSI, invisible and direction
characters), at most 200 characters per field, and the JSON line encodes it
completely.

Not part of it: branch claims, a journal outside the state directory, a file
system watcher, `--replay`, topic states and notifications outside the terminal.
