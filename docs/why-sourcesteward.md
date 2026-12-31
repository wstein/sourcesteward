# See what your coding agents are doing

[Source Steward 101](examples.md) · [The stw working model](working-model.md)

An agent says it fixed a parser. Which files changed? Did the fix include a test for
empty input? Which version did a reviewer check?

## What you can inspect on main

Source Steward gives each active Task its own worktree. In a disposable test repository,
open the [Task viewer](examples.md#see-the-tasks-in-a-browser) and select the Task.
Read its Records and compare the changed files with the diff. You can check whether the
agent added the test alongside the fix. The diff alone cannot tell you whether it passed.

The author can [finish and save the Task](working-model.md#tasks-on-main). The result is a
Revision, an immutable version of the work.

## What is planned

An independent reviewer will check that Revision. If the author then changes how the
parser handles empty input, the earlier verdict will still describe the earlier behavior.
The new behavior will need another review before integration under the review policy.

The existing [Change review commands](review-and-watch.md#review-a-local-change)
act on saved patch sets of Changes. They cannot approve a Task Revision.
