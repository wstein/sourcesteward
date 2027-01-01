import assert from "node:assert/strict";
import { test } from "node:test";
import { fileAt, files, formatFiles, parseFiles } from "../src/route.ts";
import { above, lines, tree } from "../src/tree.ts";

const entry = (path: string) => ({ path, submodule: null, secret: false, odd: false });

test("folders come first and numbers count by value", () => {
    const top = tree(["b10.txt", "b9.txt", "src/z.rs", "src/a/x.rs", "a.txt"].map(entry));
    assert.deepEqual(top.folders.map(folder => folder.path), ["src"]);
    assert.deepEqual(top.files.map(file => file.name), ["a.txt", "b9.txt", "b10.txt"]);
    assert.deepEqual(top.folders[0].folders.map(folder => folder.path), ["src/a"]);
    assert.deepEqual(above("src/a/x.rs"), ["src", "src/a"]);
    assert.deepEqual(above("a.txt"), []);
});

test("a last newline starts no line", () => {
    assert.deepEqual(lines("a\r\nb\n"), ["a", "b"]);
    assert.deepEqual(lines("a\n\n"), ["a", ""]);
    assert.deepEqual(lines(""), []);
});

test("the address of a file holds its Record, path and view", () => {
    const at = { ...fileAt("local-1", "a".repeat(40), "docs/a b&c.md"), view: "file" as const, line: 7 };
    assert.deepEqual(parseFiles(formatFiles(at)), at);
    assert.deepEqual(parseFiles("#files=local-1"), files("local-1"));
    assert.equal(parseFiles("#file=local-1"), null);
    assert.equal(parseFiles("#records=local-1"), null);
});
