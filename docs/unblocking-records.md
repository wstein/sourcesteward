# Resolve a blockage in the stw data

[SourceSteward 101](../README.md) · [Command reference](https://wstein.github.io/sourcesteward/reference/) · [Branch cleanup and recovery](cleanup-and-recovery.md)

The records of a Change live below `refs/stw/changes/<ID>/` (open) and `refs/stw/recovery/<ID>/` (closed). The `meta` ref of each holds a JSON blob with a list of facts. A damaged `meta` blob blocks operations on its own Change and checks of stacked Changes that depend on it; unrelated Changes remain readable, with a warning about the broken entry. This page records an older incident that blocked every Change, and a copy-first procedure to diagnose a record and ask for its removal with proof and a way back.

## Inspect local records

Run `stw doctor records -C <REPO>` or add `--json` for a single JSON object. The doctor inventories local `refs/stw/`, including packed refs, checks the supported record formats and required objects, and names affected refs and generic record types. It never writes to the repository, starts a repair, or accesses the network. The output excludes record contents.

In JSON, `schema_version` is 1. Each diagnostic has `ref` (an escaped ref name, or null for an inventory-wide problem), `code` and `lost_kind` (the type of record or object being checked). Diagnostic codes are:

- `unreadable`: a ref or required object could not be read.
- `truncated`: the JSON ends before the record is complete.
- `dangling`: a required object or partner ref is missing.
- `schema-invalid`: a record or object has the wrong format or type.
- `unsupported`: a record uses an unsupported format.
- `record-too-large`: the record exceeds its read limit, for example the 1 MiB event limit.
- `inventory-incomplete`: a partner ref could not be confirmed because the inventory is incomplete.

A complete report without findings exits 0. Findings or an incomplete scan exit 1. An incomplete report sets `complete` to false and reports `incomplete_reason` as `repository`, `inventory`, `budget`, `unsupported` or `record-size`. It is null on a complete report. The counts `refs_seen`, `refs_checked` and `unchecked_count` describe only observed refs when the inventory is incomplete.

The scan has a ten-second budget and bounded reads. It checks required objects for readability. Use `git fsck` to verify object contents against their IDs. The doctor does not walk arbitrary commit history or examine operation journal files. Ownership consistency between Change records and commit trailers is not checked yet (`ownership_checked: false`).

## When this applies

A command on one Change fails with a data error. Current diagnostics identify the Change and the conflicting head, for example `head occurs at conflicting patch-set positions`. Reads of other Changes can report that entry as a warning without refusing the unrelated operation.

Cause in that example (2026-12-21): the closed record `refs/stw/recovery/<ID>/meta` listed the same head twice in its edge sequence (A -> B -> C -> B), after `git reset --hard` and `stw change save`. At that time the review uniqueness check loaded every open and closed Change, and `Subject::load` rejected a head at two positions. One closed record therefore blocked the reviews of all other Changes. Per-record isolation confines that failure to the damaged Change and checks of its dependent stacked Changes; `tests/it/changes/change_broken_entry.rs` covers the old incident and the current behavior.

Use the procedure only after identifying a damaged record. A refusal caused by permissions, an outdated head or another ordinary gate needs its own diagnosis.

## Steps

1. Work on a copy, not on the real repository. `stw` needs a work tree, so make a mirror and a clone of it. Replace `<REPO>` and `<SCRATCH>` (a directory outside every repository).

```sh
git clone --mirror <REPO> <SCRATCH>/mirror.git
git clone <SCRATCH>/mirror.git <SCRATCH>/copy
git -C <SCRATCH>/copy fetch <SCRATCH>/mirror.git 'refs/stw/*:refs/stw/*'
git -C <SCRATCH>/copy for-each-ref refs/stw/ --format='%(refname)' | wc -l
```

   The count must be the same as `git -C <REPO> for-each-ref refs/stw/ | wc -l`. Run `stw` against the copy with `-C <SCRATCH>/copy` or from inside it.

2. Find the cause in the source and with an experiment. The error text names the check; `grep -rn "<error text>" src` finds it. This script lists every `meta` ref whose edge sequence names a head twice. Run it inside the copy.

```sh
git for-each-ref 'refs/stw/changes/*/meta' 'refs/stw/recovery/*/meta' --format='%(refname)' |
while read -r ref; do
  git cat-file -p "$ref" | python3 -I -c '
import json, sys
seen, dup = set(), set()
for fact in json.load(sys.stdin).get("facts", []):
    if fact.get("k") == "edge":
        if fact["new"] in seen:
            dup.add(fact["new"])
        seen.add(fact["new"])
for head in sorted(dup):
    print(sys.argv[1], head)
' "$ref"
done
```

   Each output line is a ref and the head it names twice. Other causes need another script; the principle is the same: name the ref that triggers the error.

3. Test the smallest action in the copy: delete or change exactly one ref, then repeat the commands that failed before.

```sh
git -C <SCRATCH>/copy update-ref -d refs/stw/recovery/<ID>/meta <old hash>
stw review start change:<ID> -C <SCRATCH>/copy --reviewer <reviewer>
```

   The result of each earlier failing command goes into the request to the owner.

   In a copy, `stw review start` can fail with `incomplete: review changed during all eight append attempts` even when the data is intact (seen with 12-character IDs; the cause is not established). A different error alone does not prove that the patch-set conflict is gone: the command may have refused before loading that record. Verify the repaired patch-set sequence directly, or show that the same command reached and passed record loading. Keep the result UNKNOWN when that stage was not reached. Diagnose any subsequent refusal separately.

4. Ask the owner for approval. The approval names the exact command, for example `git update-ref -d refs/stw/recovery/<ID>/meta <old hash>`. A command name alone is not an approval. A `stw` command that does not exist is not an approval either: `stw change purge <ID>` does not exist, and `stw change purge` (options `--older-than`, `--max-size`, `--apply`, `--plan-sum`) only deletes entries of the trash of closed worktrees, see [the trash](cleanup-and-recovery.md#closed-change-worktrees-the-trash).

5. Run it on the real repository with a backup first.

```sh
git -C <REPO> for-each-ref refs/stw/ --format='%(refname) %(objectname)' > <SCRATCH>/refs-before.txt
git -C <REPO> cat-file -p refs/stw/recovery/<ID>/meta > <SCRATCH>/meta-<ID>.json
git -C <REPO> update-ref -d refs/stw/recovery/<ID>/meta <old hash>
git -C <REPO> for-each-ref refs/stw/ --format='%(refname) %(objectname)' > <SCRATCH>/refs-after.txt
diff <SCRATCH>/refs-before.txt <SCRATCH>/refs-after.txt
```

   `diff` shows exactly the one line of the deleted ref. Then repeat the command that failed before.

   Way back, as long as no `git gc` removed the blob: `git -C <REPO> update-ref <ref> <old hash>`. The blob copy `<SCRATCH>/meta-<ID>.json` also allows `git -C <REPO> hash-object -w <SCRATCH>/meta-<ID>.json` and `git -C <REPO> update-ref <ref> <that hash>`. `<SCRATCH>` lies outside every repository.

## What is not deleted

- The recovery refs `head` and `pred/*` of a Change: they keep its commits reachable.
- The review refs below `refs/stw/review/` of other Changes.
- Nothing is pushed and `git gc --prune` is not run.

## Current guards

A damaged record blocks operations on its own Change and checks of stacked Changes that depend on it; unrelated operations report a warning for it. `stw change save` refuses an edge that would repeat a head at another patch-set position. These guards are implemented, not planned follow-ups.
