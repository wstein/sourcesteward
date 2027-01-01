import assert from "node:assert/strict";
import { test } from "node:test";
import { drawing, lanes, lanesDrawn } from "../src/graph.ts";

type Point = [number, number];
const row = (id: string, ...parents: string[]) => ({ id, parents });

/** Points close along a path of `M`, `V` and `C`, each with the direction of the path there. */
function walk(path: string) {
    const n = path.match(/-?\d+(\.\d+)?/g)!.map(Number);
    const a: Point = [n[0], n[1]];
    const [b, c, d]: Point[] = path.includes("C") ? [[n[2], n[3]], [n[4], n[5]], [n[6], n[7]]]
        : [[a[0], a[1] + (n[2] - a[1]) / 3], [a[0], a[1] + (n[2] - a[1]) * 2 / 3], [a[0], n[2]]];
    const steps = Array.from({ length: 4001 }, (_, step) => {
        const t = step / 4000, u = 1 - t;
        const at = [0, 1].map(i => u * u * u * a[i] + 3 * u * u * t * b[i] + 3 * u * t * t * c[i] + t * t * t * d[i]);
        const to = [0, 1].map(i => u * u * (b[i] - a[i]) + 2 * u * t * (c[i] - b[i]) + t * t * (d[i] - c[i]));
        return { at: at as Point, angle: Math.atan2(to[1], to[0]) };
    });
    return { steps, start: a, end: d };
}

/** The tip of a head and the middle of its back. */
function head(path: string): [Point, Point] {
    const down = /^M(\S+) (\S+)l3 5h-6z$/.exec(path);
    if (down) return [[+down[1], +down[2]], [+down[1], +down[2] + 5]];
    const n = path.match(/-?\d+(\.\d+)?/g)!.map(Number);
    return [[n[0], n[1]], [(n[2] + n[4]) / 2, (n[3] + n[5]) / 2]];
}

const graphs: Record<string, [ReturnType<typeof row>[], string?]> = {
    "a merge from the right": [[row("m", "a", "b"), row("b", "a"), row("a")], "m"],
    // A Task that takes the Stream in: the merged line leaves to the left.
    "a merge from the left": [[row("t", "u", "s"), row("s", "base"), row("u", "base"), row("base")], "s"],
    "a merge across lanes": [[row("x", "base"), row("y", "base"), row("z", "base"), row("m", "base", "w"), row("w", "base"), row("base")]],
    "three parents and more": [[row("o", "a", "b", "c", "d"), row("b", "a"), row("c", "a"), row("d", "a"), row("a")], "o"],
    "more lanes than are drawn": [[..."abcdefg"].map(id => row(id, "base")).concat(row("m", "base", "n"), row("n", "base"), row("base"))],
};

for (const [name, [rows, trunk]] of Object.entries(graphs)) {
    for (const [height, most] of [[28, 12], [46, 4]]) {
        test(name + ", rows of " + height + ": every head lies on its line and points along it", () => {
            const { x, path, arrow } = drawing(height, most);
            let below: string[] | null = null;
            for (const lane of lanes(rows, trunk)) {
                const drawn = lane.lines.map(line => ({ line, ...walk(path(lane, line)) }));
                const node = [x(lane.col), height / 2];
                for (const { line, steps, start, end } of drawn) {
                    // A line ends on the node or on the edge of the row, where the next row takes it up.
                    if ((line.half === "top" ? line.to : line.from) === lane.col) assert.deepEqual(line.half === "top" ? end : start, node);
                    // Nothing is drawn beyond the last column.
                    assert.ok(steps.every(step => step.at[0] <= x(most - 1) + 1e-6), path(lane, line) + " leaves the graph");
                    const arrowed = arrow(lane, line);
                    // Every line from the node to another column has a head, unless both are drawn in one place.
                    if (line.half === "bottom" && line.from === lane.col && x(line.to) !== x(lane.col) && lane.lines.filter(other => other.half === "bottom" && other.from === lane.col).length < 5) assert.ok(arrowed, "no head on " + path(lane, line));
                    if (!arrowed) continue;
                    const [tip, back] = head(arrowed);
                    const off = (at: Point) => Math.hypot(at[0] - tip[0], at[1] - tip[1]);
                    const near = steps.reduce((best, step) => off(step.at) < off(best.at) ? step : best);
                    assert.ok(off(near.at) < .05, arrowed + " is off " + path(lane, line));
                    // The head points back to where the line comes from: against the direction of the walk.
                    const turn = Math.atan2(back[1] - tip[1], back[0] - tip[0]) - near.angle;
                    assert.ok(Math.abs(Math.atan2(Math.sin(turn), Math.cos(turn))) < .05, arrowed + " does not point along " + path(lane, line));
                    assert.ok(Math.max(Math.abs(tip[0] - node[0]), Math.abs(tip[1] - node[1])) <= 5, arrowed + " leaves a gap to the node");
                }
                // The heads of several merged lines stand apart.
                const backs = [...new Set(drawn.map(found => arrow(lane, found.line)).filter(Boolean))].map(found => head(found)[1]);
                backs.forEach((one, at) => backs.slice(at + 1).forEach(other =>
                    assert.ok(Math.hypot(one[0] - other[0], one[1] - other[1]) >= 4, "two heads lie on each other")));
                const above = drawn.filter(found => found.line.half === "top").map(found => String(found.start[0]));
                if (below) assert.deepEqual([...new Set(above)].sort(), below);
                below = [...new Set(drawn.filter(found => found.line.half === "bottom").map(found => String(found.end[0])))].sort();
            }
        });
    }
}

test("a phone draws four columns, and the fourth says when it stands for several lanes", () => {
    assert.deepEqual([lanesDrawn(true), lanesDrawn(false)], [4, 12]);
    // Six Tasks side by side: their lanes from the fourth on lie on one column.
    const found = lanes([..."abcdef"].map(id => row(id, "base")).concat(row("base")));
    const { x, path, shared } = drawing(46, lanesDrawn(true));
    const last = x(3);
    const of = (at: number) => found[at].lines.filter(line => x(line.from) === last && x(line.to) === last);
    // Below the fourth Task one lane lies there, below the fifth two.
    assert.deepEqual(of(3).map(line => shared(found[3], line)), of(3).map(() => false));
    assert.ok(of(4).length && of(4).every(line => shared(found[4], line)));
    // The line of the fourth Task stays away from the node of the fifth.
    assert.deepEqual(of(4).filter(line => line.from !== found[4].col).map(line => path(found[4], line)),
        ["M" + last + " 0V15", "M" + last + " 31V46"]);
    assert.equal(drawing(28, lanesDrawn(false)).shared(found[4], of(4)[0]), false);
});

test("of many parents merged from one side only the outer two get a head, so that heads do not run together", () => {
    for (const parents of [3, 4, 6, 7]) {
        const ids = [..."abcdefg"].slice(0, parents);
        const [top] = lanes([row("merge", ...ids), ...ids.map(id => row(id, "base")), row("base")]);
        const { x, arrow } = drawing(28, 12);
        const merged = top.lines.filter(line => line.half === "bottom" && line.from === top.col && x(line.to) !== x(top.col));
        assert.equal(merged.length, parents - 1);
        assert.equal(merged.filter(line => arrow(top, line)).length, parents > 4 ? 2 : parents - 1, parents + " parents");
    }
});
