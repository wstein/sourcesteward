// The Task log: which group a Task stands in, which day, and what the filter keeps. No state is derived here.
import type { Overview, TaskState, WebEnds, WebTask } from "./api.gen.ts";
import type { RailRow } from "./graph.ts";
import { SHOWN, rowKey, type Entry } from "./model.ts";

export const LOG_STATES = [["open", "Open"], ["on-stream", "On Stream"], ["finished", "Finished"], ["landed", "Landed"], ["abandoned", "Abandoned"]] as const;
export type LogState = (typeof LOG_STATES)[number][0];
/** `since` and `until` are days as `date` writes them, or empty. */
export interface Filter { q: string; state: LogState | ""; since: string; until: string; starred?: boolean }
export const NO_FILTER: Filter = { q: "", state: "", since: "", until: "" };

export type LogGroup = "open" | "history" | "abandoned";
const GROUP_TITLES: Record<LogGroup, string> = { open: "Open", history: "History", abandoned: "Abandoned" };

/** `silent`: History holds only work on the Stream, so its row does not say so; the tooltip of the title does. */
interface Logged { group: LogGroup; state: LogState; also?: LogState; badge: string; label: string; tone: string; hint?: string; silent?: true }
const active = (state: TaskState, filter: LogState = "open"): Logged => {
    const { badge, label, tone, hint } = SHOWN[state]!;
    return { group: "open", state: filter, badge, label, tone, hint };
};

/** Exhaustive: a new state does not build without its line here. */
export const LOGGED: Record<TaskState, Logged> = {
    "on-stream": active("on-stream", "on-stream"),
    "not-started": active("not-started"),
    unsaved: active("unsaved"),
    "in-work": active("in-work"),
    unread: active("unread"),
    planned: active("planned"),
    elsewhere: active("elsewhere"),
    unreadable: active("unreadable"),
    "finished-stream-unknown": active("finished-stream-unknown"),
    finished: { group: "history", state: "finished", badge: "Finished", label: "Finished", tone: "neutral" },
    "finished-on-stream": { group: "history", state: "on-stream", also: "finished", badge: "On Stream", label: "Finished, on Stream", tone: "neutral", silent: true },
    landed: { group: "history", state: "landed", badge: "Landed", label: "Landed", tone: "ready", silent: true },
    abandoned: { group: "abandoned", state: "abandoned", badge: "Abandoned", label: "Abandoned", tone: "neutral" },
};

/** A finished Task with work that is not on the Stream yet is still open. One without a Record has nothing that
 *  could land and stands in History. */
export const groupOf = (task: WebTask): LogGroup =>
    task.state === "finished" && task.records !== 0 ? "open" : LOGGED[task.state].group;
const COPIED = "Its Records are on the Stream as copies with other IDs.";
/** The tooltip of the youngest Record of a row: a row of History says nowhere else to the eye that it is a copy. */
export const recordHint = (task: WebTask) => "Youngest Record " + task.record + (task.copied ? "\n" + COPIED : "");

/** What the page of a Task says of one that has ended, and no active state names. */
export const outcome = (task: WebTask) => (task.state === "landed" ? "Landed"
    : task.state === "finished-on-stream" ? "Finished, on Stream " + task.stream : LOGGED[task.state].label)
    + (task.copied ? " as copies" : "");

/** The state in words for the page of a Task. The copies are those on the Stream, so they are named with it. */
export function stateWords(task: WebTask): string {
    const shown = SHOWN[task.state];
    if (!shown) return outcome(task);
    return task.copied ? shown.label.replace("On main", "On main as copies") : shown.label;
}

export const ended = (task: WebTask) => groupOf(task) !== "open";
/** The overview does not count these: the page asks for each when its row comes into view. */
export const onDemand = (task: WebTask) => task.state === "landed" || task.state === "abandoned";

/** A Task with when it ended, which the server tells the Tasks page apart from the overview. */
export type LogTask = WebTask & { ended_at?: number | null };

export function withEnds(overview: Overview, ends: WebEnds["ends"]): Overview {
    const at = new Map(ends.map(end => [end.repository + "/" + end.task, end.at]));
    return {
        ...overview,
        repositories: overview.repositories.map(repo => ({
            ...repo,
            tasks: repo.tasks.map(task => ({ ...task, ended_at: at.get(repo.key + "/" + task.id) })),
        })),
    };
}

/** Unix seconds of the day a row stands under; `null` where the server knows none. */
export const dayTime = (task: LogTask): number | null =>
    (ended(task) ? task.ended_at : null) ?? task.record_at ?? task.created_at;

function matches(task: WebTask, filter: Filter, starred: (task: string) => boolean): boolean {
    if (filter.starred && !starred(task.id)) return false;
    const { state, also } = LOGGED[task.state];
    // "Open" is what stands under the heading Open; the other states name rows of their own.
    if (filter.state === "open" ? groupOf(task) !== "open"
        : filter.state && state !== filter.state && also !== filter.state) return false;
    if (filter.since || filter.until) {
        const at = dayTime(task);
        if (at === null || (filter.since && date(at) < filter.since) || (filter.until && date(at) > filter.until))
            return false;
    }
    const q = filter.q.trim().toLowerCase();
    return !q || [task.title, task.id, task.holder, task.finished_by].some(text => text?.toLowerCase().includes(q))
        || !!task.record?.startsWith(q);
}

/** The time whose day heads a row: that of its stack where it stands in one, else its own. */
export const placedAt = (entry: Entry): number | null => entry.placed === undefined ? dayTime(entry.task) : entry.placed;

export interface Group { key: LogGroup; title: string; entries: Entry[] }

/** The groups that have a row, each newest first; rows without a time last, then by ID. */
export function log(overview: Overview, filter: Filter, starred: (task: string) => boolean = () => false): Group[] {
    const found = overview.repositories
        .flatMap(repo => repo.tasks.map(task => ({ repo, task })))
        .filter(entry => matches(entry.task, filter, starred))
        .sort((a, b) => (dayTime(b.task) ?? -1) - (dayTime(a.task) ?? -1) || a.task.id.localeCompare(b.task.id, "en"));
    return (Object.keys(GROUP_TITLES) as LogGroup[])
        .map(key => {
            const entries = found.filter(e => groupOf(e.task) === key);
            return { key, title: GROUP_TITLES[key], entries: key === "open" ? stacked(entries) : entries };
        })
        .filter(group => group.entries.length);
}

/** The Tasks of a stack stand together, each above the one it stands on, at the place of the youngest of them.
 * `entries` are the open ones, the youngest first. */
function stacked(entries: Entry[]): Entry[] {
    const listed = new Map(entries.map(entry => [rowKey(entry), entry]));
    const above = new Map<Entry, Entry[]>();
    const roots = entries.filter(entry => {
        const below = entry.task.base?.task;
        const under = below ? listed.get(entry.repo.key + "/" + below) : undefined;
        if (under) above.set(under, [...above.get(under) ?? [], entry]);
        return !under;
    });
    const youngest = (entry: Entry): number =>
        Math.max(dayTime(entry.task) ?? -1, ...(above.get(entry) ?? []).map(youngest));
    const byAge = (some: Entry[]) => [...some].sort((a, b) => youngest(b) - youngest(a));
    const order = (entry: Entry): Entry[] => [...byAge(above.get(entry) ?? []).flatMap(order), entry];
    return byAge(roots).flatMap(root => {
        const stack = order(root), at = youngest(root);
        // A stack stands under one day.
        return stack.length > 1 ? stack.map(entry => ({ ...entry, placed: at < 0 ? null : at })) : stack;
    });
}

/** The row whose line is stressed: the one under the pointer, else the one the keyboard is in, else the tapped one. */
export const stressed = (hovered: string | null, focused: string | null, picked: string | null) => hovered ?? focused ?? picked;

/** The key, where the list holds its row: what the list and Active Work tell each other. */
export const listedRow = (listed: Entry[], key: string | null) => listed.some(entry => rowKey(entry) === key) ? key : null;

/** Whether a focus came from the keyboard. A click leaves the focus on its button, which says nothing of a row. */
export const byKeyboard = (target: EventTarget | null) => !!(target as Element | null)?.matches(":focus-visible");

/** What the row of a Task is in the railroad; `repo` is the place of its repository. */
export function railRow(entry: Entry, repo: number): RailRow {
    const { task } = entry;
    const row: RailRow = { key: rowKey(entry), repo, node: "none", tip: false };
    const group = groupOf(task);
    if (task.state === "abandoned") return { ...row, node: "abandoned" };
    // The sign tells where the work is: on the Stream also while the Task is open.
    if (task.state === "landed" || task.state === "finished-on-stream" || task.state === "on-stream")
        return { ...row, node: "stream" };
    // Without a base there is no line to draw; a planned Task is still a sign of its own.
    if (group !== "open" || !task.base) return task.state === "planned" ? { ...row, node: "planned" } : row;
    const under = task.base.task;
    return {
        ...row,
        node: !under && task.base.on_stream === null ? "unknown" : "task",
        tip: (task.records ?? 0) > 0,
        on: under ? entry.repo.key + "/" + under : null,
    };
}

export const rows = (groups: Group[]) => groups.reduce((sum, group) => sum + group.entries.length, 0);

const WEEKDAYS = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
const two = (n: number) => String(n).padStart(2, "0");
/** "2026-12-31 · Thursday" and "19:05" in the time of this machine. */
export function date(seconds: number): string {
    const at = new Date(seconds * 1000);
    return at.getFullYear() + "-" + two(at.getMonth() + 1) + "-" + two(at.getDate());
}
export const day = (seconds: number | null): string =>
    seconds === null ? "Time unknown" : date(seconds) + " · " + WEEKDAYS[new Date(seconds * 1000).getDay()];
export function clock(seconds: number | null): string {
    if (seconds === null) return "–";
    const at = new Date(seconds * 1000);
    return two(at.getHours()) + ":" + two(at.getMinutes());
}
