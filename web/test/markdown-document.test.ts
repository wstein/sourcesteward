import assert from "node:assert/strict";
import { test } from "node:test";
import { markdown } from "../src/markdown.ts";

test("a file keeps its front matter as it is written, shows images by name and drops no line", () => {
    const blocks = markdown("---\r\ntitle: Usage\r\n---\r\n![logo](logo.png)\r\n", true);
    assert.deepEqual(blocks[0], { t: "code", s: "---\ntitle: Usage\n---" });
    assert.deepEqual(blocks[1], { t: "p", c: [{ t: "text", s: "[image: logo]" }] });
    assert.equal(blocks.length, 2);
});
