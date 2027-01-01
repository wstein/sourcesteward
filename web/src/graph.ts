// Where the Records of a list stand beside each other: one lane per line of history that is still open.

/** A piece of a line in one row, from the column at its top, middle or bottom to another. */
export interface Line { from: number; to: number; half: "top" | "bottom" }
export interface Lane { col: number; lines: Line[]; width: number }

/** `rows` are in the order shown, every child above its parents. */
export function lanes(rows: readonly { id: string; parents: readonly string[] }[]): Lane[] {
    // The commit each column is waiting for.
    const open: (string | null)[] = [];
    const free = () => {
        const found = open.indexOf(null);
        return found < 0 ? open.push(null) - 1 : found;
    };
    return rows.map(row => {
        const first = open.indexOf(row.id);
        const col = first < 0 ? free() : first;
        const lines: Line[] = [];
        open.forEach((id, at) => {
            if (id === null) return;
            lines.push({ from: at, to: id === row.id ? col : at, half: "top" });
            if (id === row.id) open[at] = null;
        });
        const passing = open.flatMap((id, at) => id === null ? [] : [at]);
        row.parents.forEach((parent, index) => {
            // The first parent goes on in the column of the commit.
            let to = index === 0 ? col : open.indexOf(parent);
            if (to < 0) to = free();
            open[to] = parent;
            lines.push({ from: col, to, half: "bottom" });
        });
        for (const at of passing) lines.push({ from: at, to: at, half: "bottom" });
        const width = 1 + Math.max(col, ...lines.map(line => Math.max(line.from, line.to)));
        while (open.length && open[open.length - 1] === null) open.pop();
        return { col, lines, width };
    });
}
