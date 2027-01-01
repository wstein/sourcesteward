import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { column, convention } from "../src/prefix.ts";

test("a prefix is split off with its kind, its scope and its mark for a break", () => {
    assert.deepEqual(convention("fix: report it"), { prefix: "fix:", type: "fix", scope: "", kind: "fix", breaking: false, rest: "report it" });
    assert.deepEqual(convention("feat(cli)!: drop the flag"), { prefix: "feat(cli)!:", type: "feat", scope: "cli", kind: "feat", breaking: true, rest: "drop the flag" });
    const kinds = ["fix", "revert", "feat", "docs", "test", "perf", "chore", "refactor", "constructor"];
    assert.deepEqual(kinds.map(type => convention(type + ": x")?.kind),
        ["fix", "fix", "feat", "docs", "test", "perf", "other", "other", "other"]);
});

test("a title without a prefix stays as it is", () => {
    for (const title of ["Skip ignored directories", "Windows: paths with a space", "fix:no space", "fix: ", "a fix: later", ""])
        assert.equal(convention(title), null, title);
});

test("a scope may hold a hyphen, a comma and a space", () => {
    assert.deepEqual(convention("fix(task-view): x"), { prefix: "fix(task-view):", type: "fix", scope: "task-view", kind: "fix", breaking: false, rest: "x" });
    assert.deepEqual(convention("docs(a, b): y"), { prefix: "docs(a, b):", type: "docs", scope: "a, b", kind: "docs", breaking: false, rest: "y" });
});

test("a list holds each prefix once, breaks apart, and no column without one", () => {
    assert.deepEqual(column(["fix(b): x", "feat(a): y", "fix(b): z", "impl(c)!: w", "plain"]),
        {
            full: '"feat(a):\\a fix(b):"', bold: '"impl(c)!:"', short: '"feat(a):\\a fix(b):"', boldShort: '"impl(c)!:"',
            types: '"feat:\\a fix:"', boldTypes: '"impl!:"',
        });
    assert.equal(column(['fix("a"\\): x'])?.full, '"fix(\\"a\\"\\\\):"');
    // A scope is cut to its first letter, which a browser draws even when nothing else fits.
    assert.equal(column(["investigate(performance): x"])?.short, '"investigate(p…):"');
    assert.equal(column(["Skip ignored directories"]), null);
});

test("one prefix far longer than the others does not widen the column", () => {
    const short = ["fix: a", "feat(cli): b", "doc: c", "impl(core): d", "maint: e"];
    const found = column([...short, "improve(everything-at-once): f"]);
    assert.ok(found && !found.full.includes("everything"), found?.full);
    // Its type still has its place.
    assert.ok(found.short.includes("improve(e…):"), found.short);
    assert.ok(column(Array(3).fill("improve(everything-at-once): f"))?.full.includes("everything"));
});

test("with several repositories a phone shows the files", () => {
    const css = readFileSync(new URL("../src/app.css", import.meta.url), "utf8");
    const several = '.log[data-two][data-several] .log-body[data-give~="7"]';
    assert.ok(css.includes("@container log (min-width: 22.5rem) {\n  " + several + " .log-grid { --files: max-content; }\n  " + several + " .log-files { position: static;"));
});
