# Resolve a blockage in the stw data

[SourceSteward 101](../README.md) · [Command reference](https://wstein.github.io/sourcesteward/reference/) · [Branch cleanup and recovery](cleanup-and-recovery.md)

The records of a Change live below `refs/stw/changes/<ID>/` (open) and `refs/stw/recovery/<ID>/` (closed). The `meta` ref of each holds a JSON blob with a list of facts. A damaged `meta` blob can make a command fail for every Change. This page describes how to find the one ref that causes it and how to remove it with proof and a way back.

## When this applies

A `stw` command fails for all Changes, not for one, with a data error. Example: `stw review start` or `stw review carry` reports `incomplete: head occurs at conflicting patch-set positions`.

Cause in that example (2026-12-21): the closed record `refs/stw/recovery/<ID>/meta` listed the same head twice in its edge sequence (A -> B -> C -> B), after `git reset --hard` and `stw change save`. `require_unique` in `src/change/local_review/versions.rs` loads every open and every closed Change; the loader (`Subject::load`) rejects a head that appears at two positions. One closed record therefore blocked the reviews of all other Changes.

This page does not apply when only one Change fails.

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

   In a copy, `stw review start` can fail with `incomplete: review changed during all eight append attempts`, also when the data is intact (seen in a copy with 12-character IDs; the cause is not established). To check the original data error in a repaired copy, any other result than `head occurs at conflicting patch-set positions` shows that this specific conflict no longer blocks the command. A separate refusal still needs its own assessment.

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

## Planned hardening

These changes are planned, not available: a damaged record blocks only its own Change, and `stw change save` does not write an edge that repeats a head.
