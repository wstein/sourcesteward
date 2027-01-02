import assert from "node:assert/strict";
import { test } from "node:test";
import { address, format, formatRecords, parse, parseRecords, records, switched, filesPage, parseChooser, recordsPage, shownRepo } from "../src/route.ts";
import { beyond, joined, lanes } from "../src/graph.ts";
import { ago, clock, dayTitle, figure, mark, note, pairs, portion, unified, usable } from "../src/task.ts";
import { markdown } from "../src/markdown.ts";

const oid = "0123456789abcdef0123456789abcdef01234567";

test("an address round trips and nothing else reaches a request", () => {
    for (const route of [
        { repo: "local-ab12", task: "7K3Q", tab: "records" as const, commit: null },
        { repo: "local-ab12", task: "7K3Q", tab: "files" as const, commit: oid },
    ]) assert.deepEqual(parse(format(route)), route);
    for (const bad of ["", "#overview", "#task=a", "#task=a/../b", "#task=a/b/c", "#task=a%2F..%2F/b", "#task=a/b?x"])
        assert.equal(parse(bad), null, bad);
    assert.equal(parse("#task=a/b&record=HEAD")?.commit, null);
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
    assert.equal(portion(500, 700), 700);
});

test("a Task without the usual content says so", () => {
    const page = (state: string, checkout: string | null = null) =>
        ({ task: { state }, checkout, records: [] }) as unknown as Parameters<typeof note>[0];
    assert.match(note(page("planned")), /no Records and no files/);
    assert.match(note(page("unreadable")), /Nothing is known/);
    assert.match(note(page("elsewhere")), /unknown/);
    assert.match(note(page("landed")), /checkout is gone/);
    assert.match(note(page("finished")), /Finished/);
    assert.match(note(page("finished-stream-unknown")), /Stream is unknown/);
    const finishedOnStream = page("on-stream");
    finishedOnStream.task.finished_by = "starter";
    assert.match(note(finishedOnStream), /Finished/);
    assert.equal(note(page("in-work", "/w")), "");
});

test("an answer of another shape is not shown", () => {
    const page = { api: "v1", task: { id: "t" }, records: null, unassigned: [], branches: [], files: { files: [] } };
    assert.equal(usable(page, "t"), true);
    for (const other of [null, {}, { ...page, api: "v2" }, { ...page, task: undefined }, { ...page, files: { files: null } },
        { ...page, records: undefined }, { ...page, branches: undefined }]) assert.equal(usable(other, "t"), false, JSON.stringify(other));
    assert.equal(usable(page, "u"), false);
});

test("side by side stands in the address", () => {
    const route = { repo: "a", task: "b", tab: "files" as const, commit: null, split: true };
    assert.equal(format(route), "#task=a/b&tab=files&split=1");
    assert.equal(parse(format(route))?.split, true);
});

test("times are short and relative, a day has its heading", () => {
    const now = Date.parse("2026-03-05T12:00:00Z");
    assert.equal(ago(now / 1000 - 240, now), "4 min");
    assert.equal(ago(now / 1000 - 3 * 3600, now), "3 h");
    assert.equal(ago(now / 1000 - 2 * 86400, now), "2 d");
    assert.equal(ago(now / 1000 + 60, now), "0 min");
    assert.match(clock(now / 1000), /^\d\d:00$/);
    assert.equal(dayTitle("2026-12-31"), "2026-12-31 · Thursday");
});

test("removed and added lines pair up and mark what differs", () => {
    const line = (kind: "added" | "removed" | "context" | "hunk", text: string) => ({ kind, text, old: 1, new: 1 });
    const rows = pairs([line("hunk", "@@"), line("removed", "let a = 1;"), line("added", "let a = 22;"),
        line("added", "more"), line("context", "}")]);
    assert.equal(rows.length, 4);
    assert.deepEqual(rows[1].left?.words, { head: "let a = ", word: "1", tail: ";" });
    assert.deepEqual(rows[1].right?.words, { head: "let a = ", word: "22", tail: ";" });
    assert.equal(rows[2].left, null);
    assert.equal(rows[0].single?.text, "@@");
    assert.equal(unified(rows).map(row => row.kind).join(), "hunk,removed,added,added,context");
});

test("markdown is data, never HTML", () => {
    const found = markdown("# Head\n\ntext `a<b>` and **bold** [x](javascript:alert(1)) [y](https://e.test/)\n\n"
        + "- one\n- two\n\n```\n<script>\n```\n\n| a | b |\n|---|---|\n| 1 | 2 |");
    assert.deepEqual(found.map(block => block.t), ["h", "p", "ul", "code", "table"]);
    const paragraph = found[1] as { c: { t: string; s: string; href?: string }[] };
    assert.deepEqual(paragraph.c.filter(part => part.t === "a").map(part => part.href), ["https://e.test/"]);
    assert.ok(paragraph.c.some(part => part.t === "code" && part.s === "a<b>"));
    assert.equal((found[3] as { s: string }).s, "<script>");
});

test("a note stays on the side of its line", () => {
    const line = (kind: "added" | "removed" | "note", text: string) => ({ kind, text, old: 1, new: 1 });
    const rows = pairs([line("removed", "a"), line("note", "none"), line("added", "a"), line("added", "b")]);
    assert.deepEqual(rows.map(row => [row.left?.kind ?? null, row.right?.kind ?? null]),
        [["removed", "added"], ["note", "added"]]);
    const added = pairs([line("added", "a"), line("note", "none")]);
    assert.deepEqual(added.map(row => [row.left ?? null, row.right?.kind]), [[null, "added"], [null, "note"]]);
    assert.equal(unified(rows).map(row => row.kind).join(), "removed,note,added,added");
});

test("an ordered list keeps its start number", () => {
    assert.equal((markdown("3. c\n4. d")[0] as { start?: number }).start, 3);
});

test("an address of the Records names its repository and round trips", () => {
    const start = records("local-ab12");
    assert.equal(formatRecords(start), "#records=local-ab12");
    const full = { repo: "local-ab12", record: oid, show: "all" as const, q: "a b&c", since: "2026-12-01", until: "2026-12-31", split: true };
    assert.deepEqual(parseRecords(formatRecords(full)), full);
    assert.deepEqual(parseRecords(formatRecords(start)), start);
    for (const other of ["#records=../x", "#records=", "#tasks", "#task=a/b", "#overview"]) assert.equal(parseRecords(other), null, other);
    assert.equal(parseRecords("#records=a&record=../x&show=nothing&since=2026-02-30")!.record, null);
    assert.equal(parseRecords("#records=a&show=nothing")!.show, "open");
    // A Task keeps its address, and the Records are not a Task.
    assert.equal(parse("#records=local-ab12"), null);
});

test("a change of repository keeps the set filter and leaves the Record", () => {
    const at = { ...records("one"), show: "all" as const, q: "x", record: oid };
    assert.deepEqual(parseRecords(formatRecords(switched(at, "two"))), { ...at, repo: "two", record: null });
});

const chain = (...rows: [string, ...string[]][]) => lanes(rows.map(([id, ...parents]) => ({ id, parents })));

test("a branch and its merge stand in a lane of their own", () => {
    const found = chain(["m", "a", "b"], ["b", "base"], ["a", "base"], ["base"]);
    assert.deepEqual(found.map(lane => lane.col), [0, 1, 0, 0]);
    // The merge leads down into both lanes; the base receives both.
    assert.deepEqual(found[0].lines.map(line => line.to), [0, 1]);
    assert.deepEqual(found[3].lines.filter(line => line.half === "top").map(line => [line.from, line.to]), [[0, 0], [1, 0]]);
});

test("several roots reuse a lane that ended", () => {
    const found = chain(["c", "b"], ["b"], ["y", "x"], ["x"]);
    assert.deepEqual(found.map(lane => lane.col), [0, 0, 0, 0]);
    assert.equal(found[2].lines.length, 1);
    assert.equal(Math.max(...chain(["a", "p"], ["b", "p"], ["p"]).map(lane => lane.width)), 2);
});

test("many rows are laid out at once", () => {
    const rows = Array.from({ length: 5000 }, (_, at) => ({ id: "c" + at, parents: at % 7 ? ["c" + (at + 1)] : ["c" + (at + 1), "c" + (at + 9)] }));
    const started = performance.now();
    lanes(rows);
    assert.ok(performance.now() - started < 500);
});

test("every piece of a line knows the row it comes from, so it keeps that row's colour", () => {
    const found = chain(["m", "a", "b"], ["b", "base"], ["a", "base"], ["base"]);
    assert.deepEqual(found[0].lines.map(line => line.of), [0, 0]);
    // The lane of the side branch is drawn for "b" below it, through the row of "a" and into the base.
    assert.deepEqual(found[2].lines.filter(line => line.from === 1).map(line => line.of), [1, 1]);
    assert.deepEqual(found[3].lines.map(line => line.of), [2, 1]);
});

test("the Stream keeps the left lane, also below newer Records of Tasks and across a merge", () => {
    const rows: [string, ...string[]][] = [["a", "m2"], ["b", "m3"], ["m3", "m2", "s"], ["s", "m1"], ["m2", "m1"], ["m1"]];
    const found = lanes(rows.map(([id, ...parents]) => ({ id, parents })), "m3");
    assert.deepEqual(found.map(lane => lane.col), [1, 2, 0, 2, 0, 0]);
    // Above its tip the lane of the Stream is empty.
    assert.ok([found[0], found[1]].every(lane => lane.lines.every(line => line.from !== 0 && line.to !== 0)));
    // Below it, the Stream goes straight down to its first Record.
    for (const lane of found.slice(3)) assert.ok(lane.lines.some(line => line.from === 0 && line.to === 0));
});

test("a Record that a later piece repeats is listed once", () => {
    assert.deepEqual(joined([{ id: "a" }, { id: "b" }], [{ id: "b" }, { id: "c" }]).map(row => row.id), ["a", "b", "c"]);
});

test("a list says when it does not reach the beginning of the history", () => {
    assert.equal(beyond({ cut: false, shallow: false }), "");
    assert.match(beyond({ cut: false, shallow: true }), /not in this clone/);
    assert.match(beyond({ cut: true, shallow: true }), /longer than is read/);
});

test("the repository of the head line is that of the page, else the chosen one, else all", () => {
    const served = ["local-a", "local-b"];
    assert.equal(shownRepo(served, undefined, ""), "");
    assert.equal(shownRepo(served, undefined, "local-b"), "local-b");
    assert.equal(shownRepo(served, "local-a", "local-b"), "local-a");
    // A chosen repository that is gone stands for all of them.
    assert.equal(shownRepo(served, undefined, "local-gone"), "");
    assert.equal(shownRepo(["local-a"], undefined, ""), "local-a");
});

test("with all repositories the Records and the files lead to the choice, never into one of them", () => {
    assert.equal(recordsPage(""), "#records");
    assert.equal(filesPage(""), "#files");
    assert.equal(parseChooser("#records"), "records");
    assert.equal(parseChooser("#files"), "files");
    for (const other of ["", "#tasks", "#records=local-a", "#files=local-a", "#overview"]) assert.equal(parseChooser(other), null, other);
    assert.equal(parseRecords(recordsPage("local-a"))?.repo, "local-a");
    assert.equal(parseRecords("#records"), null);
});
