# What `stw` does not do

[SourceSteward 101](../README.md) · [Roadmap](../ROADMAP.md) · [Development and compatibility](development.md)

This list keeps expectations clear. Each line names the reason or the alternative.

- **Writing to GitHub is limited to pushes.** `stw` pushes branches and, with `stw push --data`, records. Today it opens and edits no pull request; that is planned with topic and shipping ([roadmap](../ROADMAP.md)). It posts no comments, marks nothing ready and changes no settings. It does not use GitHub's merge; the owner-only `stw topic apply` pushes a topic branch to `main`, waits until GitHub reports its pull request as merged, and deletes the branch. `stw watch`, `stw review`, `stw ready-check` and `stw inspect` only read ([review and watch](review-and-watch.md)). Use `gh` or the web interface to open a pull request, comment, mark ready or merge.
- **No merge, tag or release command.** The command list in the [command reference](https://wstein.github.io/sourcesteward/reference/) has none. The repository owner decides on merges and releases.
- **No long-running service.** Each command runs once. `stw watch --stream` stays in the foreground and prints until you stop it. A local server for the web UI, `stw serve`, is planned for 0.10, after a trial in 0.9 ([roadmap](../ROADMAP.md)).
- **Recovery scope.** `stw oplog undo` restores one branch from the operation log. Use `stw tidy restore` and `stw sync restore` for their respective recovery flows.
- **No jj (Jujutsu) support.** It may work in a colocated Git repository, without a test and without a promise. Git remains the repository model. The conflict workflow stores per-path formulas in STW data and materializes markers in the commit tree. Only marker text is visible if a conflict commit lacks its record. The model and algorithm follow the description of [Jujutsu](https://github.com/jj-vcs/jj) (Apache-2.0); implementation is independent, with no copied jj code or jj dependency ([conflict workflow decision](migration-plan.md#conflict-workflow-decision-2026-12-20)).
- **No in-memory rerere.** `stw change resolve` invokes Git rerere only during explicit resolution, using command-local `-c` flags and the shared Git cache. Rebase and prediction use the stored formula; neither invokes rerere ([conflict workflow decision](migration-plan.md#conflict-workflow-decision-2026-12-20)).
- **Plain Git shows the markers of an open conflict.** A Change with an open conflict has conflict markers in the files of its commits, so `git show`, a build or an editor sees them. `stw change land` and `stw change publish` refuse such a Change until `stw change resolve` has solved it.
- **`git push --mirror` is not limited.** It sends every ref, also those under `refs/stw/`, including local records and messages. A normal `git push` of a branch does not. Use `git push` or `stw push`.
- **Limited sparse checkout coverage.** `stw oplog undo --keep` refuses a repository with `core.sparseCheckout`. Fast-forward tests cover hidden edits under `skip-worktree` and an update to an excluded file. Other sparse checkout cases are untested ([cleanup and recovery](cleanup-and-recovery.md), [development](development.md)).

For what is planned, see the [roadmap](../ROADMAP.md).
