// Order, grouping and wording of what the server answered. No state is derived here.
import type { AgentTool, Overview, PushIdentity, TaskState, Unavailable, WebRepository, WebTask } from "./api.gen.ts";

export type Order = "state" | "age" | "repo" | "agent";
export const ORDERS: [Order, string][] = [["state", "State"], ["age", "Age"], ["repo", "Repo"], ["agent", "Agent"]];

/** The groups of open work in the order of the present viewer; those it does not have come after "In work". */
export const GROUPS = [
    ["main", "On main, not finished"], ["work", "In work"], ["elsewhere", "Elsewhere or interrupted"],
    ["planned", "Planned"], ["unreadable", "Not readable"],
] as const;
export type GroupKey = (typeof GROUPS)[number][0];
/** `hint` says what is to be done, where the label alone does not. */
export interface Shown { group: GroupKey; badge: string; label: string; tone: string; hint?: string }
const shown = (group: GroupKey, badge: string, label: string, tone: string): Shown => ({ group, badge, label, tone });

/** Words and colour of each state the server derives. Exhaustive: a new state does not build without its line here;
 * `null` is not active work. */
export const SHOWN: Record<TaskState, Shown | null> = {
    "on-stream": { ...shown("main", "Main", "On main, not finished", "neutral"),
        hint: "The Records are on main, but the Task is not finished: run stw task finish or go on working." },
    "not-started": shown("work", "Not started", "Not started · no Records of its own and a clean worktree", "draft"),
    unsaved: shown("work", "Unsav.", "Unsaved · Records not assigned yet", "neutral"),
    "in-work": shown("work", "Open", "Open · in work", "neutral"),
    finished: shown("work", "Finished", "Finished", "neutral"),
    "finished-stream-unknown": shown("work", "?", "Finished · Stream not fully read", "neutral"),
    unread: shown("work", "Reading\u2026", "Reading\u2026 \u00b7 the checkout is not read yet", "neutral"),
    planned: shown("planned", "Plan", "Planned · not started", "neutral"),
    elsewhere: shown("elsewhere", "Elsew.", "Elsewhere or interrupted · claimed, no checkout here", "waiting"),
    unreadable: shown("unreadable", "?", "Not readable", "neutral"),
    "finished-on-stream": null,
    landed: null,
    abandoned: null,
};

/** `placed`: the time a row of a stack stands at, which is not its own. */
export interface Entry { repo: WebRepository; task: WebTask; placed?: number | null }
export interface Group { key: string; title: string; entries: Entry[]; repo?: WebRepository }

/** A row is a Task in one served folder: clones of one repository share its ID and its Task IDs. */
export const rowKey = (entry: Entry) => entry.repo.key + "/" + entry.task.id;

/** Ended Tasks are not active work. */
export const open = (repo: WebRepository) => repo.tasks.filter(task => SHOWN[task.state] !== null
    // A Task finished without a Record has nothing that could still land.
    && !(task.state === "finished" && task.records === 0));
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

/** The colours of the present viewer: red from eight hours, work yellow from four; what waits to start or elsewhere
 * rests. */
export function tone(state: TaskState, since: number | null, now: number): string {
    if (since === null) return "unknown";
    const group = SHOWN[state]?.group;
    if (group !== "work" && group !== "main") return "calm";
    const minutes = (now - since * 1000) / 60000;
    return minutes >= 480 ? "red" : group === "work" && minutes >= 240 ? "warn" : "calm";
}

/** Ages that read the same are equal; the unknown one comes last. */
function shownAge(since: number | null, now: number): number {
    if (since === null) return Infinity;
    const seconds = Math.max(0, Math.floor(now / 1000 - since));
    const unit = seconds < 3600 ? 60 : seconds < 86400 ? 3600 : 86400;
    return seconds - seconds % unit;
}

type Compare = (a: Entry, b: Entry) => number;
const rank = (state: TaskState) => GROUPS.findIndex(([name]) => name === SHOWN[state]?.group);
/** The groups of the order by agent in the order of the present viewer: who holds the claim now. */
const AGENTS = ["Claude", "Codex", "Human", "Other agent", "Nobody"] as const;
export function holderKind(task: WebTask): (typeof AGENTS)[number] {
    const person = task.holder ?? task.finished_by;
    if (person === null) return "Nobody";
    if (person === "human") return "Human";
    return task.tool === "claude" ? "Claude" : task.tool === "codex" ? "Codex" : "Other agent";
}
const agent = (entry: Entry) => AGENTS.indexOf(holderKind(entry.task));
function keys(now: number): Record<Order, Compare> {
    return {
        repo: (a, b) => a.repo.name.localeCompare(b.repo.name, "en"),
        state: (a, b) => rank(a.task.state) - rank(b.task.state),
        age: (a, b) => {
            const x = shownAge(a.task.since, now), y = shownAge(b.task.since, now);
            return x === y ? 0 : x < y ? -1 : 1;
        },
        agent: (a, b) => agent(a) - agent(b),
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

/** The groups of the active work; a starred Task comes first inside its group, which changes no group and no order
 *  of the groups. */
export function groups(list: Entry[], order: Order, now: number, starred: (task: string) => boolean = () => false): Group[] {
    const first = (found: Group[]) => found.map(group => ({
        ...group, entries: [...group.entries].sort((a, b) => Number(starred(b.task.id)) - Number(starred(a.task.id))),
    }));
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
    if (order === "age") return first(by(() => "age", () => "Time in state"));
    if (order === "agent") return first(by(e => holderKind(e.task), e => holderKind(e.task)));
    if (order === "repo") return first(by(e => e.repo.key, e => e.repo.name).map(group => ({ ...group, repo: group.entries[0].repo })));
    return first(by(e => SHOWN[e.task.state]!.group, e => GROUPS[rank(e.task.state)][1]));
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

/** A number as the card says it: unread, unknown, or short from a thousand on. */
export function number(value: number | null | undefined): string {
    if (value === undefined) return "\u2026";
    if (value === null) return "?";
    return value < 1000 ? String(value) : (value < 9950 ? (value / 1000).toFixed(1) : Math.round(value / 1000)) + "k";
}
const plural = (n: number, word: string) => n + " " + word + (n === 1 ? "" : "s");

/** Whether only the Records could be read: without a checkout here the rest is unknown. */
export const partial = (work: WebTask["work"]) => work !== null && work.unsaved === null && work.files !== null;

/** Records, files and lines in words, in that order; `records` is absent for a planned Task, which has none. */
export function numbers(task: WebTask): [string, string, string] {
    const work = task.work;
    const records = task.records ?? (task.state === "planned" ? 0 : null);
    const unread = work ? "unknown" : "not read yet";
    const commits = records === null ? "Records unknown"
        : partial(work) ? plural(records, "Record") + ", others unknown"
            : plural(records, "Record") + (work?.unassigned ? ", " + work.unassigned + " not assigned yet" : "");
    const files = partial(work) ? plural(work!.files!, "file") + " in the Records, uncommitted unknown"
        : work?.files == null || work.unsaved == null ? "files " + unread
        : work.unsaved ? plural(work.files, "committed file") + ", " + work.unsaved + " uncommitted"
            : plural(work.files, "file");
    const lines = work?.added == null || work.removed == null ? "lines " + unread
        : work.added + " lines added, " + work.removed + " removed"
            + (partial(work) ? " in the Records, the rest unknown" : "");
    return [commits, files, lines];
}

/** Why a push has no command; empty for the own identity. */
export const IDENTITY: Record<PushIdentity, string> = {
    same: "", author: "Other author", committer: "Other committer", both: "Other author and committer",
    unknown: "Check Git identity",
};

export const TOOLS: Record<AgentTool, string> = {
    claude: "Claude Code", codex: "Codex", grok: "Grok", agy: "AGY (Antigravity)",
};

/** Starred Tasks, at most as many as in the present viewer. */
export const FOCUS_LIMIT = 20;
export function toggled(marked: string[], id: string): string[] {
    if (marked.includes(id)) return marked.filter(other => other !== id);
    return marked.length < FOCUS_LIMIT ? [...marked, id] : marked;
}

const WORDS: Partial<Record<Unavailable, string>> = {
    votes: "review votes", findings: "review findings", "review-states": "review states",
    "needs-owner": "what is your turn besides pushes", postponed: "postponed Tasks", "work-item": "the work item",
    "stale-claim": "stale claims", author: "the author's name",
};
/** What the server names as not available, in words; a name without own words stands as it is. */
export const unavailable = (ids: Unavailable[]) => ids.map(id => WORDS[id] ?? id).join(", ");

/** The light of a repository line. */
export function repoTone(repo: WebRepository): "bad" | "local" | "pending" | "clean" {
    const tracked = repo.ahead !== null && repo.behind !== null;
    if (repo.problem || !repo.branch || (repo.upstream !== null && !tracked)) return "bad";
    if (tracked && repo.ahead! > 0 && repo.behind! > 0) return "bad";
    if (repo.upstream === null) return "local";
    return repo.ahead || repo.behind || repo.files ? "pending" : "clean";
}

/** Author and holder in words, as the tooltip of their signs says it. */
export function people(task: WebTask): string {
    if (task.finished_by) return "Finished by: " + task.finished_by;
    return "Author: " + (task.author ? TOOLS[task.author] : "unknown") + ". " + (task.holder
        ? "Working on it now: " + task.holder + (task.tool ? " (" + TOOLS[task.tool] + ")" : "") : "Nobody has it now");
}
