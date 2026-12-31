// Order, grouping and wording of what the server answered. No state is derived here.
import type { Overview, TaskState, Unavailable, WebRepository, WebTask } from "./api.gen.ts";

export type Order = "state" | "age" | "repo" | "agent";
export const ORDERS: [Order, string][] = [["state", "State"], ["age", "Age"], ["repo", "Repo"], ["agent", "Agent"]];

/** The groups of open work, in this order: group title and the short word of the badge. */
export const STATES: [TaskState, string, string, string][] = [
    ["active", "In work", "Work", "draft"],
    ["elsewhere", "Elsewhere or interrupted", "Elsew.", "waiting"],
    ["created", "Planned", "Plan", "neutral"],
    ["unknown", "Not readable", "?", "blocked"],
];

export interface Entry { repo: WebRepository; task: WebTask }
export interface Group { key: string; title: string; entries: Entry[]; repo?: WebRepository }

/** A row is a Task in one served folder: clones of one repository share its ID and its Task IDs. */
export const rowKey = (entry: Entry) => entry.repo.key + "/" + entry.task.id;

/** Ended Tasks are not active work. */
export const open = (repo: WebRepository) => repo.tasks.filter(task => STATES.some(([state]) => state === task.state));
export const entries = (overview: Overview): Entry[] =>
    overview.repositories.flatMap(repo => open(repo).map(task => ({ repo, task })));

export function span(milliseconds: number): string {
    const seconds = Math.max(0, Math.floor(milliseconds / 1000));
    return seconds < 3600 ? Math.floor(seconds / 60) + "m"
        : seconds < 86400 ? Math.floor(seconds / 3600) + "h" : Math.floor(seconds / 86400) + "d";
}
/** `since` in Unix seconds, `now` in milliseconds; empty without a known time. */
export const age = (since: number | null, now: number) => since === null ? "" : span(now - since * 1000);

/** Twelve bars of five minutes on fixed clock marks, oldest first; ten or more events fill a bar.
 * `events` in Unix seconds, `now` in milliseconds; what lies after `now` is not counted. */
export function activity(events: number[], now: number): { count: number; height: number }[] {
    const counts = Array<number>(12).fill(0);
    const current = Math.floor(now / 300000);
    for (const at of events) {
        const index = 11 - (current - Math.floor(at / 300));
        if (at * 1000 <= now && index >= 0 && index < 12) counts[index]++;
    }
    return counts.map(count => ({ count, height: count ? Math.max(2, Math.round(12 * Math.min(count, 10) / 10)) : 1 }));
}

/** The colours of the present viewer: red from eight hours, work yellow from four; planned work rests. */
export function tone(state: TaskState, since: number | null, now: number): string {
    if (since === null) return "unknown";
    if (state !== "active") return "calm";
    const minutes = (now - since * 1000) / 60000;
    return minutes >= 480 ? "red" : minutes >= 240 ? "warn" : "calm";
}

/** Ages that read the same are equal; the unknown one comes last. */
function shownAge(since: number | null, now: number): number {
    if (since === null) return Infinity;
    const seconds = Math.max(0, Math.floor(now / 1000 - since));
    const unit = seconds < 3600 ? 60 : seconds < 86400 ? 3600 : 86400;
    return seconds - seconds % unit;
}

type Compare = (a: Entry, b: Entry) => number;
const rank = (state: TaskState) => STATES.findIndex(([name]) => name === state);
const holder = (entry: Entry) => entry.task.holder ?? "";
function keys(now: number): Record<Order, Compare> {
    return {
        repo: (a, b) => a.repo.name.localeCompare(b.repo.name, "en"),
        state: (a, b) => rank(a.task.state) - rank(b.task.state),
        age: (a, b) => {
            const x = shownAge(a.task.since, now), y = shownAge(b.task.since, now);
            return x === y ? 0 : x < y ? -1 : 1;
        },
        // Nobody last.
        agent: (a, b) => Number(!holder(a)) - Number(!holder(b)) || holder(a).localeCompare(holder(b), "en"),
    };
}

/** The chosen key first, then the others; the ID last, so a row keeps its place between two reads. */
export function sorted(list: Entry[], order: Order, now: number): Entry[] {
    const rest: Order[] = order === "agent" ? ["age", "repo", "state"] : ["repo", "state", "age"];
    const by = keys(now);
    const used = [order, ...rest.filter(key => key !== order)].map(key => by[key]);
    return [...list].sort((a, b) =>
        used.reduce((found, key) => found || key(a, b), 0) || a.task.id.localeCompare(b.task.id, "en"));
}

export function groups(list: Entry[], order: Order, now: number): Group[] {
    const all = sorted(list, order, now);
    const by = (key: (entry: Entry) => string, title: (entry: Entry) => string) => {
        const found = new Map<string, Group>();
        for (const entry of all) {
            const id = key(entry);
            if (!found.has(id)) found.set(id, { key: id, title: title(entry), entries: [] });
            found.get(id)!.entries.push(entry);
        }
        return [...found.values()];
    };
    if (order === "age") return by(() => "age", () => "Time in state");
    if (order === "agent") return by(holder, entry => holder(entry) || "Nobody");
    if (order === "repo") return by(e => e.repo.key, e => e.repo.name).map(group => ({ ...group, repo: group.entries[0].repo }));
    return by(e => e.task.state, e => STATES[rank(e.task.state)][1]);
}

const HUES = [0, 24, 42, 68, 110, 150, 178, 200, 222, 258, 290, 325];
const LIGHTNESS = [51, 41, 34, 29, 32, 32, 31, 39, 53, 59, 50, 49];
/** The colour a key has everywhere, as in the present viewer. */
export function series(key: string): { hue: number; lightness: number } {
    let hash = 2166136261;
    for (const letter of key) hash = Math.imul(hash ^ letter.codePointAt(0)!, 16777619) >>> 0;
    hash = Math.imul(hash ^ (hash >>> 16), 0x85ebca6b) >>> 0;
    hash = Math.imul(hash ^ (hash >>> 13), 0xc2b2ae35) >>> 0;
    const slot = ((hash ^ (hash >>> 16)) >>> 0) % HUES.length;
    return { hue: HUES[slot], lightness: LIGHTNESS[slot] };
}

const WORDS: Partial<Record<Unavailable, string>> = { "files-and-lines": "files and lines per Task", focus: "the focus star" };
/** What the server names as not available, in words; a name without own words stands as it is. */
export const unavailable = (ids: Unavailable[]) => ids.map(id => WORDS[id] ?? id).join(", ");

const TOOLS: [string, string, RegExp][] = [
    ["claude", "Claude Code", /^(claude|opus|sonnet|haiku|fable)\b/i], ["codex", "Codex", /^(codex|gpt)\b/i],
    ["grok", "Grok", /^grok\b/i], ["agy", "AGY (Antigravity)", /^(agy|gemini)\b/i],
];
/** The sign an agent's name stands for, as in the present viewer; unknown names have none. */
export const toolOf = (name: string) => TOOLS.find(([, , names]) => names.test(name));

/** The light of a repository line. */
export function repoTone(repo: WebRepository): "bad" | "local" | "pending" | "clean" {
    const tracked = repo.ahead !== null && repo.behind !== null;
    if (repo.problem || !repo.branch || (repo.upstream !== null && !tracked)) return "bad";
    if (tracked && repo.ahead! > 0 && repo.behind! > 0) return "bad";
    if (repo.upstream === null) return "local";
    return repo.ahead || repo.behind || repo.files ? "pending" : "clean";
}
