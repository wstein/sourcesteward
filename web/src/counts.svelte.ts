// Files and lines of ended Tasks, asked for when their row comes into view. Their Records never change, so one
// answer lasts as long as the page.
import type { WebWork } from "./api.gen.ts";
import { address } from "./route.ts";

const AT_ONCE = 4;
let known = $state<Record<string, WebWork>>({});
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

export const counted = (key: string): WebWork | null => known[key] ?? null;

function want(key: string, route: { repo: string; task: string }) {
    if (asked.has(key)) return;
    asked.add(key);
    waiting.push(async () => {
        try {
            const answer = await fetch(address(route) + "/numbers", { cache: "no-store" });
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
export const countWhenSeen = (row: { key: string; repo: string; task: string } | null) => (node: Element) => {
    if (!row) return;
    const observer = new IntersectionObserver(entries => {
        if (entries.some(entry => entry.isIntersecting)) want(row.key, row);
    });
    observer.observe(node);
    return () => observer.disconnect();
};
