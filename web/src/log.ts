// The Task log: which group a Task stands in, which day, and what the filter keeps. No state is derived here.
import type { Overview, TaskState, WebEnds, WebTask } from "./api.gen.ts";
import { SHOWN, type Entry } from "./model.ts";

export const LOG_STATES = [["open", "Open"], ["on-stream", "On Stream"], ["finished", "Finished"], ["landed", "Landed"], ["abandoned", "Abandoned"]] as const;
export type LogState = (typeof LOG_STATES)[number][0];
/** `since` and `until` are days as `date` writes them, or empty. */
export interface Filter { q: string; state: LogState | ""; since: string; until: string }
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

function matches(task: WebTask, filter: Filter): boolean {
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

export interface Group { key: LogGroup; title: string; entries: Entry[] }

/** The groups that have a row, each newest first; rows without a time last, then by ID. */
export function log(overview: Overview, filter: Filter): Group[] {
    const found = overview.repositories
        .flatMap(repo => repo.tasks.map(task => ({ repo, task })))
        .filter(entry => matches(entry.task, filter))
        .sort((a, b) => (dayTime(b.task) ?? -1) - (dayTime(a.task) ?? -1) || a.task.id.localeCompare(b.task.id, "en"));
    return (Object.keys(GROUP_TITLES) as LogGroup[])
        .map(key => ({ key, title: GROUP_TITLES[key], entries: found.filter(e => groupOf(e.task) === key) }))
        .filter(group => group.entries.length);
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
