import assert from "node:assert/strict";
import { test } from "node:test";
import { fit, labelTitle } from "../src/labels.ts";

const labels = [
    { kind: "tag" as const, name: "v2.0" },
    { kind: "branch" as const, name: "old" },
    { kind: "stream" as const, name: "main" },
    { kind: "head" as const, name: "HEAD" },
];
const names = (found: { name: string }[]) => found.map(label => label.name);

test("HEAD and the Stream stand first and what has no room is counted", () => {
    const all = fit(labels, 1000);
    assert.deepEqual(names(all.shown), ["HEAD", "main", "old", "v2.0"]);
    assert.deepEqual(all.rest, []);
    const some = fit(labels, 120);
    assert.deepEqual(names(some.shown), ["HEAD", "main"]);
    assert.deepEqual(names(some.rest), ["old", "v2.0"]);
});

test("HEAD and the Stream show without room, as does a first label; no labels give none", () => {
    assert.deepEqual(names(fit(labels, 0).shown), ["HEAD", "main"]);
    assert.deepEqual(names(fit(labels.slice(0, 2), 0).shown), ["old"]);
    assert.deepEqual(fit(labels, -1).shown, []);
    assert.equal(fit(labels, -1).rest.length, labels.length);
    assert.deepEqual(fit([], 100), { shown: [], rest: [] });
});

test("the tooltip of a label names it, which may be cut short", () => {
    assert.equal(labelTitle({ kind: "branch", name: "feature/a-very-long-name" }), "branch: feature/a-very-long-name");
});
