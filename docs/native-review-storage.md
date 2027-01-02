# Local review events

Native review events use Profile 1 CBOR, global type 20 and schema 1. They are
stored locally under `refs/stw/v2/private-review/TASK`; they are not in the
shared Task State tree. Event files are numbered in append order beneath `events/`.
Each new tip uses the preceding tip as its first parent and is published only
if that tip still matches. Readers validate the current ordered event tree,
event IDs and saved bindings. They do not compare earlier parent trees against
the current tree. A 512 MiB event-data bound prevents further appends before
the existing history becomes unreadable; there is no fixed event-count limit.
An old single private-review ref is left untouched and requires separate handling.

Before transfer to a public or unclassified destination, outgoing Git objects
are checked against private State and Review commits and their metadata trees
and blobs. The check follows their first-parent histories; it does not classify
Record ancestry as private. Address events name their evidence State directly.
It identifies exact Git objects, including objects reached through another ref
or history, but cannot detect content copied into different object bytes.

The common event fields use these keys:

| Key | Value |
| --- | --- |
| 0–2 | Profile 1, type 20, schema 1 |
| 3 | Event ID |
| 4 | Session ID |
| 5–7 | Repository, Task and saved Occurrence IDs |
| 8 | RevisionRef |
| 9 | Declared actor |
| 10 | Unix timestamp in seconds |
| 11 | Event payload |
| 12 | Saved Revision number |

Payload key 0 selects the event kind. A start (1) stores the pinned Git head at
key 1, an optional checkout generation at key 2, and an optional comparison
Occurrence at key 3. A finding (2) stores its classification at key 1 (1 info,
2 nit, 3 blocking), text at key 2, and optionally a file and line together at
keys 3 and 4. A reply (3) stores the original finding ID at key 1 and text at
key 2. A reply has its own event ID; it is not another top-level finding.
A finding withdrawal (4) stores the original finding ID at key 1 and its reason
at key 2. A vote (5) stores the value at key 1 and the reason at key 2, and may
store independence as a Boolean at key 3. `review finish` records the established
independence, including `true` for a proven independent reviewer and `false` for a
contributor. Missing independence is unknown. A +2 needs both a stored `true` and
continued evidence of independence today; later knowledge never promotes an
unknown vote to CLEAR. A later take
changes neither an earlier vote nor an earlier confirmation. A vote
may also store an optional array of confirmed foreign source OIDs at key 4.
An absent key means no confirmation; an empty list is omitted when writing.
Each source is bound to this vote's actor, reason and saved occurrence.
The field extends the vote payload without changing older event bytes.
A vote
withdrawal (6) stores the original vote ID at key 1 and its reason at key 2;
it never rewrites the original vote. An address (7) stores the finding ID at
key 1, the Task that made the fix at key 2, the fix Record at key 3 and the Task
State that proves it at key 4. A confirmation (8) stores the finding ID at key 1,
the address event ID at key 2 and the fix Record at key 3. It may also store
foreign source OIDs at key 4 and the reviewer's reason at key 5. Both are absent
for older confirmations; a nonempty source list requires a nonempty reason.

An event references the immutable saved Occurrence and RevisionRef; it does not
copy the Manifest. A reader must verify those links before using an event. A
session start identifies itself with the same event and session ID. Later events
retain the session's subject. Unknown schema data must not be rewritten as a
known event. The independent CBOR vectors are in `tests/task_review_codec.rs`.

Stored confirmations keep their original events even if later source evidence
makes their current independence unknown or false. Status shows the current
result and its reason; an unproven confirmation leaves its finding open and
cannot satisfy the review gate. A reviewer can start another session on that
Revision and confirm the addressed fix again with the complete evidence.
The old confirmation remains visible. Invalid event bindings or session links
still make that history unreadable; an unavailable current proof does not.

A reviewer can start a full review with `stw review start TASK/N` or compare
against an earlier occurrence of the same Task with `--base TASK/M`. Add
`--no-worktree` for a review without a checkout. When the same actor has more
than one open session, `review comment --revision TASK/N` and
`review finish --revision TASK/N` select the intended occurrence. The actor can
instead select the session with `--session ID` on either command.
The actor can
withdraw a direct vote with `stw review withdraw VOTE -m REASON`; this appends a
new event and leaves the original unchanged. `stw review status TASK/N --json`
reads the Task's local private history after validating its saved bindings. Its `check` field
contains the same review decision and missing requirements as `stw review check TASK/N`,
including `approved`, the counted `votes`, and all `missing` points. The text form
`stw review status TASK/N` shows the events followed by that same decision and the
next steps for any missing requirements. These review requirements are also used by
Task landing; other landing conditions are checked separately.
For an ID lookup, `--task TASK` on `address`, `withdraw`, or a finding
withdrawal limits the search to that Task; replies use `--revision TASK/N`.
A full ID can identify an event despite an unreadable unrelated Task, which is
reported as a warning. A prefix requires every searched history to be readable.
After a Task is finished, its finishing actor can address a finding from another
checkout with `review address FINDING --commit RECORD`. The Record must belong
to exactly one Task and match its verified Finish evidence. This association
does not close the finding; the reviewer confirms it separately.
A finding confirmation applies only to the Revision in which it was recorded.
For a later Revision, confirm the finding again in a review session of that Revision,
even when its fix Record is unchanged.

A vote is independent when the reviewer is not among the contributors of the
Task: its holders, including whoever took it over before or after the save, who
finished it, and for each of its Records the contributors of what was applied in
that Task before the Record first appears and of what the Record was taken from,
followed through every Task behind those. A Record also counts where those
Records were taken from that left the Task in the write that brought it, as an
amendment, a new message, a rebase or a squash does. Of these, only the ones
with the same change count, if there are any. Otherwise those count that no
other new Record repeats, and among them only the ones that share a file with the
Record, unless none does. What is applied later never counts, and an own earlier
Record put back
adds nobody. Copies made with `stw record copy` are traced, also with
`--no-commit` and across copies of copies. For work taken over with plain Git,
only what can be shown counts: a Record with the same patch as a Record of
another Task, or a `cherry picked from commit` line. A change that was altered
outside a Task on the way and carries no such line is not traced; the vote then carries the
notice about Git Records. Unclear origin is unknown, never independent: such a
+2 is informational, not CLEAR, and finish gives the reason in text and JSON.

For a copied commit that never belonged to any Task, an independent reviewer
can explicitly confirm its foreign origin when approving:
`stw review finish --clear --confirm-foreign-origin COMMIT -m REASON`.
Repeat `--confirm-foreign-origin` for every foreign source named in the warning.
The vote's reason explains the reviewer's check of those sources. Only positive
votes (+1 or +2) can carry this declaration. `review status TASK/N` shows the
confirmed OIDs, reviewer and reason in text and JSON. Other votes and later
occurrences do not inherit it. Sources not used by this occurrence, known Task
sources, duplicate sources, Task contributors and incomplete State evidence
are refused. This declaration confirms provenance, not correctness, and does
not replace the review of the changes.

A blocking finding on such a Task can be confirmed after its addressed fix
is saved in a newer Revision:
`stw review resolve FINDING --confirm-foreign-origin COMMIT --note REASON`.
Repeat the option for every foreign source. The confirming reviewer must be
independent of both the reviewed Task and the evidenced fix Task; contributors
and takers cannot confirm. `review status` shows the sources and reason on this
confirmation. The declaration proves only this reviewer's independence for
this confirmation and Revision. A subsequent `review finish` needs its own
explicit sources and reason; a vote never confirms a finding.

After a vote is recorded, `review finish` releases the matching local review
binding and leaves the checkout and all its files in place. The output names
that checkout and asks the reviewer to inspect and preserve its files, including
ignored files, before removing it. If releasing the binding fails, repeating the
same finish retries the release without adding a second vote. A failed vote
append leaves the binding untouched. These steps do not run `tidy`.
