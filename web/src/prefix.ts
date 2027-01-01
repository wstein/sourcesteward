// The convention prefix of a subject, `type(scope)!:`, which stays in front of it in its own colour. In a list all
// prefixes stand in one column, so that every title starts at the same place.

export type Kind = "fix" | "feat" | "docs" | "test" | "perf" | "other";
export interface Convention { prefix: string; type: string; scope: string; kind: Kind; breaking: boolean; rest: string }

const PREFIX = /^([a-z]+)(\([^()]*\))?(!)?:[ \t]+(?=\S)/;
const KINDS: Record<string, Kind> = { fix: "fix", revert: "fix", feat: "feat", docs: "docs", test: "test", perf: "perf" };

export function convention(subject: string): Convention | null {
    const found = PREFIX.exec(subject);
    if (!found) return null;
    const [all, type, scope, bang] = found;
    return {
        prefix: all.trimEnd(), type, scope: scope?.slice(1, -1) ?? "", kind: Object.hasOwn(KINDS, type) ? KINDS[type] : "other",
        breaking: !!bang, rest: subject.slice(all.length),
    };
}

/** What the column of a list has to hold, each as a CSS string with one prefix in a line: the whole prefixes, the
 *  least each needs with its type whole and its scope cut, and for a narrow list the types alone; those that mark a
 *  break apart, since they are drawn bold. A prefix far longer than the others of its list does not widen the column;
 *  it is cut like any prefix in a narrower one. Null where no title has a prefix. */
export function column(titles: Iterable<string>) {
    const sets = {
        full: new Set<string>(), bold: new Set<string>(), short: new Set<string>(), boldShort: new Set<string>(),
        types: new Set<string>(), boldTypes: new Set<string>(),
    };
    const all = [...titles].map(convention).filter(found => found !== null);
    // Three characters above what nine in ten of them need, and never below the 16 of a middle width.
    const lengths = all.map(found => found.prefix.length).sort((a, b) => a - b);
    const limit = Math.max(16, (lengths[Math.floor((lengths.length - 1) * .9)] ?? 0) + 3);
    for (const found of all) {
        if (found.prefix.length <= limit) (found.breaking ? sets.bold : sets.full).add(found.prefix);
        const mark = found.breaking ? "!:" : ":";
        (found.breaking ? sets.boldShort : sets.short).add(found.type + (found.scope ? "(" + (found.scope.length > 2 ? found.scope[0] + "…" : found.scope) + ")" : "") + mark);
        (found.breaking ? sets.boldTypes : sets.types).add(found.type + mark);
    }
    if (!all.length) return null;
    // Sorted, so that the same prefixes give the same string and nothing is set again.
    const text = (set: Set<string>) => '"' + [...set].sort().map(line => line.replace(/[\\"]/g, "\\$&")).join("\\a ") + '"';
    return {
        full: text(sets.full), bold: text(sets.bold), short: text(sets.short), boldShort: text(sets.boldShort),
        types: text(sets.types), boldTypes: text(sets.boldTypes),
    };
}

/** Gives a list its column of prefixes. */
export const prefixed = (titles: string[]) => (node: HTMLElement) => {
    const found = column(titles);
    node.toggleAttribute("data-kinds", !!found);
    const values = {
        "--kinds": found?.full, "--kinds-bold": found?.bold, "--short": found?.short, "--short-bold": found?.boldShort,
        "--types": found?.types, "--types-bold": found?.boldTypes,
    };
    for (const [name, value] of Object.entries(values)) {
        if (value) node.style.setProperty(name, value);
        else node.style.removeProperty(name);
    }
};
