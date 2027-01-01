// Where the Records of a list stand beside each other: one lane per line of history that is still open.

/** A piece of a line in one row, from the column at its top, middle or bottom to another, and the row it comes from. */
export interface Line { from: number; to: number; half: "top" | "bottom"; of: number }
export interface Lane { col: number; lines: Line[]; width: number }

/**
 * `rows` are in the order shown, every child above its parents. `trunk` is the tip of the default Stream: it and its
 * first parents keep the left column, which nothing else takes.
 */
export function lanes(rows: readonly { id: string; parents: readonly string[] }[], trunk?: string): Lane[] {
    const known = new Map(rows.map(row => [row.id, row]));
    const stream = new Set<string>();
    for (let at = known.get(trunk ?? ""); at; at = known.get(at.parents[0] ?? "")) stream.add(at.id);
    const kept = trunk ? 1 : 0;
    // The commit each column is waiting for.
    const open: (string | null)[] = trunk ? [null] : [];
    // The row whose line runs in each column.
    const owner: number[] = [];
    const free = () => {
        const found = open.indexOf(null, kept);
        return found < 0 ? open.push(null) - 1 : found;
    };
    return rows.map((row, index) => {
        const first = open.indexOf(row.id);
        const col = stream.has(row.id) ? 0 : first < 0 ? free() : first;
        const lines: Line[] = [];
        open.forEach((id, at) => {
            if (id === null) return;
            lines.push({ from: at, to: id === row.id ? col : at, half: "top", of: owner[at] });
            if (id === row.id) open[at] = null;
        });
        const passing = open.flatMap((id, at) => id === null ? [] : [at]);
        row.parents.forEach((parent, nth) => {
            // The first parent goes on in the column of the commit.
            let to = nth === 0 ? col : open.indexOf(parent);
            if (to < 0) to = free();
            open[to] = parent;
            // Every line a row starts has that row's colour, the one to a merged commit too.
            owner[to] = index;
            lines.push({ from: col, to, half: "bottom", of: index });
        });
        for (const at of passing) lines.push({ from: at, to: at, half: "bottom", of: owner[at] });
        const width = 1 + Math.max(col, ...lines.map(line => Math.max(line.from, line.to)));
        while (open.length > kept && open[open.length - 1] === null) open.pop();
        return { col, lines, width };
    });
}

/** The width of a column. */
export const COL = 14;
/** How far from the middle of a node the head of a merged line has its tip: the edge of the node. */
const EDGE = 4.5;
/** How far before and after the middle of a node a line that is not its own stays away. */
const GAP = 8;
type Point = [number, number];
/** The columns a list draws: on a phone the graph leaves the subject its place. */
export const lanesDrawn = (narrow: boolean) => narrow ? 4 : 12;

/** How the lines of a row of height `row` are drawn where at most `most` columns are: lanes beyond lie on the last. */
export function drawing(row: number, most: number) {
    const x = (col: number) => Math.min(col, most - 1) * COL + COL / 2 + 3;
    const mid = row / 2;
    const last = x(most - 1);
    /** Whether the last column holds several lanes of this row. */
    const bundled = (lane: Lane) => new Set(lane.lines.flatMap(line => [line.from, line.to]).concat(lane.col)
        .filter(col => col >= most - 1)).size > 1;
    /** A piece of the last column that stands for several lanes, which the list draws broken. */
    const shared = (lane: Lane, line: Line) => x(line.from) === last && x(line.to) === last && bundled(lane);
    /** A merged line leaves its node slanted, so that its head stands clear of the head of the first parent. Several
     * from one side leave at angles of their own, the nearest lane steepest. */
    function slant(lane: Lane, line: Line) {
        const side = Math.sign(x(line.to) - x(line.from));
        if (line.half !== "bottom" || line.from !== lane.col || !side) return null;
        const merged = [...new Set(lane.lines.filter(other => other.half === "bottom" && other.from === lane.col
            && Math.sign(x(other.to) - x(other.from)) === side).map(other => other.to))].sort((a, b) => side * (a - b));
        // From straight down, towards the side.
        const degrees = merged.length < 2 ? 58 : 32 + merged.indexOf(line.to) * 70 / (merged.length - 1);
        return { angle: side * degrees * Math.PI / 180, several: merged.length > 1 };
    }
    /** The four points of the curve from one column to another in the upper or the lower half of a row. */
    function curve(lane: Lane, line: Line): [Point, Point, Point, Point] {
        const [top, end] = line.half === "top" ? [0, mid] : [mid, row];
        const from = x(line.from), to = x(line.to), bend = (top + end) / 2;
        const slanted = slant(lane, line);
        const leave: Point = slanted ? [from + 14 * Math.sin(slanted.angle), mid + 14 * Math.cos(slanted.angle)] : [from, bend];
        return [[from, top], leave, [to, bend], [to, end]];
    }
    function path(lane: Lane, line: Line) {
        const [a, b, c, d] = curve(lane, line);
        // Another line in the column of a node stops short of it, so that it does not seem to run through it.
        const foreign = line.from === line.to && line.from !== lane.col && a[0] === x(lane.col);
        const [top, end] = foreign ? line.half === "top" ? [a[1], d[1] - GAP] : [a[1] + GAP, d[1]] : [a[1], d[1]];
        return a[0] === d[0] ? "M" + a[0] + " " + top + "V" + end
            : "M" + a.join(" ") + "C" + b.map(n => +n.toFixed(2)).join(" ") + " " + c.join(" ") + " " + d.join(" ");
    }
    /** The head of the line from the node in `col`: it points from a parent to the commit that follows it, as its
     * line arrives there. */
    function arrow(lane: Lane, line: Line) {
        if (line.half !== "bottom" || line.from !== lane.col) return "";
        const at = x(lane.col);
        if (line.to === lane.col) return "M" + at + " " + (mid + 5) + "l3 5h-6z";
        // Two lanes drawn on one run straight, under the head of the first parent.
        if (x(line.to) === at) return "";
        const points = curve(lane, line);
        // Narrower where heads stand side by side.
        const wide = slant(lane, line)?.several ? 2 : 3;
        // The place and the direction of the curve after the part `t` of it.
        const spot = (t: number): [Point, Point] => {
            const u = 1 - t;
            const mix = (axis: 0 | 1) => u * u * u * points[0][axis] + 3 * u * u * t * points[1][axis]
                + 3 * u * t * t * points[2][axis] + t * t * t * points[3][axis];
            const slope = (axis: 0 | 1) => 3 * (u * u * (points[1][axis] - points[0][axis])
                + 2 * u * t * (points[2][axis] - points[1][axis]) + t * t * (points[3][axis] - points[2][axis]));
            return [[mix(0), mix(1)], [slope(0), slope(1)]];
        };
        let low = 0, high = 1;
        for (let step = 0; step < 20; step++) {
            const half = (low + high) / 2, [[px, py]] = spot(half);
            if (Math.max(Math.abs(px - at), Math.abs(py - mid)) < EDGE) low = half; else high = half;
        }
        const [[px, py], [dx, dy]] = spot(high);
        const length = Math.hypot(dx, dy), along = [dx / length, dy / length];
        const point = (back: number, aside: number) =>
            (px + along[0] * back - along[1] * aside).toFixed(2) + " " + (py + along[1] * back + along[0] * aside).toFixed(2);
        return "M" + point(0, 0) + "L" + point(5, wide) + "L" + point(5, -wide) + "Z";
    }
    return { x, path, arrow, shared };
}

/** The rows of another piece of the list behind those already there. A Record that arrived in between moves the rows,
 * so a piece can begin with one that is listed. */
export function joined<Row extends { id: string }>(rows: readonly Row[], more: readonly Row[]): Row[] {
    const listed = new Set(rows.map(row => row.id));
    return [...rows, ...more.filter(row => !listed.has(row.id))];
}

/** What a list that is not the whole history says about what is not in it. */
export function beyond(found: { cut: boolean; shallow: boolean }): string {
    return found.cut ? "The history is longer than is read." : found.shallow ? "Older Records are not in this clone." : "";
}
