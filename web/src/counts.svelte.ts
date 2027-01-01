// Files and lines of ended Tasks and of Records, asked for when their row comes into view. What they count never
// changes, so one answer lasts as long as the page.
import type { WebWork } from "./api.gen.ts";

/** What the overview counts of a Task and a Record tells of itself: files and lines. */
type Counted = Partial<WebWork> & Pick<WebWork, "files" | "added" | "removed">;

const AT_ONCE = 4;
let known = $state<Record<string, Counted>>({});
const asked = new Set<string>();
const waiting: (() => Promise<void>)[] = [];
let running = 0;

function next() {
    if (running >= AT_ONCE) return;
    const job = waiting.shift();
    if (!job) return;
    running++;
    job().finally(() => { running--; next(); });
}

export const counted = (key: string) => (known[key] ?? null) as WebWork | null;

function want(key: string, source: string) {
    if (asked.has(key)) return;
    asked.add(key);
    waiting.push(async () => {
        try {
            const answer = await fetch(source, { cache: "no-store" });
            if (!answer.ok) throw new Error(String(answer.status));
            known[key] = await answer.json();
        } catch {
            // Asked again when the row comes into view again.
            asked.delete(key);
        }
    });
    next();
}

/** An attachment for a row: asks once the row is in view. `null` for a row that needs no count. */
export const countWhenSeen = (row: { key: string; source: string } | null) => (node: Element) => {
    if (!row) return;
    const observer = new IntersectionObserver(entries => {
        if (entries.some(entry => entry.isIntersecting)) want(row.key, row.source);
    });
    observer.observe(node);
    return () => observer.disconnect();
};
