import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import type { Overview, WebRepository, WebTask } from "../src/api.gen.ts";
import { rail, railSize, tracks, type RailRow } from "../src/graph.ts";
import { NO_FILTER, byKeyboard, log, railRow, stressed } from "../src/log.ts";
import { SIGN_NAMES, SIGN_PATHS } from "../src/signs.ts";

const stream = (key: string, repo = 0): RailRow => ({ key, repo, node: "stream", tip: false });
const open = (key: string, on?: string | null, repo = 0): RailRow => ({ key, repo, node: "task", tip: true, on });
const places = (rows: RailRow[]) => rows.map((_, index) => ({ y: 20 + 30 * index, height: 30 }));

test("each Stream keeps a column and each open Task a lane down to what it stands on", () => {
    const rows = [open("c", "x"), open("d", "y", 1), open("e", "x"), stream("x"), stream("y", 1)];
    assert.deepEqual(rail(rows, 2), { col: [2, 3, 4, 0, 1], under: [3, 4, 3], count: 5 });
});

test("a stack shares a lane; a row that stands on nothing has no line", () => {
    const rows = [open("top", "low"), open("low", "x"), { key: "planned", repo: 0, node: "none", tip: false } as RailRow, stream("x")];
    const plan = rail(rows, 1);
    assert.deepEqual([plan.col, plan.under.slice(0, 2), plan.count], [[1, 1, 1, 0], [1, 3], 2]);
});

test("planned Tasks share a column of their own, right of every line and clear of it", () => {
    const planned = (key: string): RailRow => ({ key, repo: 0, node: "planned", tip: false });
    for (const narrow of [true, false]) for (const count of [1, 7, 15, 30]) {
        const rows = [planned("p"), ...Array.from({ length: count }, (_, i) => open("o" + i, "x")), planned("q"), stream("x")];
        const plan = rail(rows, 1), size = railSize(plan.count, narrow, plan.apart), drawn = tracks(rows, plan, places(rows), size);
        assert.deepEqual([plan.col[0], plan.col[count + 1]], [plan.count - 1, plan.count - 1]);
        assert.ok(plan.col.slice(1, count + 1).every(col => col < plan.count - 1));
        // No line of its own, and the nearest other one is clear of the sign and its rim.
        assert.deepEqual(drawn.found.filter(track => track.of === 0 || track.of === count + 1), []);
        const own = drawn.x(plan.count - 1);
        assert.ok(own - drawn.x(plan.count - 2) >= 9 - .01, count + " " + narrow);
        assert.ok(own <= size.width - size.edge + .5);
    }
    assert.equal(rail([open("a", "x"), stream("x")], 1).apart, undefined);
});

test("a line ends open where what it stands on is not further down the list, and the next row keeps clear", () => {
    const rows = [open("a", "gone"), open("b", null), open("c", "a"), stream("x"), open("d", "z"),
        { key: "z", repo: 0, node: "abandoned", tip: false } as RailRow];
    const plan = rail(rows, 1);
    assert.deepEqual(plan.under.slice(0, 3), [null, null, null]);
    assert.notEqual(plan.col[0], plan.col[1]);
    // No line runs into a cross.
    assert.equal(plan.under[4], null);
    const drawn = tracks(rows, plan, places(rows), railSize(plan.count, false));
    assert.equal(drawn.found.filter(track => track.kind === "open").length, 4);
});

/** A drawn line as the points it runs through, its corner in short pieces. */
function course(d: string): [number, number][] {
    const [, from, top, bend, r, x, y, to, foot] = /^M([\d.]+) ([\d.]+)V([\d.]+)A([\d.]+) [\d.]+ 0 0 1 ([\d.]+) ([\d.]+)L([\d.]+) ([\d.]+)$/.exec(d)!.map(Number);
    const turn = Math.asin((y - bend) / r);
    const corner = Array.from({ length: 13 }, (_, i): [number, number] =>
        [from - r + r * Math.cos(turn * i / 12), bend + r * Math.sin(turn * i / 12)]);
    return [[from, top], ...corner, [x, y], [to, foot]];
}
/** Whether two pieces run through one another; touching at an end is not crossing. */
function cross([a, b]: [number, number][], [c, d]: [number, number][]) {
    const side = (p: number[], q: number[], r: number[]) => (q[0] - p[0]) * (r[1] - p[1]) - (q[1] - p[1]) * (r[0] - p[0]);
    return side(a, b, c) * side(a, b, d) < -1e-6 && side(c, d, a) * side(c, d, b) < -1e-6;
}
const pieces = (points: [number, number][]) => points.slice(1).map((point, i) => [points[i], point]);

test("the lines of one sign never cross and never run below it", () => {
    for (const narrow of [true, false]) for (const count of [2, 7, 15, 30]) {
        const rows = [...Array.from({ length: count }, (_, i) => open("o" + i, "x")), stream("x")];
        const plan = rail(rows, 1), at = places(rows), foot = at[count].y;
        const lines = tracks(rows, plan, at, railSize(plan.count, narrow)).found
            .filter(track => track.of !== undefined && track.kind === "line").map(track => course(track.d));
        assert.ok(lines.every(line => line.every(([, y]) => y <= foot)), count + " stays above");
        const crossing = lines.flatMap((line, i) => lines.slice(i + 1).filter(other =>
            pieces(line).some(one => pieces(other).some(two => cross(one, two)))));
        assert.equal(crossing.length, 0, count + " arrivals");
    }
});

test("one, two and many lines turn off alike and go straight into their sign, without crossing there", () => {
    for (const narrow of [true, false]) for (const count of [1, 2, 15, 30]) {
        const rows = [...Array.from({ length: count }, (_, i) => open("o" + i, "x")), stream("x")];
        const plan = rail(rows, 1), at = places(rows), foot = at[count].y, size = railSize(plan.count, narrow);
        const drawn = tracks(rows, plan, at, size);
        const lines = drawn.found.filter(track => track.of !== undefined && track.kind === "line");
        const parts = lines.map(line => /^M[\d.]+ [\d.]+V([\d.]+)A([\d.]+) ([\d.]+) 0 0 1 [\d.]+ [\d.]+L([\d.]+) ([\d.]+)$/.exec(line.d)!);
        // The same corner at the same height, and after it one straight piece into the middle of the sign.
        assert.deepEqual([...new Set(parts.map(part => part.slice(1, 4).join(" ")))], [foot - 22 + " 10 10"], count + " arrivals");
        assert.deepEqual([...new Set(parts.map(part => part.slice(4).map(Number).join(" ")))], [drawn.x(0) + " " + foot]);
        // Each at an angle of its own.
        assert.equal(new Set(lines.map(line => line.d.split("V")[1])).size, count);
        assert.ok(lines.every(line => !/H|h|C|Q/.test(line.d)));
    }
});

test("the column is 62 to 76 px on a phone and at most 174, the lanes closer the more there are", () => {
    assert.deepEqual([1, 8, 40].map(count => railSize(count, true).width), [62, 62, 76]);
    assert.equal(railSize(13, true).width, 76);
    assert.deepEqual([1, 5, 30, 60].map(count => railSize(count, false).width), [20, 76, 174, 174]);
    assert.equal(railSize(5, false).step, 14);
    for (const count of [13, 31, 41]) for (const narrow of [true, false]) {
        const { width, step, edge } = railSize(count, narrow);
        assert.ok(edge + (count - 1) * step <= width - edge + .5, count + " lanes fit");
    }
});

const task = (id: string, state: WebTask["state"], record_at: number, base: WebTask["base"] = null): WebTask => ({
    id, short: id, title: id, state, since: null, holder: null, stream: "main", worktree: null, created_at: 1,
    claimed_at: null, copied: false, records: 1, base, record: null, record_at, activity: [], author: null, tool: null, work: null,
});
const on = (below: string | null, on_stream: boolean | null = true) => ({ commit: "a".repeat(40), on_stream, task: below });
const overview = (tasks: WebTask[]): Overview => ({
    api: "v1", version: "x", unavailable: [],
    repositories: [{ key: "a", id: "a", name: "a", registered: true, branch: "main", files: 0, upstream: null, ahead: null, behind: null, fetched_at: null, problem: null, push: null, tasks } as WebRepository],
});

test("what a row is in the railroad", () => {
    const repo = overview([]).repositories[0];
    const row = (one: WebTask) => railRow({ repo, task: one }, 0);
    const of = (one: WebTask) => { const { node, tip, on } = row(one); return [node, tip, on]; };
    assert.deepEqual(of(task("x", "in-work", 1, on("y"))), ["task", true, "a/y"]);
    assert.deepEqual(of({ ...task("x", "not-started", 1, on(null)), records: 0 }), ["task", false, null]);
    assert.deepEqual(of(task("x", "in-work", 1, on(null, null))), ["unknown", true, null]);
    assert.deepEqual(of(task("x", "planned", 1)), ["planned", false, undefined]);
    for (const state of ["landed", "finished-on-stream", "on-stream"] as const)
        assert.equal(row(task("x", state, 1, on("y"))).node, "stream", state);
    assert.equal(row(task("x", "abandoned", 1)).node, "abandoned");
});

test("the graph and its legend draw each sign from one definition", () => {
    for (const kind of Object.keys(SIGN_NAMES)) assert.ok(SIGN_PATHS[kind as keyof typeof SIGN_PATHS].length, kind);
    for (const file of ["Rail.svelte", "Log.svelte"]) {
        const source = readFileSync(new URL("../src/" + file, import.meta.url), "utf8");
        assert.match(source, /<Sign /, file);
    }
});

test("the row under the pointer is stressed, else the one of the keyboard, else the tapped one", () => {
    assert.equal(stressed("pointer", "keyboard", "tapped"), "pointer");
    assert.equal(stressed(null, "keyboard", "tapped"), "keyboard");
    assert.equal(stressed(null, null, "tapped"), "tapped");
    assert.equal(stressed(null, null, null), null);
});

test("only a focus from the keyboard counts for its row", () => {
    const focused = (visible: boolean) => ({ matches: (selector: string) => visible && selector === ":focus-visible" }) as unknown as EventTarget;
    assert.ok(byKeyboard(focused(true)));
    assert.ok(!byKeyboard(focused(false)));
    assert.ok(!byKeyboard(null));
});

test("a base known to be off the Stream is a Task like any, not one of unknown place", () => {
    const repo = overview([]).repositories[0];
    assert.equal(railRow({ repo, task: task("x", "in-work", 1, on(null, false)) }, 0).node, "task");
});
