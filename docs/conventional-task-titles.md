# Conventional Task Titles

A [Task](working-model.md#tasks-on-main) type names the goal. A Record type describes the change. Choose each independently.

Plain titles are valid. Optionally use `type(scope): title` or `type: title`. The scope names a subject area,
never a status or assignee. `stw` does not enforce this convention. Keep existing titles.

| Title | Types |
| --- | --- |
| Task (proposed) | `implement`, `resolve`, `improve`, `investigate`, `design`, `evaluate`, `verify`, `migrate`, `maintain`, `document` |
| Record | `feat`, `fix`, `docs`, `style`, `refactor`, `perf`, `test`, `build`, `ci`, `chore`, `revert` |

**Example Source Steward Task** · `implement(serve): browse files in STW Monitor`\
Record · `feat(serve): show the files of a Record`\
Record · `fix(serve): show a picture inside a link as a link`

**Investigation** · `investigate(serve): why is a finished Task still visible?`\
If no change is needed, `stw task finish --no-change` finishes the Task without a Record.

**Open questions** · Merge `investigate` and `evaluate`? Is `resolve` too close to `stw review resolve`?
