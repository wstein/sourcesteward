import { LOG_STATES, type Filter } from "./log.ts";

// The address of the page: the Task log and its filter, or which Task is open, on which tab, and which of its commits. Reload, back and a link work.
export type Tab = "records" | "files";
export interface Route { repo: string; task: string; tab: Tab; commit: string | null; split?: boolean }

const KEY = /^[0-9A-Za-z-]+$/;
const DAY = /^\d{4}-\d{2}-\d{2}$/;
const COMMIT = /^[0-9a-f]{40}([0-9a-f]{24})?$/;

/** `null` for the overview alone, and for an address that names nothing this page could ask for. */
export function parse(hash: string): Route | null {
    const found = new URLSearchParams(hash.replace(/^#/, ""));
    const [repo, task, ...rest] = (found.get("task") ?? "").split("/");
    if (!KEY.test(repo ?? "") || !KEY.test(task ?? "") || rest.length) return null;
    const commit = found.get("record");
    return {
        repo, task, tab: found.get("tab") === "files" ? "files" : "records",
        commit: commit !== null && COMMIT.test(commit) ? commit : null,
        ...(found.get("split") === "1" ? { split: true } : {}),
    };
}

export function format(route: Route): string {
    return "#task=" + route.repo + "/" + route.task + (route.tab === "files" ? "&tab=files" : "")
        + (route.commit ? "&record=" + route.commit : "") + (route.split ? "&split=1" : "");
}

/** The filter of the Task log; `null` for every other address. */
export function parseLog(hash: string): Filter | null {
    const [page, ...rest] = hash.replace(/^#/, "").split("&");
    if (page !== "tasks") return null;
    const found = new URLSearchParams(rest.join("&"));
    const state = LOG_STATES.find(([key]) => key === found.get("state"))?.[0];
    // Only a day that exists: the field would stay empty for 2026-02-30 while the list is filtered.
    const day = (name: string) => {
        const text = found.get(name) ?? "";
        const at = new Date(DAY.test(text) ? text : NaN);
        return !Number.isNaN(at.getTime()) && at.toISOString().startsWith(text) ? text : "";
    };
    return { q: found.get("q") ?? "", state: state ?? "", since: day("since"), until: day("until") };
}

export const formatLog = (filter: Filter) => "#tasks" + (filter.q ? "&q=" + encodeURIComponent(filter.q) : "")
    + (filter.state ? "&state=" + filter.state : "")
    + (filter.since ? "&since=" + filter.since : "") + (filter.until ? "&until=" + filter.until : "");

/** Where the server answers about this Task. */
export const address = (route: Pick<Route, "repo" | "task">) => "/api/v1/tasks/" + route.repo + "/" + route.task;
