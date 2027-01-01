import assert from "node:assert/strict";
import { test } from "node:test";
import type { Overview, WebRepository, WebTask } from "../src/api.gen.ts";
import { NO_FILTER, date, dayTime, log, onDemand, placedAt, outcome, recordHint, rows, stateWords, withEnds, type LogTask } from "../src/log.ts";
import { open } from "../src/model.ts";
import { formatLog, parseLog } from "../src/route.ts";

const task = (id: string, state: WebTask["state"], more: Partial<LogTask> = {}): LogTask => ({
    id, short: id, title: "Title " + id, state, since: null, holder: null, stream: "main", worktree: null,
    created_at: null, claimed_at: null, copied: false, records: null, base: null, record: null, record_at: null,
    activity: [], author: null, tool: null, work: null, ...more,
});
const repo = (name: string, tasks: WebTask[]): WebRepository => ({
    key: name, id: name, name, registered: true, branch: "main", files: 0, upstream: null, ahead: null, behind: null,
    fetched_at: null, problem: null, push: null, tasks,
});
const overview: Overview = {
    api: "v1", version: "x", unavailable: [],
    repositories: [
        repo("a", [
            task("A1", "in-work", { created_at: 10, record_at: 100, holder: "sol" }),
            task("A2", "on-stream", { record_at: 300, record: "abc123" + "0".repeat(34) }),
            task("A3", "landed", { record_at: 50, ended_at: 500 }),
            task("A4", "abandoned", { created_at: 20 }),
        ]),
        repo("b", [task("B1", "landed", { record_at: 900, ended_at: 400 }), task("B2", "unreadable", { title: null })]),
    ],
};
const ids = (filter: { q?: string; state?: string; since?: string; until?: string }) =>
    log(overview, parseLog("#tasks&" + new URLSearchParams(filter))!)
        .map(group => [group.key, group.entries.map(e => e.task.id).join(" ")]);

test("the three groups, newest first; a Task on the Stream and not finished is open", () => {
    assert.deepEqual(ids({}), [["open", "A2 A1 B2"], ["history", "A3 B1"], ["abandoned", "A4"]]);
});
test("the day of a row is its end, else its youngest Record, else its creation", () => {
    assert.equal(dayTime(task("x", "landed", { ended_at: 3, record_at: 2, created_at: 1 })), 3);
    assert.equal(dayTime(task("x", "landed", { record_at: 2, created_at: 1 })), 2);
    assert.equal(dayTime(task("x", "planned", { created_at: 1 })), 1);
    assert.equal(dayTime(task("x", "planned")), null);
    // An open Task has not ended, whatever the history says of an older end.
    assert.equal(dayTime(task("x", "in-work", { ended_at: 3, record_at: 2 })), 2);
});
test("an end belongs to the Task of its repository", () => {
    const found = withEnds(overview, [{ repository: "b", task: "A3", at: 7 }, { repository: "a", task: "A3", at: 9 }]);
    assert.equal((found.repositories[0].tasks[2] as LogTask).ended_at, 9);
    assert.equal((found.repositories[1].tasks[0] as LogTask).ended_at, undefined);
});
test("the text filter reads title, ID, holder and the youngest Record", () => {
    assert.deepEqual(ids({ q: "title a3" }), [["history", "A3"]]);
    assert.deepEqual(ids({ q: "b1" }), [["history", "B1"]]);
    assert.deepEqual(ids({ q: "SOL" }), [["open", "A1"]]);
    assert.deepEqual(ids({ q: "abc12" }), [["open", "A2"]]);
    assert.deepEqual(ids({ q: "bc123" }), []);
});
test("the state filter", () => {
    assert.deepEqual(ids({ state: "open" }), [["open", "A2 A1 B2"]]);
    assert.deepEqual(ids({ state: "on-stream" }), [["open", "A2"]]);
    assert.deepEqual(ids({ state: "landed" }), [["history", "A3 B1"]]);
    assert.deepEqual(ids({ state: "abandoned" }), [["abandoned", "A4"]]);
    assert.equal(rows(log(overview, { q: "", state: "", since: "", until: "" })), 6);
});
test("from and to keep whole days, the end day included; a Task without a time is left out", () => {
    const at = (day: number) => new Date(2026, 0, day, 23, 30).getTime() / 1000;
    const some: Overview = {
        ...overview,
        repositories: [repo("a", [
            task("D1", "landed", { ended_at: at(1) }), task("D2", "landed", { ended_at: at(2) }),
            task("D3", "landed", { ended_at: at(3) }), task("D0", "landed"),
        ])],
    };
    const kept = (since: string, until: string) =>
        log(some, { q: "", state: "", since, until }).flatMap(group => group.entries.map(e => e.task.id)).join(" ");
    assert.equal(date(at(2)), "2026-01-02");
    assert.equal(kept("2026-01-02", ""), "D3 D2");
    assert.equal(kept("", "2026-01-02"), "D2 D1");
    assert.equal(kept("2026-01-02", "2026-01-02"), "D2");
    assert.equal(kept("", ""), "D3 D2 D1 D0");
});
test("the address holds the filter; a foreign state is none", () => {
    const filter = { q: "a b&c", state: "landed" as const, since: "2026-01-31", until: "2026-02-01" };
    assert.deepEqual(parseLog(formatLog(filter)), filter);
    const none = { q: "", state: "" as const, since: "", until: "" };
    assert.equal(formatLog(none), "#tasks");
    assert.deepEqual(parseLog("#tasks&state=nothing&since=yesterday&until=<x>"), none);
    assert.equal(parseLog("#overview"), null);
    assert.equal(parseLog("#tasksX"), null);
    assert.equal(parseLog("#task=a/b"), null);
});

test("a finished Task stands in History under the day it was finished; on the Stream it stays open", () => {
    const done: Overview = { ...overview, repositories: [repo("a", [task("F1", "finished", { records: 0, record_at: 2, ended_at: 9 }), task("F2", "on-stream", { record_at: 3 })])] };
    assert.deepEqual(log(done, NO_FILTER).map(g => [g.key, g.entries.map(e => e.task.id).join(" ")]), [["open", "F2"], ["history", "F1"]]);
    assert.equal(dayTime(done.repositories[0]!.tasks[0]!), 9);
    assert.equal(rows(log(done, { ...NO_FILTER, state: "finished" })), 1);
    assert.deepEqual(parseLog("#tasks&state=finished"), { ...NO_FILTER, state: "finished" });
});

test("only landed and abandoned Tasks are counted on demand; a finished one comes counted", () => {
    const states = ["finished", "landed", "abandoned", "on-stream"] as const;
    assert.deepEqual(states.map(state => onDemand(task("x", state))), [false, true, true, false]);
});

test("the name of who finished a Task is found like a holder", () => {
    const done: Overview = { ...overview, repositories: [repo("a", [task("F1", "finished", { finished_by: "sonnet" })])] };
    assert.equal(rows(log(done, { ...NO_FILTER, q: "sonn" })), 1);
});

test("only a day that exists filters", () => {
    const days = (since: string, until: string) => { const found = parseLog("#tasks&since=" + since + "&until=" + until)!; return [found.since, found.until]; };
    assert.deepEqual(days("2026-13-45", "2026-02-30"), ["", ""]);
    assert.deepEqual(days("2026-02-28", "2028-02-29"), ["2026-02-28", "2028-02-29"]);
});

test("a finished Task whose Records are on the Stream is History and no active work", () => {
    const done: Overview = { ...overview, repositories: [repo("a", [task("F2", "finished-on-stream"), task("O1", "on-stream"), task("F1", "finished", { records: 2 })])] };
    assert.deepEqual(open(done.repositories[0]).map(t => t.id), ["O1", "F1"]);
    const found = log(done, NO_FILTER);
    assert.deepEqual(found.map(group => [group.key, group.entries.map(e => e.task.id)]), [["open", ["F1", "O1"]], ["history", ["F2"]]]);
    const ids = (state: "on-stream" | "finished" | "open") => log(done, { ...NO_FILTER, state }).flatMap(g => g.entries.map(e => e.task.id)).sort();
    assert.deepEqual([ids("on-stream"), ids("finished"), ids("open")], [["F2", "O1"], ["F1", "F2"], ["F1", "O1"]]);
});

test("a finished Task stands under History only once no work of it is off the Stream", () => {
    const found = log({ ...overview, repositories: [repo("a", [
        task("F1", "finished", { records: 2 }), task("F2", "finished", { records: null }),
        task("F3", "finished", { records: 0 }), task("F4", "finished-on-stream", { records: 2 }),
    ])] }, NO_FILTER);
    assert.deepEqual(found.map(group => [group.key, group.entries.map(e => e.task.id).join(" ")]),
        [["open", "F1 F2"], ["history", "F3 F4"]]);
});

test("the filter Open keeps the rows of the heading Open; Finished and On Stream keep theirs", () => {
    const some = { ...overview, repositories: [repo("a", [
        task("F1", "finished", { records: 2 }), task("F3", "finished", { records: 0 }),
        task("F4", "finished-on-stream", { records: 2 }), task("M1", "on-stream"), task("P1", "planned"),
    ])] };
    const kept = (state: "open" | "finished" | "on-stream") =>
        log(some, { ...NO_FILTER, state }).flatMap(group => group.entries.map(e => e.task.id)).sort().join(" ");
    assert.equal(kept("open"), "F1 M1 P1");
    assert.equal(kept("finished"), "F1 F3 F4");
    assert.equal(kept("on-stream"), "F4 M1");
});

test("copies are named at the Record of a row and on the page of an ended Task", () => {
    const record = "ab".repeat(20);
    assert.equal(recordHint(task("x", "finished-on-stream", { record })), "Youngest Record " + record);
    assert.equal(recordHint(task("x", "finished-on-stream", { record, copied: true })),
        "Youngest Record " + record + "\nIts Records are on the Stream as copies with other IDs.");
    assert.equal(outcome(task("x", "finished-on-stream", { copied: true })), "Finished, on Stream main as copies");
    assert.equal(outcome(task("x", "finished-on-stream")), "Finished, on Stream main");
    assert.equal(outcome(task("x", "landed", { copied: true })), "Landed as copies");
    assert.equal(outcome(task("x", "abandoned")), "Abandoned");
    assert.equal(stateWords(task("x", "on-stream", { copied: true })), "On main as copies, not finished");
    assert.equal(stateWords(task("x", "on-stream")), "On main, not finished");
    assert.equal(stateWords(task("x", "landed", { copied: true })), "Landed as copies");
});

test("a stack stands together at the place of its youngest Record, the upper Task above", () => {
    const on = (below: string) => ({ commit: "a".repeat(40), on_stream: true, task: below });
    const some = { ...overview, repositories: [repo("a", [
        task("low", "in-work", { record_at: 100 }), task("other", "in-work", { record_at: 200 }),
        task("top", "in-work", { record_at: 50, base: on("low") }), task("young", "in-work", { record_at: 300 }),
        task("side", "in-work", { record_at: 400, base: on("low") }),
    ])] };
    const found = log(some, NO_FILTER)[0].entries;
    assert.deepEqual(found.map(entry => entry.task.id), ["side", "top", "low", "young", "other"]);
    assert.deepEqual(found.map(entry => entry.placed), [400, 400, 400, undefined, undefined]);
});

const onTop = (below: string) => ({ commit: "a".repeat(40), on_stream: true, task: below });
const listed = (...repositories: WebRepository[]) => log({ ...overview, repositories }, NO_FILTER);

test("a stack is one repository's: the same ID in another is no Task to stand on", () => {
    const [open] = listed(repo("a", [task("top", "in-work", { record_at: 50, base: onTop("low") }), task("other", "in-work", { record_at: 200 })]),
        repo("b", [task("low", "in-work", { record_at: 100 })]));
    assert.deepEqual(open.entries.map(entry => [entry.task.id, entry.placed]), [["other", undefined], ["low", undefined], ["top", undefined]]);
});

test("only the open Tasks stand together; History and Abandoned keep their order", () => {
    for (const state of ["landed", "abandoned"] as const) {
        const [group] = listed(repo("a", [task("low", state, { record_at: 300 }), task("other", state, { record_at: 200 }),
            task("top", state, { record_at: 100, base: onTop("low") })]));
        assert.deepEqual(group.entries.map(entry => [entry.task.id, entry.placed]), [["low", undefined], ["other", undefined], ["top", undefined]]);
    }
});

test("of two Tasks above one, the one with the youngest work above it comes first", () => {
    const [open] = listed(repo("a", [task("low", "in-work", { record_at: 10 }), task("side", "in-work", { record_at: 60, base: onTop("low") }),
        task("top", "in-work", { record_at: 50, base: onTop("low") }), task("up", "in-work", { record_at: 500, base: onTop("top") })]));
    assert.deepEqual(open.entries.map(entry => entry.task.id), ["up", "top", "side", "low"]);
});

test("a row of a stack stands under the day of the stack, another under its own", () => {
    const [open] = listed(repo("a", [task("low", "in-work", { record_at: 100 }), task("top", "in-work", { record_at: 400, base: onTop("low") }),
        task("alone", "in-work", { record_at: 200 })]));
    assert.deepEqual(open.entries.map(placedAt), [400, 400, 200]);
});

test("the filter Starred combines with a state and stands in the address", () => {
    const some: Overview = { ...overview, repositories: [repo("a", [task("S1", "in-work", { record_at: 3 }), task("S2", "landed", { record_at: 2 }), task("S3", "in-work", { record_at: 1 })])] };
    const ids = (filter: Partial<typeof NO_FILTER> & { starred?: boolean }) =>
        log(some, { ...NO_FILTER, ...filter }, id => id !== "S3").flatMap(group => group.entries.map(entry => entry.task.id));
    assert.deepEqual(ids({}), ["S1", "S3", "S2"]);
    assert.deepEqual(ids({ starred: true }), ["S1", "S2"]);
    assert.deepEqual(ids({ starred: true, state: "open" }), ["S1"]);
    const filter = { ...NO_FILTER, state: "landed" as const, starred: true };
    assert.equal(formatLog(filter), "#tasks&state=landed&starred=1");
    assert.deepEqual(parseLog(formatLog(filter)), filter);
    assert.equal(parseLog("#tasks&starred=0")?.starred, undefined);
});
