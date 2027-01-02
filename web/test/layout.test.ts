import assert from "node:assert/strict";
import { test } from "node:test";
import type { Overview } from "../src/api.gen.ts";
import { limits, titleAlone } from "../src/layout.ts";

const overview = (...names: string[]) => ({
    repositories: names.map(name => ({ name, tasks: [{ state: "not-started", copied: false }] })),
}) as unknown as Overview;
const one = overview("mdcheck");
const several = overview("mdcheck", "sourcesteward-documentation");

test("a wide list is one line and names its agents", () => {
    assert.deepEqual(limits(1200, one, false), { two: false, tight: false });
    assert.deepEqual(limits(1200, several, false), { two: false, tight: false });
});

test("with several repositories the names give way first", () => {
    assert.deepEqual(limits(1000, one, false), { two: false, tight: false });
    assert.deepEqual(limits(1000, several, false), { two: false, tight: true });
});

test("two lines as soon as the title has less than about 45 characters", () => {
    // The list of a 1300 px window with the sidebar open.
    assert.deepEqual(limits(878, one, false), { two: false, tight: true });
    assert.deepEqual(limits(878, several, false), { two: true, tight: false });
    assert.equal(limits(840, one, false).two, true);
    // Where nothing hovers the copy signs take their own room.
    assert.equal(limits(878, one, true).two, true);
});

test("a row that does not name its state leaves that room to the title", () => {
    const done = { repositories: [{ name: "mdcheck", tasks: [{ state: "finished-on-stream", copied: true }] }] } as unknown as Overview;
    assert.equal(limits(840, one, false).two, true);
    assert.equal(limits(840, done, false).two, false);
});

test("what the railroad takes counts against the title", () => {
    assert.deepEqual(limits(900, one, false), { two: false, tight: true });
    // The same list holds the title no longer where a wide railroad stands beside it.
    assert.equal(limits(900, one, false, 210).two, true);
});

test("before the list is measured it is one line", () => {
    assert.deepEqual(limits(0, several, false), { two: false, tight: false });
});

test("beside the railroad a phone gives the title a line of its own", () => {
    // The lists of phones 320 and 390 px wide, whatever the railroad takes.
    for (const room of [292, 362]) assert.ok(titleAlone(room, 66), String(room));
    assert.ok(!titleAlone(363, 66));
    // With several repositories a wider list too, up to that of 480 px: the name has no room beside the ID.
    assert.ok(titleAlone(452, 66, true));
    assert.ok(!titleAlone(453, 66, true));
    // Wider, only where the railroad leaves the row too little.
    assert.ok(titleAlone(400, 178));
    assert.ok(!titleAlone(428, 178));
});

test("a count of a Record is shown whole or not at all", async () => {
    const { readFileSync } = await import("node:fs");
    const css = readFileSync(new URL("../src/app.css", import.meta.url), "utf8");
    // What does not fit the line wraps below it, out of sight, instead of being cut at its end.
    assert.ok(css.includes("\n.records .record-second { flex-wrap: wrap; height: 1.5rem; align-content: flex-start; row-gap: 2rem; }\n"));
    // The number of files gives way before the lines.
    assert.ok(css.includes("\n.records .record-second > .record-files { order: 1; }\n"));
});

test("a set star, the current page and the filters of the Tasks", async () => {
    const { readFileSync } = await import("node:fs");
    const read = (name: string) => readFileSync(new URL("../src/" + name, import.meta.url), "utf8");
    const css = read("app.css");
    // The star carries no ring; without colour it is told by its filling.
    assert.ok(css.includes('\n.focus-star[aria-pressed="true"] { box-shadow: none; font-weight: inherit; }\n'));
    assert.ok(css.includes('.focus-star[aria-pressed="true"] .focus-star-shape { fill: ButtonText; stroke: ButtonText; }'));
    assert.ok(css.includes('.repo-nav a:not([aria-current="page"]) { border-bottom-color: Canvas; }'));
    // Starred, Clear and Scopes break a line together, and the text field gives way first.
    assert.match(read("LogFilter.svelte"), /<span class="log-marks">[\s\S]*Starred<\/button>[\s\S]*Clear<\/button>\s*<ScopeToggle \/>\s*<\/span>/);
    assert.ok(css.includes("\n.log-filter label.log-search { flex: 1 1 11rem; max-width: 18.75rem; }\n"));
    // The two days break a line together.
    // The page Records holds them together in the same groups.
    assert.match(read("RecordsFilter.svelte"), /<span class="log-days">\s*<label>from [^\n]*<\/label>\s*<label>to [^\n]*<\/label>\s*<\/span>\s*<span class="log-marks">\s*<button [^\n]*Clear<\/button>\s*<ScopeToggle \/>\s*<\/span>/);
    assert.ok(read("app.css").includes("\n@media (min-width: 31rem) and (max-width: 33rem) { .records-filter .log-days input { width: 8.25rem; } }\n"));
    assert.ok(read("app.css").includes("\n@media (max-width: 23.375rem) { .records-filter :is(.log-days, .log-marks) { display: contents; } }\n"));
    assert.match(read("LogFilter.svelte"), /<span class="log-days">\s*<label>from [^\n]*<\/label>\s*<label>to [^\n]*<\/label>\s*<\/span>/);
});
