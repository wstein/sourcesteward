import assert from "node:assert/strict";
import { test } from "node:test";
import { convention } from "../src/prefix.ts";

test("a prefix is split off with its kind, its scope and its mark for a break", () => {
    assert.deepEqual(convention("fix: report it"), { prefix: "fix:", kind: "fix", breaking: false, rest: "report it" });
    assert.deepEqual(convention("feat(cli)!: drop the flag"), { prefix: "feat(cli)!:", kind: "feat", breaking: true, rest: "drop the flag" });
    const kinds = ["fix", "revert", "feat", "docs", "test", "perf", "chore", "refactor", "constructor"];
    assert.deepEqual(kinds.map(type => convention(type + ": x")?.kind),
        ["fix", "fix", "feat", "docs", "test", "perf", "other", "other", "other"]);
});

test("a title without a prefix stays as it is", () => {
    for (const title of ["Skip ignored directories", "Windows: paths with a space", "fix:no space", "fix: ", "a fix: later", ""])
        assert.equal(convention(title), null, title);
});

test("a scope may hold a hyphen, a comma and a space", () => {
    assert.deepEqual(convention("fix(task-view): x"), { prefix: "fix(task-view):", kind: "fix", breaking: false, rest: "x" });
    assert.deepEqual(convention("docs(a, b): y"), { prefix: "docs(a, b):", kind: "docs", breaking: false, rest: "y" });
});
