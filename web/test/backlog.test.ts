import assert from "node:assert/strict";
import { test } from "node:test";
import { parseBacklog, formatBacklog, filtered, sourceFor, usableItems, reference, COLORS } from "../src/backlog.ts";
import type { Overview, WebWorkItem } from "../src/api.gen.ts";
const item = (number: number, title: string, state = "open", priority = "P2", description = ""): WebWorkItem =>
    ({ number, id: "item" + number, title, state, priority, description, problem: null });
test("backlog routes retain filters through detail, reload and back", () => {
    const at = { repo: "repo-key", number: 42, q: "quotes & ü", state: "closed" as const };
    assert.deepEqual(parseBacklog(formatBacklog(at)), at);
    assert.deepEqual(parseBacklog("#backlog"), { repo: "", number: null, q: "", state: "open" });
    for (const hash of ["#tasks", "#task=a/b", "#backlog&repo=../x", "#backlog&wi=-1", "#backlog&wi=4294967296", "#backlog&wi=x"])
        assert.equal(parseBacklog(hash), null, hash);
    assert.equal(parseBacklog("#backlog&state=unknown")?.state, "open");
});
test("search covers reference title and description while status and priority stay distinct", () => {
    const items = [item(2, "Second", "closed", "P0"), item(1, "First", "open", "P3", "A hidden keyword"), item(3, "Urgent", "open", "P1")];
    assert.deepEqual(filtered(items, { q: "", state: "open" }).map(i => i.number), [3, 1]);
    assert.deepEqual(filtered(items, { q: "WI-0002", state: "all" }).map(i => i.number), [2]);
    assert.deepEqual(filtered(items, { q: "W3", state: "all" }).map(i => i.number), [3]);
    assert.deepEqual(filtered(items, { q: "HIDDEN KEYWORD", state: "all" }).map(i => i.number), [1]);
    assert.deepEqual(filtered(items, { q: "second", state: "closed" }).map(i => i.number), [2]);
    assert.deepEqual(filtered(items, { q: "none", state: "all" }), []);
    const broken = { ...items[0], state: null, title: null, priority: null, description: null, problem: "Not readable" };
    assert.deepEqual(filtered([broken], { q: "", state: "open" }), [broken]);
});
test("one fixed place is chosen without aggregating independent repositories", () => {
    const overview = { workspace: null, repositories: [{ key: "a", name: "root" }, { key: "b", name: "other" }] } as Overview;
    assert.equal(sourceFor(overview, "b"), "b");
    assert.equal(sourceFor({ ...overview, workspace: "root" }, "not-served"), "");
    assert.equal(sourceFor(overview, ""), "");
    assert.equal(sourceFor({ ...overview, workspace: "root" }, ""), "a");
    const shared = { ...overview, repositories: overview.repositories.map(repo => ({ ...repo, work_item_source: "same-place" })) };
    assert.equal(sourceFor(shared, ""), "a");
    assert.deepEqual(filtered([item(1, "Closed urgent", "closed", "P0"), item(2, "Open later", "open", "P3")], { q: "", state: "all" }).map(i => i.number), [2, 1]);
    assert.equal(sourceFor({ ...overview, repositories: overview.repositories.slice(1) }, ""), "b");
});
test("an unreadable source stays unknown and another answer shape is refused", () => {
    const good = { api: "v1", source: "source", items: [item(1, "Title")], problem: null };
    assert.equal(usableItems(good), true);
    assert.equal(usableItems({ ...good, source: null, items: null, problem: "Not readable" }), true);
    for (const bad of [null, {}, { ...good, api: "v2" }, { ...good, items: [{ number: 1 }] }, { ...good, items: null }])
        assert.equal(usableItems(bad), false, JSON.stringify(bad));
    assert.equal(reference(42), "WI-0042");
    assert.equal(COLORS.length, 12);
});

test("unreadable items stay ahead of readable priorities in each state filter", () => {
    const broken = { ...item(9, "Lost"), state: null, priority: null, problem: "Not readable" };
    const items = [item(1, "Open urgent", "open", "P0"), item(2, "Closed urgent", "closed", "P0"), broken];
    for (const state of ["open", "closed", "all"] as const)
        assert.equal(filtered(items, { q: "", state })[0].number, 9);
});
