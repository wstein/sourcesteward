import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { column, convention, isTall, isWrapped } from "../src/prefix.ts";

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
            types: '"feat:\\a fix:"', boldTypes: '"impl!:"', bare: '"feat\\a fix"', boldBare: '"impl!"',
            whole: '"feat(a):\\a fix(b):"', boldWhole: '"impl(c)!:"',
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

test("the column of Tasks and Records holds the type alone, with the mark of a break, or every whole prefix", () => {
    const long = "improve(everything-at-once-and-more):";
    const found = column(["fix(recovery): a", "feat(cli)!: b", "docs: c", "修正(核心): d", "إصلاح(الواجهة): e", long + " f", "plain"])!;
    // No scope, no bracket, no colon and no ellipsis; a subject without a prefix adds nothing.
    assert.equal(found.bare, '"docs\\a fix\\a improve"');
    assert.equal(found.boldBare, '"feat!"');
    // Every scope is whole, however long.
    assert.equal(found.whole, '"docs:\\a fix(recovery):\\a ' + long + '"');
    assert.ok(!found.whole.includes("…"));
    // A type of another script is no convention here: the title stays as it is.
    for (const title of ["修正(核心): d", "إصلاح(الواجهة): e"]) assert.equal(convention(title), null);
    assert.equal(convention("fix(核心): d")?.scope, "核心");
    assert.equal(convention("fix(الواجهة): e")?.scope, "الواجهة");
});

test("one switch opens the column and closes it, and the browser remembers the choice", async () => {
    const stored = new Map<string, string>();
    let broken = false;
    let heard: (event: { key: string }) => void = () => { };
    Object.assign(globalThis, {
        localStorage: {
            getItem: (key: string) => { if (broken) throw new Error("no storage"); return stored.get(key) ?? null; },
            setItem: (key: string, value: string) => { if (broken) throw new Error("no storage"); stored.set(key, value); },
        },
        addEventListener: (_: string, listener: (event: { key: string }) => void) => { heard = listener; },
        $state: <T,>(value: T) => value,
    });
    const load = async (name: string) => (await import("../src/scopes.svelte.ts?" + name)).scopes;
    const first = await load("first");
    assert.equal(first.full, false);
    first.toggle();
    assert.equal(first.full, true);
    assert.equal((await load("again")).full, true);
    first.toggle();
    assert.equal((await load("closed")).full, false);
    // Another window of the browser follows the switch.
    const other = await load("other");
    stored.set("stw-monitor-scopes", "full");
    heard({ key: "stw-monitor-scopes" });
    assert.equal(other.full, true);
    stored.set("stw-monitor-scopes", "type");
    // Without storage the lists start with the types and still open.
    broken = true;
    const without = await load("without");
    assert.equal(without.full, false);
    without.toggle();
    assert.equal(without.full, true);
});

test("Tasks and Records draw the type alone until the scopes are switched on, and never cut a scope", () => {
    const read = (name: string) => readFileSync(new URL("../src/" + name, import.meta.url), "utf8");
    const css = read("app.css");
    const lists = ":is(.log, .records)";
    for (const rule of [
        lists + ' .kind-short { display: none; }', lists + ':not([data-scopes]) .kind-column::before { content: var(--bare)',
        lists + ':not([data-scopes]) :is(.kind-scope, .kind-mark) { display: none; }',
        lists + '[data-scopes] .kind-column::before { content: var(--whole)',
        lists + '[data-scopes] .kind-drawn { display: inline-block; white-space: normal; overflow-wrap: anywhere; }',
        '.records[data-two][data-scopes] .record-subject .kind-column { display: block;', '.log[data-two][data-scopes] .log-row {',
    ]) assert.ok(css.split("\n").some(line => line.startsWith(rule)), rule);
    // No other rule cuts or hides a scope in these lists: those that do name another one.
    for (const line of css.split("\n").filter(line => /kind-(scope|column)/.test(line) && /(16|12)ch|display: none|opacity: 0/.test(line)))
        assert.match(line.trim(), /^(\.past|\.work-list|\.kind-column \{|:is\(\.log, \.records\))/, line);
    for (const list of ["Log.svelte", "Records.svelte"]) {
        assert.match(read(list), /data-scopes=\{scopes\.full \? "" : undefined\}/, list);
    }
    // The switch is in the filter line of both lists, right of Clear, which leaves it alone.
    for (const line of ["LogFilter.svelte", "RecordsFilter.svelte"])
        assert.match(read(line), />Clear<\/button>\n\s+<ScopeToggle \/>\n/, line);
    assert.ok(read("app.css").includes("@media (max-width: 360px) { .scope-toggle { margin-inline-start: 0; min-width: 0;"));
    const button = read("ScopeToggle.svelte");
    assert.match(button, /aria-pressed=\{scopes\.full\}/);
    assert.match(button, /\(scopes\.full \? "Hide" : "Show"\) \+ " component scopes"/);
    assert.match(button, />Scopes<\/button>/);
    // The prefix stays one piece of text, whatever is drawn: a copy and a screen reader get it whole.
    assert.match(read("Subject.svelte"), /<span class="kind-text">\{found\.prefix\}<\/span>/);
});

test("only a prefix of more than two lines asks for room above and below", () => {
    assert.equal(isWrapped(16, 16), false);
    assert.equal(isWrapped(32, 16), true);
    assert.equal(isTall(11, 11), false);
    assert.equal(isTall(22, 11), false);
    assert.equal(isTall(33, 11), true);
    const read = (name: string) => readFileSync(new URL("../src/" + name, import.meta.url), "utf8");
    assert.ok(read("app.css").includes("\n:is(.log, .records)[data-scopes] .kind-column:has([data-tall]) { padding-block: 3px; }"));
    assert.match(read("Subject.svelte"), /class="kind-drawn" aria-hidden="true" \{@attach measured\}/);
    assert.ok(read("app.css").includes("\n:is(.log, .records):not([data-two])[data-scopes] .kind-column:has([data-wrapped]) { vertical-align: middle; }"));
});

test("the mark of a break is drawn in both modes, and a higher row keeps the form of its signs", () => {
    const read = (name: string) => readFileSync(new URL("../src/" + name, import.meta.url), "utf8");
    assert.match(read("Subject.svelte"), /\{#if found\.breaking\}<i class="kind-bang" data-text="!"><\/i>\{\/if\}/);
    assert.ok(!/kind-bang[^{]*\{[^}]*display: none/.test(read("app.css")));
    const records = read("Records.svelte");
    // The signs are not scaled with the row; the lines reach from it to the edges above and below.
    assert.ok(!records.includes("preserveAspectRatio"));
    assert.ok(records.includes('<svg y="50%" overflow="visible"><g transform="translate(0 {-ROW / 2})">'));
    assert.ok(records.includes('<svg y={top ? "0" : "50%"} width="100%" height="50%">'));
    assert.ok(records.includes('y1="0" y2="100%" transform="translate(0 {top ? -ROW / 2 : ROW / 2})"'));
});

test("the column of whole prefixes holds only the widest few of many", () => {
    const titles = Array.from({ length: 40 }, (_, i) => "fix(" + "a".repeat(i + 1) + "): x");
    const held = column(titles)!.whole.slice(1, -1).split("\\a ");
    assert.equal(held.length, 12);
    assert.ok(held.includes("fix(" + "a".repeat(40) + "):"));
    assert.ok(held.every(prefix => prefix.length >= "fix():".length + 29));
});

test("the widest prefixes set the column, not those with the most characters", () => {
    const titles = Array.from({ length: 20 }, (_, i) => "fix(" + "i".repeat(20 + i) + "): x");
    const wide = "fix(" + "W".repeat(12) + "):";
    const width = (text: string) => [...text].reduce((sum, letter) => sum + (letter === "W" ? 4 : 1), 0);
    const held = column([...titles, wide + " x"], width)!.whole.slice(1, -1).split("\\a ");
    assert.equal(held.length, 12);
    assert.ok(held.includes(wide));
});

test("the switch leaves the size of the prefix as it is", () => {
    const css = readFileSync(new URL("../src/app.css", import.meta.url), "utf8");
    const sized = [...css.matchAll(/^([^{}\n]*\[data-scopes\][^{}\n]*\.kind[^{}\n]*)\{([^{}]*)\}/gm)]
        .filter(([, selector, body]) => !selector.includes(":not([data-scopes])") && /(^|[\s;])font(-size)?\s*:/.test(body));
    assert.deepEqual(sized.map(([, selector]) => selector.trim()), []);
});

test("the Task types imprv and improve are drawn alike", () => {
    const [short, long] = ["imprv", "improve"].map(type => convention(type + "(monitor): x")!);
    assert.deepEqual([short.type, short.scope, short.kind, short.rest], ["imprv", "monitor", long.kind, "x"]);
    assert.deepEqual([long.type, long.kind], ["improve", "other"]);
    const held = column(["imprv(monitor): x", "improve(monitor): x"])!;
    assert.ok(held.bare.includes("imprv") && held.bare.includes("improve"));
    assert.ok(held.whole.includes("imprv(monitor):") && held.whole.includes("improve(monitor):"));
});
