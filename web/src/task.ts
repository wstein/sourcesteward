// What the page of one Task says, in words and pieces.
import type { FileKind, FileStatus, WebFile, WebLine, WebTaskPage } from "./api.gen.ts";

export const STATUS: Record<FileStatus, string> = {
    added: "Added", modified: "Modified", deleted: "Deleted", renamed: "Renamed",
};

/** Why a file shows no lines; empty for one that does. */
export const NOTICE: Record<FileKind, string> = {
    text: "", binary: "Binary file.", large: "Larger than 1 MiB: not shown.", submodule: "Submodule.",
    secret: "Content not shown (sensitive path)", filtered: "Not compared: the file is stored through a filter program.",
    unread: "Not read in time.",
};

/** The figure at the end of a file row. */
export function figure(file: WebFile): string {
    const mode = file.mode ? " · mode " + file.mode : "";
    if (file.kind === "secret") return NOTICE.secret;
    if (file.kind !== "text") return (file.kind === "filtered" ? "not compared" : file.kind) + mode;
    return "+" + (file.added ?? "?") + " −" + (file.removed ?? "?") + mode;
}

/** Files that the checkout holds and no commit, `untracked` ones named so. */
export const mark = (file: WebFile) => file.untracked ? "untracked" : file.unsaved ? "not committed" : "";

export const PORTION = 500;
export const portion = (shown: number, total: number) => Math.min(total, shown + PORTION);

/** What a Task without the usual content says of itself; empty otherwise. */
export function note(page: WebTaskPage): string {
    if (page.task.state === "finished-stream-unknown") return "Finished. Whether its Records are on the Stream is unknown.";
    if (page.task.finished_by) return "Finished. The Records are shown.";
    switch (page.task.state) {
        case "finished": case "finished-on-stream": return "Finished. The Records are shown.";
        case "planned": return "Planned: not started, so it has no Records and no files yet.";
        case "unreadable": return "This Task cannot be read by this version. Nothing is known about its content.";
        case "elsewhere": return "Claimed, with no checkout here: only what the Records hold is shown; work that is not "
            + "committed, and Records not assigned yet, are unknown.";
        case "landed": return "Landed. " + (page.checkout ? "" : "Its checkout is gone: the Records are shown.");
        case "abandoned": return "Abandoned.";
        default: return page.checkout || !page.records ? ""
            : "No checkout here: only what the Records hold is shown.";
    }
}

/** The local day and minute, as the page writes them everywhere. */
export function stamp(seconds: number): string {
    const at = new Date(seconds * 1000), two = (value: number) => String(value).padStart(2, "0");
    return at.getFullYear() + "-" + two(at.getMonth() + 1) + "-" + two(at.getDate()) + " " + two(at.getHours()) + ":" + two(at.getMinutes());
}

export const when = (seconds: number | null) => seconds === null ? "unknown" : new Date(seconds * 1000).toLocaleString();

const list = (value: unknown) => value === null || Array.isArray(value);

/** Whether an answer has the shape this page can show: an open page may be older than the server. */
export function usable(answer: unknown, task: string): answer is WebTaskPage {
    const page = answer as Partial<WebTaskPage> | null;
    return page?.api === "v1" && page.task?.id === task && list(page.records) && list(page.unassigned)
        && Array.isArray(page.branches) && (page.files === null || Array.isArray(page.files?.files));
}

/** How long ago, as the present viewer says it. */
export function ago(seconds: number, now: number): string {
    const span = Math.max(0, Math.floor(now / 1000 - seconds));
    return span < 3600 ? Math.floor(span / 60) + " min" : span < 86400 ? Math.floor(span / 3600) + " h" : Math.floor(span / 86400) + " d";
}

const two = (n: number) => String(n).padStart(2, "0");
export const clock = (seconds: number) => {
    const at = new Date(seconds * 1000);
    return two(at.getHours()) + ":" + two(at.getMinutes());
};
/** The day of a time, here. */
export const day = (seconds: number) => {
    const at = new Date(seconds * 1000);
    return at.getFullYear() + "-" + two(at.getMonth() + 1) + "-" + two(at.getDate());
};
export const dayTitle = (found: string) => found + " · "
    + new Date(found + "T00:00:00Z").toLocaleDateString("en", { weekday: "long", timeZone: "UTC" });

export interface Words { head: string; word: string; tail: string }
export type Row = WebLine & { words?: Words };
export interface Pair { single?: Row; left?: Row | null; right?: Row | null }

/** The part of two lines that differs: what is left after the common start and end. */
function words(before: string, after: string): [Words, Words] | null {
    const [x, y] = [Array.from(before), Array.from(after)];
    if (x.length > 400 || y.length > 400) return null;
    let head = 0;
    while (head < x.length && head < y.length && x[head] === y[head]) head++;
    let tail = 0;
    while (tail < x.length - head && tail < y.length - head && x[x.length - 1 - tail] === y[y.length - 1 - tail]) tail++;
    const cut = (letters: string[]) => ({
        head: letters.slice(0, head).join(""), word: letters.slice(head, letters.length - tail).join(""),
        tail: letters.slice(letters.length - tail).join(""),
    });
    return [cut(x), cut(y)];
}

/** Removed lines and the added ones right after them belong together: side by side they share a row. */
export function pairs(lines: WebLine[]): Pair[] {
    const out: Pair[] = [];
    for (let at = 0; at < lines.length;) {
        if (lines[at].kind !== "removed" && lines[at].kind !== "added") {
            out.push({ single: lines[at] });
            at++;
            continue;
        }
        const removed: WebLine[] = [], added: WebLine[] = [];
        // A note belongs to the line before it, and so to its side.
        const take = (kind: "removed" | "added", into: WebLine[]) => {
            while (at < lines.length && lines[at].kind === kind) {
                into.push(lines[at++]);
                while (at < lines.length && lines[at].kind === "note") into.push(lines[at++]);
            }
        };
        take("removed", removed);
        take("added", added);
        for (let n = 0; n < Math.max(removed.length, added.length); n++) {
            const left: Row | null = removed[n] ? { ...removed[n] } : null;
            const right: Row | null = added[n] ? { ...added[n] } : null;
            const found = left && right && left.kind !== "note" && right.kind !== "note" ? words(left.text, right.text) : null;
            if (found) { left!.words = found[0]; right!.words = found[1]; }
            out.push({ left, right });
        }
    }
    return out;
}

/** The rows of the unified view, in the order of the diff. */
export function unified(found: Pair[]): Row[] {
    const out: Row[] = [];
    let removed: Row[] = [], added: Row[] = [];
    const flush = () => { out.push(...removed, ...added); removed = []; added = []; };
    for (const { single, left, right } of found) {
        if (single) { flush(); out.push(single); continue; }
        if (left) removed.push(left);
        if (right) added.push(right);
    }
    flush();
    return out;
}
