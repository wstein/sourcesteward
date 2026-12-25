#!/bin/sh
# stw change hook v3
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

# commit -v appends a patch after a commented scissors line. Git knows
# the comment prefix. The patch can contain both a subject and an old id.
cut=$(printf '%s\n' '------------------------ >8 ------------------------' | git stripspace --comment-lines)
above=$(awk -v cut="$cut" '$0 == cut { exit } { print }' < "$1")
# Git sets GIT_EDITOR=: when there was no editor (for example -m).
# Only the default cleanup depends on the editor. Git does not pass
# an explicit --cleanup option to commit-msg.
cleanup=$(git config --get commit.cleanup || echo default)
case "$cleanup" in
    strip) strip=true ;;
    whitespace|verbatim|scissors) strip=false ;;
    *) if [ "${GIT_EDITOR-}" = : ]; then strip=false; else strip=true; fi ;;
esac
if [ "$strip" = true ]; then
    message=$(printf '%s\n' "$above" | git stripspace --strip-comments)
else
    message=$(printf '%s\n' "$above" | git stripspace)
fi
case "$message" in
    ''|fixup!\ *|squash!\ *|amend!\ *) exit 0 ;;
esac
# Keep this hook usable with Git alone. Match the types and scopes of
# lint_pr::conventional. A failed advisory check cannot veto a commit.
advise() {
    subject=$(printf '%s\n' "$message" | sed -n '1p') || return 0
    if ! printf '%s\n' "$subject" | grep -Eq '^(feat|fix|docs|style|refactor|perf|test|build|ci|chore|revert)(\([a-zA-Z0-9._/-]+\))?!?: [^[:space:]]'; then
        echo 'warning: use a Conventional Commits subject, for example fix(cli): show the target'
        return 0
    fi
    case "$subject" in
        feat:*|feat\(*|feat!:*|fix:*|fix\(*|fix!:*) ;;
        *) return 0 ;;
    esac
    trailers=$(printf '%s\n' "$message" | git -c trailer.separators=: interpret-trailers --parse --no-divider) || return 0
    # changelog-draft folds case only for the opt-out.
    if ! printf '%s\n' "$trailers" | grep -Eq '^User-visible:[[:space:]]*[^[:space:]]' &&
       ! printf '%s\n' "$trailers" | grep -Eiq '^Changelog:[[:space:]]*skip[[:space:]]*$'; then
        echo 'warning: add User-visible: <one sentence> or Changelog: skip to the trailers'
    fi
}
advise >&2 || :
# Keep existing lines, even a foreign or malformed one: save diagnoses it.
if printf '%s\n' "$above" | grep -iq '^[[:space:]]*Stw-Id:'; then
    exit 0
fi
# Git inserts the trailer above the scissors and keeps the editor buffer.
git interpret-trailers --no-divider --in-place --trailer "Stw-Id: $id" -- "$1"
