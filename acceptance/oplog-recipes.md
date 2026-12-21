# Operation log acceptance recipes

These recipes exercise the current CLI in a disposable repository. They create local commits and refs and install hooks only inside that repository. Use a configured Git identity and the `stw` binary being accepted. The owner observes the results before accepting new behavior; the automated equivalents remain in the Rust integration tests.

## Undo a branch ref

```sh
repo=$(mktemp -d)
git -C "$repo" init -q -b main
printf 'old\n' > "$repo/a.txt"
git -C "$repo" add a.txt
git -C "$repo" commit -qm seed
old=$(git -C "$repo" rev-parse HEAD)
git -C "$repo" switch -qc topic
printf 'new\n' > "$repo/a.txt"
git -C "$repo" add a.txt
git -C "$repo" commit -qm update
new=$(git -C "$repo" rev-parse HEAD)
git -C "$repo" switch -q main
(cd "$repo" && stw oplog undo-plan topic --to "$old")
(cd "$repo" && stw oplog undo topic --to "$old" --expect "$new" --yes)
git -C "$repo" rev-parse topic
git -C "$repo" for-each-ref refs/stw/backup/ --format='%(refname) %(objectname)'
```

The plan is read-only. Verify that `topic` points to `$old`, `main` and its worktree stay at the seed, and a backup ref points to `$new`. The undo output names the operation and the way back. A repeat with the original expectation is refused because the ref moved.

## Undo in the checked-out worktree

With the same disposable repository, run:

```sh
git -C "$repo" switch -q topic
printf 'again\n' > "$repo/a.txt"
git -C "$repo" add a.txt
git -C "$repo" commit -qm again
new=$(git -C "$repo" rev-parse HEAD)
printf 'untracked\n' > "$repo/note.txt"
(cd "$repo" && stw oplog undo-plan topic --to "$old" --keep)
(cd "$repo" && stw oplog undo topic --to "$old" --expect "$new" --keep --yes)
git -C "$repo" rev-parse HEAD
git -C "$repo" status --short
```

Verify the old commit and the old bytes of `a.txt` are restored, the untracked `note.txt` remains, and the backup ref records `$new`. With a tracked local modification the plan refuses the reset instead.

## Install hooks and inspect the status hint

```sh
(cd "$repo" && stw status --root "$repo" --offline)
(cd "$repo" && stw oplog hooks status)
(cd "$repo" && stw oplog hooks install --yes)
(cd "$repo" && stw oplog hooks status)
(cd "$repo" && stw status --root "$repo" --offline)
git -C "$repo" branch sample
git -C "$repo" branch -D sample
(cd "$repo" && stw oplog timeline)
(cd "$repo" && stw oplog hooks uninstall --yes)
```

Before installation the status hint names the missing hooks; afterwards both hooks are active and the install hint disappears. The branch operations are visible in the operation log. Uninstall removes only the owned hooks and keeps the logs. Inspect the files or use `stw oplog hooks print NAME` for the script contents. The disposable repository can be removed after the acceptance check.

## Automated checks

The corresponding fixtures are in [`oplog_undo`](../tests/it/history/oplog_undo.rs), [`oplog_undo_keep`](../tests/it/history/oplog_undo_keep.rs), [`oplog_hooks`](../tests/it/history/oplog_hooks.rs) and [`status_hook_hint`](../tests/it/observability/status_hook_hint.rs). Run the relevant tests with `cargo test --locked --test it -- oplog_undo oplog_hooks status_hook_hint` from the source tree.
