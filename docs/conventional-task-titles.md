# Conventional Task Titles

A [Task](working-model.md#tasks-on-main) names the goal. A Record describes the change. Choose their types independently.

Plain titles are valid. For `type(scope): title` or `type: title`, use the canonical short name.
The optional scope names a subject area, never a status or assignee. `stw` does not enforce this convention.
Keep existing titles.

| Title | Types |
| --- | --- |
| Task (trial) | `impl` (implement), `improve`, `doc` (document), `maint` (maintain) |
| Task (proposed) | `solve`, `explore`, `eval` (evaluate), `design`, `verify`, `migrate` |
| Record | `feat`, `fix`, `docs`, `style`, `refactor`, `perf`, `test`, `build`, `ci`, `chore`, `revert` |

**Example Source Steward Task** · `impl(serve): browse files in STW Monitor`\
Record · `feat(serve): show the files of a Record`\
Record · `fix(serve): show a picture inside a link as a link`

**Investigation** · `explore(serve): why is a finished Task still visible?`\
If no change is needed, `stw task finish --no-change` finishes the Task without a Record.

**Open questions** · Which Task types earn a place? Do we need both `explore` and `eval`?
