#!/bin/bash
# Regenerates tests/vectors/*.id with the git binary (oracle only): builds the same contents as
# tests/it/reviews/patchid.rs::matches_git_patch_id_stable_on_known_vectors in a scratch repository.
set -eu
for _v in $(compgen -e | grep '^GIT_' || true); do unset "$_v"; done # confinement: no GIT_* variable reaches git
OUT=$(cd "$(dirname "$0")/../vectors" && pwd)
T=$(mktemp -d "${TMPDIR:-/tmp}/stw-vec.XXXXXX"); trap 'rm -rf "$T"' EXIT
cd "$T"; T=$(pwd -P); export GIT_CEILING_DIRECTORIES=$(dirname "$T") # confinement
(cd "$T" && ! git rev-parse --git-dir >/dev/null 2>&1) || { echo "$0: git finds a repository above the scratch directory $T" >&2; exit 2; }
git init -q .; git config user.name T; git config user.email t@example.com
mkdir dir; printf 'alpha\nbeta\ngamma\ndelta\nepsilon\nzeta\neta\ntheta\n' > dir/f.txt; printf 'g\n' > g.txt
git add -A; git commit -q -m base
printf 'alpha\nbeta\ngamma\nDELTA\nepsilon\nzeta\neta\ntheta\niota\n' > dir/f.txt; git rm -q g.txt; printf 'n\n' > "new file.txt"
git add -A; git commit -q -m change
git diff-tree -p --no-renames -r --root HEAD | git patch-id --stable | awk '{print $1}' > "$OUT/modify_delete_add.id"
printf 'alpha\nbeta' > dir/f.txt; git add -A; git commit -q -m nonl
git diff-tree -p --no-renames -r --root HEAD | git patch-id --stable | awk '{print $1}' > "$OUT/no_newline.id"
