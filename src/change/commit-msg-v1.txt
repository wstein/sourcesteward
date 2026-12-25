#!/bin/sh
# stw change hook v1
set -eu
export LC_ALL=C

# Git starts a commit hook in the worktree root. A branch, a detached checkout
# without the local marker and an archived Change all keep their own messages.
admin=$(git rev-parse --absolute-git-dir) || exit 1
common=$(git rev-parse --path-format=absolute --git-common-dir) || exit 1
[ "${admin%/*}" = "$common/worktrees" ] || exit 0
marker=$admin/stw-change-marker
[ -f "$marker" ] && [ ! -L "$marker" ] || exit 0
{
    IFS= read -r kind && IFS= read -r id && IFS= read -r owner
} < "$marker" || exit 0
[ "$kind" = stw-change ] && [ "$owner" = "$common" ] || exit 0
case "$id" in
    [!GHJKMNPQRSTVWXYZ]*|*[!0123456789ABCDEFGHJKMNPQRSTVWXYZ]*) exit 0 ;;
esac
[ "${#id}" -ge 12 ] && [ "${#id}" -le 64 ] || exit 0
git show-ref --verify --quiet "refs/stw/changes/$id/head" || exit 0
git symbolic-ref --quiet HEAD >/dev/null && exit 0
for operation in rebase-merge rebase-apply MERGE_HEAD CHERRY_PICK_HEAD REVERT_HEAD sequencer
do
    [ ! -e "$admin/$operation" ] || exit 0
done

# Keep existing lines, even a foreign or malformed one: save diagnoses it.
# Do not turn an empty message into a commit or change the subject of a fixup.
if grep -iq '^[[:space:]]*Stw-Id:' "$1" || grep -Eq '^(fixup|squash|amend)! ' "$1"; then
    exit 0
fi
[ -n "$(git stripspace --strip-comments < "$1")" ] || exit 0
git interpret-trailers --no-divider --in-place --trailer "Stw-Id: $id" -- "$1"
