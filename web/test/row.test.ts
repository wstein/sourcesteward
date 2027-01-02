import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { guide } from "../src/graph.ts";
import { listedRow } from "../src/log.ts";
import { rowKey, type Entry } from "../src/model.ts";

const read = (name: string) => readFileSync(new URL("../src/" + name, import.meta.url), "utf8");

test("a guide runs from a sign to the bar of its row, and none where the sign is at the edge", () => {
    assert.equal(guide(20, 80, 15), "M26 15H80");
    assert.equal(guide(68, 80, 15), "M74 15H80");
    assert.equal(guide(69, 80, 15), null);
});

test("a Task ID is read on every tint of a row, in every colour of a Task", () => {
    const model = read("model.ts"), css = read("app.css");
    const list = (name: string) => JSON.parse(model.match(new RegExp("const " + name + " = (\\[[^\\]]*\\])"))![1]) as number[];
    const hues = list("HUES"), lights = list("LIGHTNESS");
    assert.ok(hues.length > 1 && hues.length === lights.length);
    const share = Number(css.match(/color: color-mix\(in srgb, var\(--series-color\) (\d+)%, var\(--ink\)\);/)![1]) / 100;
    const named = (name: string) => [1, 3, 5].map(at => parseInt(css.match(new RegExp("--" + name + ": (#[0-9a-f]{6})"))![1].slice(at, at + 2), 16));
    const hsl = (hue: number, light: number) => [0, 8, 4].map(n => {
        const k = (n + hue / 30) % 12, l = light / 100;
        return 255 * (l - .58 * Math.min(l, 1 - l) * Math.max(-1, Math.min(k - 3, 9 - k, 1)));
    });
    const mix = (a: number[], b: number[], part: number) => a.map((value, at) => value * part + b[at] * (1 - part));
    const light = (colour: number[]) => colour.map(v => v / 255 <= .04045 ? v / 255 / 12.92 : ((v / 255 + .055) / 1.055) ** 2.4)
        .reduce((sum, v, at) => sum + v * [.2126, .7152, .0722][at], 0);
    const tints = [...css.matchAll(/--series-(?:rest|hover|selected): hsl\([^/]*\/ (\.\d+)\)/g)].map(found => Number(found[1]));
    assert.equal(tints.length, 3);
    for (const [at, hue] of hues.entries()) {
        const colour = hsl(hue, lights[at]), text = light(mix(colour, named("ink"), share));
        for (const ground of [named("card"), named("page")])
            for (const tint of [0, ...tints]) {
                const behind = light(mix(colour, ground, tint));
                const ratio = (Math.max(text, behind) + .05) / (Math.min(text, behind) + .05);
                assert.ok(ratio >= 4.5, "hue " + hue + " on tint " + tint + ": " + ratio.toFixed(2));
            }
    }
});

test("each row has its bar and guide, the stressed one its tint, and an abandoned Task says so", () => {
    const css = read("app.css");
    for (const rule of [
        ".record-graph.rail path.rail-guide { fill: none; stroke-width: 1.5; stroke-dasharray: 0 4; stroke-linecap: round; }",
        ".log-row::before { content: \"\";", ".log-row[data-lit] { background:", ".side-change[data-series][data-lit] {",
        ".change-id[data-series][data-abandoned] { text-decoration: line-through; }", ".rail [data-dim] { opacity: .5; }",
    ]) assert.ok(css.split("\n").some(line => line.startsWith(rule)), rule);
    // The tint of the stressed row comes after the tint under the pointer, which would take its place.
    assert.ok(css.indexOf("\n.log-row[data-lit]") > css.indexOf("\n.log-row:hover, .log-row:focus-within"));
    assert.match(read("Chip.svelte"), /\{#if abandoned\}<span class="sr-only">abandoned<\/span>\{\/if\}/);
    assert.match(read("Log.svelte"), /data-lit=\{lit === rowKey\(entry\) \? "" : undefined\}/);
    assert.match(read("Row.svelte"), /data-lit=\{marks\.row === rowKey\(entry\) \? "" : undefined\}/);
});

test("the IDs stand clear of the bar, and the title alone is underlined", () => {
    const read = (name: string) => readFileSync(new URL("../src/" + name, import.meta.url), "utf8");
    const css = read("app.css");
    assert.ok(css.includes("\n.log .log-body .log-rows .log-row > :is(.log-head, .log-record), .log[data-two] .log-body .log-rows .log-row > .log-task { padding-inline-start: var(--id-gap, 9px); }\n"));
    assert.ok(css.includes("\n.log[data-two] .log-body[data-give~=\"7\"] .log-rows .log-row > .log-second { padding-inline-start: var(--id-gap, 9px); }\n"));
    assert.match(css, /\n\.log-row::before \{[^}]*width: 3px;/);
    // In forced colours the bar takes the colour of the text: the selector outranks that of the series colour.
    assert.ok(css.includes("\n  .log-rows .log-row::before { forced-color-adjust: none; background: CanvasText; }\n"));
    assert.ok(css.includes("@container log (max-width: 30rem) { .log[data-two] .log-rows .log-row { --id-gap: 7px; } }"));
    assert.ok(css.includes("\n.log-title:hover .title-text { text-decoration: underline; }\n"));
    assert.ok(!css.includes(".log-title:hover { text-decoration"));
    // Both titles, with and without a prefix, stand in the element that is underlined.
    assert.equal(read("Subject.svelte").match(/<span class="title-text">/g)?.length, 2);
});

test("a Record row of two lines with scopes keeps its graph on whole pixels", () => {
    // The drawing is 46 px high and stands in the middle: 2 px above and below it stay whole at whole pixel ratios.
    assert.ok(read("app.css").includes("\n.records[data-two][data-scopes] .record-row { height: auto; min-height: 50px; }\n"));
});

// Two repositories that hold the same Task ID.
const twins = ["a", "b"].map(key => ({ repo: { key }, task: { id: "T1" } }) as unknown as Entry);

test("the pointer on an entry of Active Work stresses the row of its own repository", () => {
    assert.equal(listedRow(twins, rowKey(twins[1]!)), rowKey(twins[1]!));
    // No row of the list, no stress.
    assert.equal(listedRow(twins.slice(0, 1), rowKey(twins[1]!)), null);
    assert.match(read("Row.svelte"), /marks\.side = rowKey\(entry\); \}/);
    assert.match(read("Log.svelte"), /\?\? listedRow\(listed, marks\.side\)\);/);
});

test("the stressed row stresses the entry of Active Work of its own repository", () => {
    assert.notEqual(rowKey(twins[0]!), rowKey(twins[1]!));
    assert.match(read("Log.svelte"), /marks\.row = listedRow\(listed, lit\);/);
    // Leaving the list lets go of it.
    assert.match(read("Log.svelte"), /marks\.row = listedRow\(listed, lit\);\n\s*return \(\) => \{ marks\.row = null; \};/);
    assert.match(read("Row.svelte"), /data-lit=\{marks\.row === rowKey\(entry\) \? "" : undefined\}/);
});
