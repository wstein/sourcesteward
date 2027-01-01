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
