import assert from "node:assert/strict";
import { test } from "node:test";
import type { Overview, WebRepository, WebTask } from "../src/api.gen.ts";
import { activity, age, entries, FOCUS_LIMIT, groups, number, numbers, open, partial, people, repoTone, rowKey, SHOWN, toggled, tone, unavailable } from "../src/model.ts";

const now = 1_000_000_000;
const task = (id: string, state: WebTask["state"], since: number | null, holder: string | null = null): WebTask => ({
    id, short: id, title: id, state, since, holder, stream: "main", worktree: null, created_at: null,
    claimed_at: null, copied: false, records: null, record: null, record_at: null, activity: [], author: null, tool: null, work: null, finished_by: null,
});
const repo = (name: string, tasks: WebTask[]): WebRepository => ({
    key: name, id: name, name, registered: true, branch: "main", files: 0, upstream: null, ahead: null, behind: null,
    fetched_at: null, problem: null, push: null, tasks,
});
const ago = (seconds: number) => now / 1000 - seconds;
const overview: Overview = {
    api: "v1", version: "x", unavailable: [],
    repositories: [
        repo("b", [task("1", "planned", ago(10)), task("2", "in-work", ago(7200), "sol"), task("3", "landed", null)]),
        repo("a", [task("4", "on-stream", ago(60)), task("5", "elsewhere", null, "ada"), task("6", "abandoned", null)]),
    ],
};
const shape = (order: Parameters<typeof groups>[1]) =>
    groups(entries(overview), order, now).map(group => [group.title, group.entries.map(e => e.task.id).join("")]);

test("finished task has its own visible state", () => {
    assert.equal(SHOWN["finished"]?.badge, "Finished");
    assert.match(people({ ...task("done", "finished", null), finished_by: "starter" }), /Finished by: starter/);
});

test("a Task finished without a Record is not active work", () => {
    const done = { ...task("7", "finished", null), records: 0 };
    const waiting = { ...task("8", "finished", null), records: 2 };
    assert.deepEqual(open(repo("c", [done, waiting])).map(found => found.id), ["8"]);
});

test("ended Tasks are not active work", () => {
    assert.deepEqual(entries(overview).map(e => e.task.id), ["1", "2", "4", "5"]);
});
test("the four orders", () => {
    assert.deepEqual(shape("state"), [["On main, not finished", "4"], ["In work", "2"], ["Elsewhere or interrupted", "5"], ["Planned", "1"]]);
    assert.deepEqual(shape("age"), [["Time in state", "1425"]]);
    assert.deepEqual(shape("repo"), [["a", "45"], ["b", "21"]]);
    assert.deepEqual(shape("agent"), [["Other agent", "25"], ["Nobody", "14"]]);
});
test("ages and their colours", () => {
    assert.equal(age(null, now), "");
    assert.equal(age(ago(7200), now), "2h");
    assert.equal(tone("in-work", null, now), "unknown");
    assert.equal(tone("in-work", ago(3600), now), "calm");
    assert.equal(tone("not-started", ago(5 * 3600), now), "warn");
    assert.equal(tone("unsaved", ago(9 * 3600), now), "red");
    assert.equal(tone("planned", ago(90 * 3600), now), "calm");
    assert.equal(tone("on-stream", ago(5 * 3600), now), "calm");
});
test("the light of a repository", () => {
    const base = repo("a", []);
    assert.equal(repoTone(base), "local");
    const tracked = { ...base, upstream: "origin/main", ahead: 0, behind: 0 };
    assert.equal(repoTone(tracked), "clean");
    assert.equal(repoTone({ ...tracked, files: 1 }), "pending");
    assert.equal(repoTone({ ...tracked, ahead: 1, behind: 1 }), "bad");
    assert.equal(repoTone({ ...tracked, ahead: null }), "bad");
    assert.equal(repoTone({ ...base, problem: "cannot read the checkout" }), "bad");
});
test("the page has the words for what is not available", () => {
    assert.equal(unavailable(["votes", "needs-owner"]), "review votes, what is your turn besides pushes");
});
test("two clones of one repository keep their own rows and groups", () => {
    const clone = (name: string) => ({ ...repo(name, [task("1", "planned", null)]), id: "one repository" });
    const list = entries({ ...overview, repositories: [clone("x"), clone("y")] });
    assert.equal(new Set(list.map(rowKey)).size, 2);
    assert.deepEqual(groups(list, "repo", now).map(group => group.title), ["x", "y"]);
});
test("twelve bars of five minutes on fixed clock marks, oldest first", () => {
    const clock = 1_000_200_000; // on a five minute mark
    const at = (seconds: number) => clock / 1000 + seconds;
    const bars = activity([at(0), at(-1), at(-300), at(-3300), at(-3301), at(900)], clock + 1000);
    assert.deepEqual(bars.map(bar => bar.count), [1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2, 1]);
    assert.deepEqual(activity([], clock).map(bar => bar.height), Array(12).fill(1));
    assert.deepEqual(activity(Array(30).fill(at(0)), clock + 1000).at(-1), { count: 30, height: 12 });
    assert.equal(activity([at(0)], clock + 1000).at(-1)!.height, 2);
});
test("each state has the badge of the present viewer, ended Tasks none", () => {
    assert.deepEqual(Object.entries(SHOWN).map(([state, shown]) => [state, shown?.badge ?? null]), [
        ["on-stream", "Main"], ["not-started", "Not started"], ["unsaved", "Unsav."], ["in-work", "Open"], ["finished", "Finished"], ["finished-stream-unknown", "?"],
        ["unread", "Reading…"],
        ["planned", "Plan"], ["elsewhere", "Elsew."], ["unreadable", "?"], ["finished-on-stream", null], ["landed", null], ["abandoned", null],
    ]);
});
test("numbers tell unread from unknown", () => {
    assert.deepEqual([undefined, null, 0, 999, 1234, 12345].map(number), ["…", "?", "0", "999", "1.2k", "12k"]);
    const work = { files: 1, unsaved: 2, added: 3, removed: null, unassigned: 1 };
    assert.deepEqual(numbers({ ...task("1", "unsaved", null), records: 2, work }),
        ["2 Records, 1 not assigned yet", "1 committed file, 2 uncommitted", "lines unknown"]);
    assert.deepEqual(numbers(task("1", "in-work", null)), ["Records unknown", "files not read yet", "lines not read yet"]);
});
test("a mark goes and comes, at most as many as the present viewer takes", () => {
    assert.deepEqual(toggled(["a"], "a"), []);
    assert.deepEqual(toggled(["a"], "b"), ["a", "b"]);
    const full = Array.from({ length: FOCUS_LIMIT }, (_, n) => String(n));
    assert.deepEqual(toggled(full, "new"), full);
});
test("the order by agent has the five fixed groups of the present viewer, by age inside", () => {
    const held = (id: string, holder: string | null, tool: WebTask["tool"], since: number) =>
        ({ ...task(id, "in-work", ago(since), holder), tool });
    const found = groups(entries({ ...overview, repositories: [repo("a", [
        held("1", "grok-md", "grok", 60), held("2", "human", null, 60), held("3", "sol", "codex", 60),
        held("4", "opus", "claude", 60), held("5", null, null, 60), held("6", "fable", "claude", 7200),
    ])] }), "agent", now);
    assert.deepEqual(found.map(group => [group.title, group.entries.map(e => e.task.id).join("")]),
        [["Claude", "46"], ["Codex", "3"], ["Human", "2"], ["Other agent", "1"], ["Nobody", "5"]]);
});
test("what only the Records tell says that the rest is unknown", () => {
    const work = { files: 1, unsaved: null, added: 1, removed: 0, unassigned: null };
    assert.deepEqual(numbers({ ...task("1", "elsewhere", null), records: 2, work }),
        ["2 Records, others unknown", "1 file in the Records, uncommitted unknown",
            "1 lines added, 0 removed in the Records, the rest unknown"]);
    assert.equal(partial(work), true);
    assert.equal(partial({ ...work, files: null }), false);
    assert.equal(partial(null), false);
});

test("the name of the page stands in one place", async () => {
    const { readdirSync, readFileSync } = await import("node:fs");
    const src = new URL("../src/", import.meta.url);
    const files = [new URL("../index.html", import.meta.url), ...readdirSync(src).map(name => new URL(name, src))];
    const found = files.reduce((all, file) => all + readFileSync(file, "utf8").split("STW Monitor").length - 1, 0);
    assert.equal(found, 1);
});

test("a Task on the Stream that is not finished says what to do", () => {
    assert.equal(SHOWN["on-stream"]!.hint, "The Records are on main, but the Task is not finished: run stw task finish or go on working.");
});

test("a starred Task comes first inside its group, and the groups keep their order", () => {
    const list = entries({ ...overview, repositories: [{ ...overview.repositories[0], tasks: [
        task("1", "in-work", null), task("2", "in-work", null), task("3", "planned", null), task("4", "planned", null),
    ] }] });
    const ids = (starred: string[]) => groups(list, "state", 0, id => starred.includes(id)).map(group => group.entries.map(entry => entry.task.id).join(""));
    assert.deepEqual(ids([]), ["12", "34"]);
    assert.deepEqual(ids(["2", "4"]), ["21", "43"]);
    for (const order of ["age", "repo", "agent"] as const)
        assert.equal(groups(list, order, 0, id => id === "2")[0].entries[0].task.id, "2", order);
});
