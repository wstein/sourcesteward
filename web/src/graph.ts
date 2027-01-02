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
/** The angles, from straight down, at which the lines of one side leave a node, the nearest lane steepest. */
const spread = (index: number, count: number) => count < 2 ? 58 : 32 + index * 70 / (count - 1);
/** A head that points up, its tip at the point. */
const upward = (x: number, y: number, half: number) => "M" + x + " " + y + "l" + half + " 5h" + -2 * half + "z";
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
        const degrees = spread(merged.indexOf(line.to), merged.length);
        const nth = merged.indexOf(line.to);
        // From four on the heads stand too close at the node: only the outer two of a side are drawn.
        const crowded = merged.length > 3 && nth > 0 && nth < merged.length - 1;
        return { angle: side * degrees * Math.PI / 180, several: merged.length > 1, crowded };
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
        if (line.to === lane.col) return upward(at, mid + 5, 3);
        // Two lanes drawn on one run straight, under the head of the first parent.
        if (x(line.to) === at || slant(lane, line)?.crowded) return "";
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

// The railroad beside the list of Tasks: a column per Stream and a lane per Task that stands on a row below it. It is
// one drawing over the whole list, so that a line runs on through the headings.

/** What a row of the list is in the railroad. `on` is the row its line comes from: `null` where that is not in the
 * list, absent where the row has no line. `repo` is the place of its repository among those served. */
export interface RailRow { key: string; repo: number; node: "stream" | "task" | "planned" | "unknown" | "abandoned" | "none"; tip: boolean; on?: string | null }
/** `col` of each row, the row its line starts at (`null`: the line ends open), and the number of columns. `apart`:
 * the last of them holds the planned Tasks and no line. */
export interface Rail { col: number[]; under: (number | null | undefined)[]; count: number; apart?: boolean }

/** `repos` is how many Streams there are: they keep the left columns. */
export function rail(rows: readonly RailRow[], repos: number): Rail {
    const at = new Map(rows.map((row, index) => [row.key, index]));
    // The last row each lane is taken for.
    const busy: number[] = [];
    let count = Math.max(1, repos);
    const under: Rail["under"] = [];
    const col = rows.map((row, index) => {
        if (row.node === "stream") return row.repo;
        // A line starts at a sign further down; one to anything else ends open.
        const below = row.on === undefined ? undefined : at.get(row.on ?? "") ?? -1;
        under[index] = below === undefined ? undefined
            : below > index && rows[below].node !== "abandoned" && rows[below].node !== "none" && rows[below].node !== "planned" ? below : null;
        if (row.node === "none" || row.node === "planned") return repos;
        let lane = repos;
        while (busy[lane] >= index) lane++;
        // An open end reaches into the next row, which keeps clear of it.
        const end = under[index];
        busy[lane] = end === undefined ? index : end === null ? index + 1 : end - 1;
        count = Math.max(count, lane + 1);
        return lane;
    });
    // A planned Task stands on nothing, so its sign is in a column no line runs through.
    if (!rows.some(row => row.node === "planned")) return { col, under, count };
    const last = col.reduce((most, own, index) => rows[index].node === "planned" ? most : Math.max(most, own + 1), Math.max(1, repos));
    return { col: col.map((own, index) => rows[index].node === "planned" ? last : own), under, count: last + 1, apart: true };
}

/** The widest the column of the railroad is, on a phone from and to. */
const WIDE = 174, NARROW = [62, 76] as const;
/** How far the planned Tasks stand from the last line, at least. */
const APART = 9;
export interface RailSize { width: number; step: number; edge: number; gap?: number }

/** The lanes stand closer the more there are: the column never grows beyond its widest. */
export function railSize(count: number, narrow: boolean, apart = false): RailSize {
    const edge = narrow ? 7 : 10;
    const cap = narrow ? Math.max(NARROW[0], Math.min(NARROW[1], 2 * edge + (count - 1) * 6)) : WIDE;
    const step = count > 1 ? Math.min(COL, (cap - 2 * edge) / (count - 1)) : COL;
    const width = narrow ? cap : Math.round(2 * edge + (count - 1) * step);
    if (!apart || count < 2 || step >= APART) return { width, step, edge };
    // The lines move together a little to leave that room.
    const closer = count > 2 ? Math.min(step, (cap - 2 * edge - APART) / (count - 2)) : step;
    return { width: narrow ? cap : Math.round(2 * edge + (count - 2) * closer + APART), step: closer, edge, gap: APART };
}

/** A path of the railroad. `of` is the row whose line it is; the lines of the Streams have none. */
export interface Track { d: string; kind: "line" | "head" | "open"; of?: number }

/** Every line turns off its upright at the same height above the sign it goes to, with the same radius. */
const TURN = { height: 22, radius: 10 };

/** A line from its node down to another column: upright, the corner and straight on into the middle of the sign. The
 * corners are all as high, so the lines of one sign come at angles of their own and meet only there. */
function corner(from: number, top: number, to: number, foot: number) {
    const side = Math.sign(from - to);
    const { radius } = TURN, bend = Math.max(top, foot - TURN.height);
    // Seen from the centre of the corner: where its circle lets go towards the sign.
    const u = side * (to - from) + radius, v = foot - bend;
    const turn = Math.atan2(v, u) - Math.acos(Math.min(1, radius / Math.hypot(u, v)));
    const leave = [from - side * radius * (1 - Math.cos(turn)), bend + radius * Math.sin(turn)];
    return "M" + from + " " + top + "V" + bend + "A" + radius + " " + radius + " 0 0 " + (side > 0 ? 1 : 0) + " "
        + leave[0].toFixed(1) + " " + leave[1].toFixed(1) + "L" + to + " " + foot;
}

/** `places` are the middle and the height of each row. */
export function tracks(rows: readonly RailRow[], plan: Rail, places: readonly { y: number; height: number }[], size: RailSize) {
    const x = (col: number) => {
        const lane = Math.min(col, plan.count - 1), away = plan.apart && size.gap && lane === plan.count - 1;
        return +(size.edge + (away ? (lane - 1) * size.step + size.gap! : lane * size.step)).toFixed(2);
    };
    const head = Math.max(1.2, Math.min(3, size.step / 2));
    const found: Track[] = [];
    // Each Stream from one of its Tasks down to the next, and a little beyond the last.
    const last = new Map<number, number>();
    rows.forEach((row, index) => {
        if (row.node !== "stream") return;
        const before = last.get(row.repo);
        if (before !== undefined) found.push({ kind: "line", d: "M" + x(row.repo) + " " + places[before].y + "V" + places[index].y });
        found.push({ kind: "head", d: upward(x(row.repo), places[index].y + 5, 3) });
        last.set(row.repo, index);
    });
    for (const [repo, index] of last) {
        const { y, height } = places[index];
        found.push({ kind: "line", d: "M" + x(repo) + " " + y + "v" + (height / 2 + 6) });
    }
    const arrivals = new Map<number, number[]>();
    plan.under.forEach((below, index) => {
        const { y, height } = places[index];
        if (below === null) found.push({ kind: "open", of: index, d: "M" + x(plan.col[index]) + " " + y + "v" + (height / 2 + 2) });
        else if (below !== undefined) arrivals.set(below, [...arrivals.get(below) ?? [], index]);
    });
    // Each line goes down its lane, turns at the corner that all share and runs straight into its sign.
    for (const [below, above] of arrivals) {
        const to = x(plan.col[below]), foot = places[below].y;
        above.sort((a, b) => Math.abs(x(plan.col[a]) - to) - Math.abs(x(plan.col[b]) - to));
        above.forEach((index, nth) => {
            const from = x(plan.col[index]), top = places[index].y, side = Math.sign(from - to);
            const d = !side ? "M" + from + " " + top + "V" + foot : corner(from, top, to, foot);
            found.push({ kind: "line", of: index, d }, { kind: "head", of: index, d: upward(from, top + 6, head) });
        });
    }
    return { x, found };
}

/** The guide from a sign at `x` to the bar of its row at `end`, at the height `y`; none where the sign is at the edge. */
export const guide = (x: number, end: number, y: number): string | null =>
    end - x - 6 < 6 ? null : "M" + (x + 6) + " " + y + "H" + end;
