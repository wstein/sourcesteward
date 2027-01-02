# Conventional Task Titles

A [Task](working-model.md#tasks-on-main) type makes the goal clear as soon as you create the Task, even if you
never add a Record. A Record describes what changed.

**The Task vocabulary is on trial and may change.**

Plain titles are valid. For `type(scope): title` or `type: title`, choose the canonical short name for the
Task’s intended result, regardless of the work in each Record. The optional scope names a subject area,
never a status or assignee. `stw` does not enforce this convention. Keep existing titles.

| Task type | Goal | Status |
| --- | --- | --- |
| `impl` | Add a capability | in use |
| `imprv` | Make a feature more useful | in use |
| `doc` | Explain how something works | in use |
| `maint` | Keep a system working | in use |
| `solve` | Remove a problem | proposed |
| `explore` | Find an explanation | proposed |
| `eval` | Assess an option | proposed |
| `design` | Define a solution | proposed |
| `verify` | Confirm a claim | proposed |
| `migrate` | Move to a new system | proposed |

`imprv` was written `improve` before. That spelling is still recognized, and titles that have it stay as they are.

Record types such as `feat`, `fix`, `docs`, `style`, `refactor`, `perf`, `test`, `build`, `ci`, `chore` and `revert` are independent of Task types.

**Source Steward examples**

- Task · `impl(monitor): browse files in STW Monitor`
  - Record · `feat(monitor): show the files of a Record`
  - Record · `fix(monitor): show a picture inside a link as a link`
- Task · `explore(monitor): find why a finished Task stays visible`\
  If nothing changed, use `stw task finish --no-change` to finish without a Record.

**Open questions** · Which Task types do we need? Should `explore` and `eval` be separate?
