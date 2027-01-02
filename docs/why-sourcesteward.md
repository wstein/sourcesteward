# See what your coding agents are doing

[Source Steward 101](examples.md) · [The stw working model](working-model.md)

An agent says it fixed a parser. Which files changed? Did the fix include a test for
empty input? Which version did a reviewer check?

## What you can inspect on main

Source Steward gives each active Task its own worktree. In a disposable test repository,
open [STW Monitor](examples.md#see-the-tasks-in-a-browser) and select the Task.
Read its Records and compare the changed files with the diff. You can check whether the
agent added the test alongside the fix. The diff alone cannot tell you whether it passed.

The author can [finish and save the Task](working-model.md#tasks-on-main). The result is a
Revision, an immutable version of the work.

## Review and land on main

An independent reviewer checks that Revision with `stw review start TASK/N` and records
a vote with `stw review finish`. `stw review check TASK/N` shows whether its review
requirements are fulfilled and names any missing points. `stw task land TASK` requires
an effective independent approval of that saved Revision before it integrates the Task.

If the author changes how the parser handles empty input and saves another Revision,
the earlier verdict still describes the earlier behavior. The new Revision needs its own review.
Task review and landing are available in development builds on `main`, but are not yet
in a public release. Landing several Tasks together in a Topic remains planned.

The earlier [Change review commands](review-and-watch.md#review-a-local-change)
act on saved patch sets of Changes; their verdicts do not approve Task Revisions.
