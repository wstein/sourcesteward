import assert from "node:assert/strict";
import { test } from "node:test";
import { address, format, parse } from "../src/route.ts";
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
