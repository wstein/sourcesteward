// The Markdown of a description as data for the page to draw. Nothing of it becomes HTML.
export interface Span { t: "text" | "code" | "strong" | "em" | "a"; s: string; href?: string }
export type Block =
    | { t: "h"; level: number; c: Span[] }
    | { t: "p"; c: Span[] }
    | { t: "ul" | "ol"; items: { c: Span[]; depth: number }[]; start?: number }
    | { t: "code"; s: string }
    | { t: "quote"; c: Span[] }
    | { t: "hr" }
    | { t: "table"; head: Span[][]; rows: Span[][][] };

const INLINE = /`([^`]+)`|\*\*([^*]+)\*\*|__([^_]+)__|\*([^*\s][^*]*)\*|\[([^\]]+)\]\(([^()\s]*(?:\([^()]*\))?)\)|(https?:\/\/[^\s<>()]+)/g;

/** Only web addresses become links. */
const link = (text: string, href: string): Span =>
    /^https?:\/\//i.test(href) ? { t: "a", s: text, href } : { t: "text", s: text };

export function inline(text: string): Span[] {
    const out: Span[] = [];
    let at = 0;
    for (const found of text.matchAll(INLINE)) {
        if (found.index > at) out.push({ t: "text", s: text.slice(at, found.index) });
        const [all, code, strong, under, em, label, href, bare] = found;
        out.push(code !== undefined ? { t: "code", s: code }
            : strong ?? under ? { t: "strong", s: (strong ?? under)! }
                : em !== undefined ? { t: "em", s: em }
                    : label !== undefined ? link(label, href!) : link(bare!, bare!));
        at = found.index + all.length;
    }
    if (at < text.length) out.push({ t: "text", s: text.slice(at) });
    return out;
}

const ITEM = /^(\s*)([-*+]|\d+[.)])\s+(.*)$/;
const cells = (line: string) => line.trim().replace(/^\||\|$/g, "").split("|").map(cell => inline(cell.trim()));
const starts = (line: string) => /^(#{1,6}\s|```|>|\s*([-*+]|\d+[.)])\s|(-{3,}|\*{3,})\s*$)/.test(line);

export function markdown(text: string): Block[] {
    const lines = text.split("\n");
    const out: Block[] = [];
    for (let at = 0; at < lines.length;) {
        const line = lines[at];
        const heading = /^(#{1,6})\s+(.*)$/.exec(line);
        const item = ITEM.exec(line);
        if (!line.trim()) { at++; continue; }
        if (line.startsWith("```")) {
            const body: string[] = [];
            for (at++; at < lines.length && !lines[at].startsWith("```"); at++) body.push(lines[at]);
            at++;
            out.push({ t: "code", s: body.join("\n") });
        } else if (heading) {
            out.push({ t: "h", level: heading[1].length, c: inline(heading[2]) });
            at++;
        } else if (/^(-{3,}|\*{3,})\s*$/.test(line)) {
            out.push({ t: "hr" });
            at++;
        } else if (item) {
            const items: { c: Span[]; depth: number }[] = [];
            const ordered = /\d/.test(item[2]);
            for (let found; at < lines.length && (found = ITEM.exec(lines[at]) ?? /^(\s{2,})()(\S.*)$/.exec(lines[at])); at++) {
                if (found[2]) items.push({ c: inline(found[3]), depth: Math.min(3, Math.floor(found[1].length / 2)) });
                else items[items.length - 1].c.push({ t: "text", s: " " }, ...inline(found[3]));
            }
            out.push(ordered ? { t: "ol", items, start: parseInt(item[2], 10) } : { t: "ul", items });
        } else if (line.startsWith(">")) {
            const body: string[] = [];
            for (; at < lines.length && lines[at].startsWith(">"); at++) body.push(lines[at].replace(/^>\s?/, ""));
            out.push({ t: "quote", c: inline(body.join(" ")) });
        } else if (line.includes("|") && /^[\s|:-]*-[\s|:-]*$/.test(lines[at + 1] ?? "")) {
            const head = cells(line);
            const rows: Span[][][] = [];
            for (at += 2; at < lines.length && lines[at].includes("|"); at++) rows.push(cells(lines[at]));
            out.push({ t: "table", head, rows });
        } else {
            const body = [line];
            for (at++; at < lines.length && lines[at].trim() && !starts(lines[at]); at++) body.push(lines[at]);
            out.push({ t: "p", c: inline(body.join(" ")) });
        }
    }
    return out;
}
