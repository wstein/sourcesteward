import assert from "node:assert/strict";
import { test } from "node:test";
import type { Overview } from "../src/api.gen.ts";
import { limits } from "../src/layout.ts";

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
    assert.deepEqual(limits(900, one, false), { two: false, tight: false });
    assert.deepEqual(limits(900, several, false), { two: false, tight: true });
});

test("two lines as soon as the title has less than about thirty characters", () => {
    assert.equal(limits(700, several, false).two, true);
    assert.equal(limits(700, one, false).two, true);
    assert.equal(limits(780, one, false).two, false);
    // Where nothing hovers the copy signs take their own room.
    assert.equal(limits(780, one, true).two, true);
});

test("before the list is measured it is one line", () => {
    assert.deepEqual(limits(0, several, false), { two: false, tight: false });
});
