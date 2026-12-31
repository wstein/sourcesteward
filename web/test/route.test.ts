import assert from "node:assert/strict";
import { test } from "node:test";
import { address, format, parse } from "../src/route.ts";
import { counted, figure, mark, note, portion } from "../src/task.ts";

const oid = "0123456789abcdef0123456789abcdef01234567";

test("an address round trips and nothing else reaches a request", () => {
    for (const route of [
        { repo: "local-ab12", task: "7K3Q", tab: "records" as const, commit: null },
        { repo: "local-ab12", task: "7K3Q", tab: "files" as const, commit: oid },
    ]) assert.deepEqual(parse(format(route)), route);
    for (const bad of ["", "#overview", "#task=a", "#task=a/../b", "#task=a/b/c", "#task=a%2F..%2F/b", "#task=a/b?x"])
        assert.equal(parse(bad), null, bad);
    assert.equal(parse("#task=a/b&commit=HEAD")?.commit, null);
    assert.equal(parse("#task=a/b&tab=other")?.tab, "records");
    assert.equal(address({ repo: "a", task: "b" }), "/api/v1/tasks/a/b");
});

const file = {
    path: "f", old_path: null, similarity: null, status: "modified" as const, kind: "text" as const,
    added: null, removed: 0, mode: null, unsaved: false, untracked: false,
};

test("unknown is never 0 and a secret file says why it is empty", () => {
    assert.equal(figure(file), "+? −0");
    assert.equal(figure({ ...file, kind: "secret" }), "Content not shown (sensitive path)");
    assert.equal(figure({ ...file, kind: "binary", mode: "100644 → 100755" }), "binary · mode 100644 → 100755");
    assert.equal(mark(file), "");
    assert.equal(mark({ ...file, unsaved: true, untracked: true }), "untracked");
    assert.equal(mark({ ...file, unsaved: true }), "not committed");
    assert.equal(counted("Records", null), "Records · ?");
    assert.equal(counted("Records", 2, 1), "Records · 2 +1");
    assert.equal(portion(500, 700), 700);
});

test("a Task without the usual content says so", () => {
    const page = (state: string, checkout: string | null = null) =>
        ({ task: { state }, checkout, records: [] }) as unknown as Parameters<typeof note>[0];
    assert.match(note(page("planned")), /no commits and no files/);
    assert.match(note(page("unreadable")), /Nothing is known/);
    assert.match(note(page("elsewhere")), /unknown/);
    assert.match(note(page("landed")), /checkout is gone/);
    assert.equal(note(page("in-work", "/w")), "");
});
