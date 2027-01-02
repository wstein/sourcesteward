# Glossary

[Source Steward 101](examples.md) · [The stw working model](working-model.md)

The terms of `stw`, with links to further details where available. A term marked **planned** is not built yet.

- **abandon**: gives a Task up and keeps its work: `stw task abandon`.
  See [Abandon a Task](working-model.md#abandon-a-task).
- **base**: the commit a Change starts from; the commits of the Change are those above it.
  See [Author and check a Change](worktrees-and-handoff.md#author-and-check-a-change).
- **Change**: the unit of work, instead of a branch: an id, a base, a saved head and a status, with a detached
  worktree of its own. See [The path of a Change](working-model.md#the-path-of-a-change).
- **claim**: a local note of who works on a branch or Change now and in which role.
  See [Claim a local branch or Change](worktrees-and-handoff.md#claim-a-local-branch-or-change).
- **CLEAR**: `Code-Review=+2` with an explanation on one exact head, by someone other than the author and the owner of
  the Change; +1 is not enough. A pure rebase takes it along.
  See [Review a local Change](review-and-watch.md#review-a-local-change).
- **commit**: to create a **Record** with [`stw commit`](worktrees-and-handoff.md#commit-stw-record-commit) or plain Git.
  In a Change, `stw commit` adds the [`Stw-Id` trailer](worktrees-and-handoff.md#which-change-a-commit-belongs-to).
- **conflict**: a place where a rebase of a Change could not merge. It is recorded with the Change and blocks landing
  until `stw change resolve` solves it or `stw undo` takes the rebase back. See [What an open conflict blocks](worktrees-and-handoff.md#what-an-open-conflict-blocks).
- **finding**: a comment of a review on a line of the saved tree, with the severity `blocking`, `nit` or `info`. An open
  blocking finding keeps the Change from being approved. See [Review](working-model.md#review).
- **follows**: what a Change sits on, a default branch or the Change below it. `stw change start` records it and
  `stw change restack ID --onto ID|BRANCH` changes it; for an entry without it, it is read from the base and marked
  `derived`. `change rebase` and `change restack` use the link to choose the target. See
  [A Change on top of another Change](worktrees-and-handoff.md#a-change-on-top-of-another-change).
- **journal**: entries for operations that [`stw undo`](cleanup-and-recovery.md#stw-undo) can take back.
- **landed**: the status of a Change whose work has reached its target branch and that `stw` closed for it.
  See [Land the exact reviewed range](worktrees-and-handoff.md#land-the-exact-reviewed-range).
- **nit**: a finding with the severity `nit`: a small remark that does not block.
  See [Review](working-model.md#review).
- **patch set**: one saved head of a Change, the thing a review looks at; the next new head is the next patch set.
  See [Review](working-model.md#review).
- **postponed**: an open Change that rests, with a reason, until that state is ended.
  See [Work item and topic of a Change](worktrees-and-handoff.md#work-item-and-topic-of-a-change).
- **Record**: the immutable result of committing. A Record is stored as a native Git commit and identified by its Git OID.
- **reopen**: takes up an abandoned Task, or gives a finished Task that has not landed its claim again, for rework: `stw task reopen`.
- **review request**: the open entry that asks for a review of a saved head. `stw review start` writes it, with or
  without a named reviewer. See [Review](working-model.md#review).
- **Revision**: a saved, immutable state of a Task in a repository registered with `stw init`.
- **save**: makes the head of a Change's worktree the saved head of the Change, its next patch set: `stw change save`.
  It takes commits, not uncommitted edits, and pushes nothing.
  See [The life of a commit and of a Change](working-model.md#the-life-of-a-commit-and-of-a-change).
- **saved commits (stand)**: the saved state of a Change: its commits from the base to the head that `stw change save`
  recorded last. `stw undo` goes back to the stand before; the first one has none before it (`saved-since`).
  See [A saved stand](cleanup-and-recovery.md#a-saved-stand).
- **stack**: commits, branches or Changes that are built one on another, so the lower one comes first.
  For Changes, a stack gives the order and a topic names the common subject.
  See [A Change on top of another Change](worktrees-and-handoff.md#a-change-on-top-of-another-change).
- **Stream**: the authoritative history into which work is integrated in a repository registered with `stw init`.
  Enforcing an append-only history is **planned**.
- **Stw-Id**: the commit trailer `Stw-Id: ID` that says which Change a commit belongs to.
  See [Which change a commit belongs to](worktrees-and-handoff.md#which-change-a-commit-belongs-to).
- **take**: gives a started Task to another author, who then holds it: `stw task take`.
- **Task**: the Records that belong together as one unit of work with a target Stream in a repository registered
  with `stw init`. A Record made with plain Git in the Task worktree is assigned to the Task only when `stw`
  takes it over, for example on the next successful `stw commit`.
- **Topic**: **planned** in repositories registered with `stw init` as an ordered group of Tasks that can be integrated
  together. For Changes, a topic is an optional [slug](worktrees-and-handoff.md#work-item-and-topic-of-a-change)
  such as `claim-port` that a Change can share with other Changes on the same subject, even across stacks.
- **topic branch**: a Git branch that holds the Changes to land together on `main`.
  See [Land a topic branch](worktrees-and-handoff.md#land-a-topic-branch-stw-topic-plan-and-stw-topic-apply).
- **trash**: where `stw tidy apply` and `stw change abandon` move the worktree of a closed Change, so that
  `stw change reopen` can bring it back. See [the trash](cleanup-and-recovery.md#closed-change-worktrees-the-trash).
- **undo**: `stw undo` takes back an operation of the journal or a saved stand; `stw redo` puts it back.
  See [`stw undo`](cleanup-and-recovery.md#stw-undo).
- **vote**: the verdict of a reviewer on one head, `Code-Review` from -2 to +2. A negative vote of an independent
  reviewer blocks. See [Review a local Change](review-and-watch.md#review-a-local-change).
- **work item**: planned work, written `WI-<digits>`. In a repository registered with `stw init`,
  [`stw wi`](working-model.md#work-items) keeps it with its description and versions. A Task
  [links to work items](working-model.md#work-items) by their numbers and takes only numbers that exist, while a Change
  takes any. A Change names the work item it
  belongs to, as `WI-<digits>` or `<owner>/<repo>#<n>`.
  See [Work item and topic of a Change](worktrees-and-handoff.md#work-item-and-topic-of-a-change).
