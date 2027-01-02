# Compare work with `stw diff`

`stw diff` reads a comparison without changing refs, the index, a worktree or the journal.
It uses the same file and content reader as STW Monitor. The available comparisons are:

```sh
stw diff                                  # current Record to this worktree
stw diff --task TASK                      # Task base to recorded stand
stw diff --task TASK --worktree           # Task base to its changing worktree
stw diff --revisions TASK/1 TASK/2         # two saved Revisions
stw diff --records FROM TO                # two Record OIDs or unique OID prefixes
```

Task IDs may be unique prefixes for `--task`; Revision references use the full Task ID
and a positive Revision number. A worktree comparison is labelled as changing. The
recorded stand does not include subsequent uncommitted edits.

Add `--patch` to any comparison to write a Git-compatible patch to stdout. It includes
text, binary contents, file modes and links. There is no heading or status text on stdout;
errors are on stderr. Apply it in a separate checkout at the comparison's starting point:

```sh
stw diff --patch > /tmp/work.patch
# In a separate checkout at the Record being compared:
git apply /tmp/work.patch
```

Worktree comparisons read only registered checkouts. Ignored paths and Git metadata are
excluded, links are read as links and their targets are not followed. In a worktree
comparison a secret filename is shown in the human view without its contents, and a patch
that would need them is refused. The other comparisons print recorded content, that of a
file such as `.env` too, as STW Monitor does for a Record. A nested repository that is no
recorded submodule is named in the human view and refuses a patch. Of a recorded submodule
only its commit is compared: files changed inside it do not appear, and the patch can be
empty with exit code 0, where `git diff` shows `-dirty`. A patch is also refused when it
would need an external filter or otherwise unavailable content, always without partial
stdout. File names in messages are quoted as in the patch headers.
A worktree that changes during the read can produce a different comparison on the next run.
