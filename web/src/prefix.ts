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

// Every cell of a column lays out what it holds, and a list has hundreds of different scopes; the column of whole
// prefixes is capped, so the widest few set its width as well as all of them do.
const WIDEST = 12;
const widest = (set: Set<string>, width: (text: string) => number) => set.size <= WIDEST ? set
    : new Set([...set].map(text => [text, width(text)] as const).sort((a, b) => b[1] - a[1]).slice(0, WIDEST).map(([text]) => text));

/** What the column of a list has to hold, each as a CSS string with one prefix in a line; those that mark a break
 *  apart, since they are drawn bold. Tasks and Records hold the types without punctuation, but with the mark of a
 *  break, or every whole prefix. The other lists hold the whole prefixes, the least each needs with its type whole and
 *  its scope cut, and for a narrow list the types; there a prefix far longer than the others does not widen the
 *  column and is cut. Null where no title has a prefix. */
export function column(titles: Iterable<string>, width: (text: string) => number = text => text.length) {
    const sets = {
        full: new Set<string>(), bold: new Set<string>(), short: new Set<string>(), boldShort: new Set<string>(),
        types: new Set<string>(), boldTypes: new Set<string>(), bare: new Set<string>(), boldBare: new Set<string>(),
        whole: new Set<string>(), boldWhole: new Set<string>(),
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
        (found.breaking ? sets.boldBare : sets.bare).add(found.type + (found.breaking ? "!" : ""));
        (found.breaking ? sets.boldWhole : sets.whole).add(found.prefix);
    }
    if (!all.length) return null;
    // Sorted, so that the same prefixes give the same string and nothing is set again.
    const text = (set: Set<string>) => '"' + [...set].sort().map(line => line.replace(/[\\"]/g, "\\$&")).join("\\a ") + '"';
    return {
        full: text(sets.full), bold: text(sets.bold), short: text(sets.short), boldShort: text(sets.boldShort),
        types: text(sets.types), boldTypes: text(sets.boldTypes), bare: text(sets.bare), boldBare: text(sets.boldBare),
        whole: text(widest(sets.whole, width)), boldWhole: text(widest(sets.boldWhole, width)),
    };
}

/** How wide a text is in the italics the prefixes of `node` are drawn in: which of two is wider is the same at every
 *  size. */
function italics(node: HTMLElement) {
    const context = document.createElement("canvas").getContext("2d");
    if (!context) return undefined;
    context.font = "italic 16px " + getComputedStyle(node).fontFamily;
    return (text: string) => context.measureText(text).width;
}

/** Gives a list its column of prefixes. */
export const prefixed = (titles: string[]) => (node: HTMLElement) => {
    const found = column(titles, italics(node));
    node.toggleAttribute("data-kinds", !!found);
    const values = {
        "--kinds": found?.full, "--kinds-bold": found?.bold, "--short": found?.short, "--short-bold": found?.boldShort,
        "--types": found?.types, "--types-bold": found?.boldTypes, "--bare": found?.bare, "--bare-bold": found?.boldBare,
        "--whole": found?.whole, "--whole-bold": found?.boldWhole,
    };
    for (const [name, value] of Object.entries(values)) {
        if (value) node.style.setProperty(name, value);
        else node.style.removeProperty(name);
    }
};

/** Whether a drawn prefix takes more than one line, which sets it around the line of the title, and more than two,
 *  which asks for room above and below it. */
export const isWrapped = (height: number, line: number) => height > 1.5 * line;
export const isTall = (height: number, line: number) => height > 2.5 * line;

/** Marks a drawn prefix that does, as the list gets narrower or wider. Its first piece is as high as one line; the
 *  line height of the page has no number to go by. */
export function measured(node: HTMLElement) {
    const observer = new ResizeObserver(() => {
        const line = (node.firstElementChild as HTMLElement).offsetHeight;
        node.toggleAttribute("data-wrapped", isWrapped(node.offsetHeight, line));
        node.toggleAttribute("data-tall", isTall(node.offsetHeight, line));
    });
    observer.observe(node);
    return () => observer.disconnect();
}
