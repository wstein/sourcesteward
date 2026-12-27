# Glossary

[SourceSteward 101](../README.md) · [The stw working model](working-model.md)

The terms of `stw`, with one place each where the details are. A term marked **planned** is not built yet.

- **base**: the commit a Change starts from; the commits of the Change are those above it.
  See [Author and check a Change](worktrees-and-handoff.md#author-and-check-a-change).
- **Change**: the unit of work, instead of a branch: an id, a base, a saved head and a status, with a detached
  worktree of its own. See [The path of a Change](working-model.md#the-path-of-a-change).
- **claim**: a local record of who works on a branch or Change now and in which role.
  See [Claim a local branch or Change](worktrees-and-handoff.md#claim-a-local-branch-or-change).
- **CLEAR**: `Code-Review=+2` with an explanation on one exact head, by someone other than the author and the owner of
  the Change; +1 is not enough. A pure rebase takes it along.
  See [Review a local Change](review-and-watch.md#review-a-local-change).
- **commit**: a Git commit. In a Change, `stw change commit` writes it with the `Stw-Id` trailer.
  See [Author and check a Change](worktrees-and-handoff.md#author-and-check-a-change).
- **conflict**: a place where a rebase of a Change could not merge. It is recorded with the Change and blocks landing
  until `stw change resolve` solves it or `stw undo` takes the rebase back. See [What an open conflict blocks](worktrees-and-handoff.md#what-an-open-conflict-blocks).
- **finding**: a comment of a review on a line of the saved tree, with the severity `blocking`, `nit` or `info`. An open
  blocking finding keeps the Change from being approved. See [Review](working-model.md#review).
- **follows**: what a Change sits on, a default branch or the Change below it. `stw change start` records it and
  `stw change restack ID --onto ID|BRANCH` changes it; for a record without it, it is read from the base and marked
  `derived`. `change rebase` and `change restack` use the link to choose the target. See
  [A Change on top of another Change](worktrees-and-handoff.md#a-change-on-top-of-another-change).
- **journal**: the records of the operations that `stw undo` can take back.
  See [`stw undo`](cleanup-and-recovery.md#stw-undo).
- **landed**: the status of a Change whose work has reached its target branch and that `stw` closed for it.
  See [Land the exact reviewed range](worktrees-and-handoff.md#land-the-exact-reviewed-range).
- **nit**: a finding with the severity `nit`: a small remark that does not block.
  See [Review](working-model.md#review).
- **patch set**: one saved head of a Change, the thing a review looks at; the next new head is the next patch set.
  See [Review](working-model.md#review).
- **postponed**: an open Change that rests, with a reason, until that state is ended.
  See [Work item and topic of a Change](worktrees-and-handoff.md#work-item-and-topic-of-a-change).
- **review request**: the open entry that asks for a review of a saved head. `stw review start` writes it, with or
  without a named reviewer. See [Review](working-model.md#review).
- **save**: makes the head of a Change's worktree the saved head of the Change, its next patch set: `stw change save`.
  It takes commits, not uncommitted edits, and pushes nothing.
  See [The life of a commit and of a Change](working-model.md#the-life-of-a-commit-and-of-a-change).
- **saved commits (stand)**: the saved state of a Change: its commits from the base to the head that `stw change save`
  recorded last. `stw undo` goes back to the stand before; the first one has none before it (`saved-since`).
  See [A saved stand](cleanup-and-recovery.md#a-saved-stand).
- **stack**: commits, branches or Changes that are built one on another, so the lower one comes first.
  A stack is an order; a topic is a common subject, see **topic** below.
  See [A Change on top of another Change](worktrees-and-handoff.md#a-change-on-top-of-another-change).
- **Stw-Id**: the commit trailer `Stw-Id: ID` that says which Change a commit belongs to.
  See [Which change a commit belongs to](worktrees-and-handoff.md#which-change-a-commit-belongs-to).
- **topic**: a short slug such as `claim-port` that Changes with a common subject share. A Change has none or one.
  Changes of one topic need not form a stack, and a stack need not have a topic, see **stack** above.
  A topic with an order of its Changes and a branch of its own is **planned** for 0.12 ([roadmap](../ROADMAP.md)).
  See [Work item and topic of a Change](worktrees-and-handoff.md#work-item-and-topic-of-a-change).
- **topic branch**: the branch of a collection of Changes, which `stw topic plan` and `apply` land on `main`. The
  coupling of a topic to the branch `topic/<slug>` is **planned** for 0.12 ([roadmap](../ROADMAP.md)).
  See [Land a topic branch](worktrees-and-handoff.md#land-a-topic-branch-stw-topic-plan-and-stw-topic-apply).
- **trash**: where `stw tidy apply` and `stw change abandon` move the worktree of a closed Change, so that
  `stw change reopen` can bring it back. See [the trash](cleanup-and-recovery.md#closed-change-worktrees-the-trash).
- **undo**: `stw undo` takes back an operation of the journal or a saved stand; `stw redo` puts it back.
  See [`stw undo`](cleanup-and-recovery.md#stw-undo).
- **vote**: the verdict of a reviewer on one head, `Code-Review` from -2 to +2. A negative vote of an independent
  reviewer blocks. See [Review a local Change](review-and-watch.md#review-a-local-change).
- **work item**: the planned work a Change belongs to, written `WI-<digits>` or `<owner>/<repo>#<n>`.
  See [Work item and topic of a Change](worktrees-and-handoff.md#work-item-and-topic-of-a-change).
