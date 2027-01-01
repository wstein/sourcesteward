// The labels of a Record that fit beside its title; the others are counted.
import type { WebLabel } from "./api.gen.ts";

const ORDER: Record<WebLabel["kind"], number> = { head: 0, stream: 1, branch: 2, tag: 3 };
const GAP = 8, REST = 26;
/** About what a label takes, in pixels. */
const width = (label: WebLabel) => Math.min(192, label.name.length * 6 + 14);

/** A label may be cut short, so its tooltip names it and not only its kind. */
export const labelTitle = (label: WebLabel) => label.kind + ": " + label.name;

/** HEAD and the Stream first; those two and the first label always show, the title gives way to them. */
export function fit(labels: readonly WebLabel[], room: number): { shown: WebLabel[]; rest: WebLabel[] } {
    const sorted = [...labels].sort((a, b) => ORDER[a.kind] - ORDER[b.kind]);
    // Less than no room: the title would be cut short for them, so even HEAD and the branch are only counted.
    if (room < 0) return { shown: [], rest: sorted };
    let taken = 0, count = 0;
    for (const label of sorted) {
        const next = taken + width(label) + GAP;
        if (count && ORDER[label.kind] > 1 && next + (count + 1 < sorted.length ? REST : 0) > room) break;
        taken = next;
        count += 1;
    }
    return { shown: sorted.slice(0, count), rest: sorted.slice(count) };
}
