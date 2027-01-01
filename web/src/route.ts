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

// Only a day that exists: the field would stay empty for 2026-02-30 while the list is filtered.
function day(found: string | null): string {
    const text = found ?? "";
    const at = new Date(DAY.test(text) ? text : NaN);
    return !Number.isNaN(at.getTime()) && at.toISOString().startsWith(text) ? text : "";
}

/** The filter of the Task log; `null` for every other address. */
export function parseLog(hash: string): Filter | null {
    const [page, ...rest] = hash.replace(/^#/, "").split("&");
    if (page !== "tasks") return null;
    const found = new URLSearchParams(rest.join("&"));
    const state = LOG_STATES.find(([key]) => key === found.get("state"))?.[0];
    return {
        q: found.get("q") ?? "", state: state ?? "", since: day(found.get("since")), until: day(found.get("until")),
        ...(found.get("starred") === "1" ? { starred: true } : {}),
    };
}

export const formatLog = (filter: Filter) => "#tasks" + (filter.q ? "&q=" + encodeURIComponent(filter.q) : "")
    + (filter.state ? "&state=" + filter.state : "")
    + (filter.since ? "&since=" + filter.since : "") + (filter.until ? "&until=" + filter.until : "")
    + (filter.starred ? "&starred=1" : "");

/** Which Records the graph shows. */
export const SHOWS = [["open", "Streams and open Tasks"], ["streams", "Streams"], ["all", "Everything"]] as const;
export type Show = (typeof SHOWS)[number][0];
/** The Records of a repository: the graph with its filter, or with `record` the page of one Record. */
export interface RecordsRoute {
    repo: string; record: string | null; show: Show; q: string; since: string; until: string; split?: boolean;
}

export function parseRecords(hash: string): RecordsRoute | null {
    const found = new URLSearchParams(hash.replace(/^#/, ""));
    const repo = found.get("records") ?? "";
    if (!KEY.test(repo)) return null;
    const record = found.get("record");
    return {
        repo, record: record !== null && COMMIT.test(record) ? record : null,
        show: SHOWS.find(([key]) => key === found.get("show"))?.[0] ?? "open",
        q: found.get("q") ?? "", since: day(found.get("since")), until: day(found.get("until")),
        ...(found.get("split") === "1" ? { split: true } : {}),
    };
}

export const formatRecords = (at: RecordsRoute) => "#records=" + at.repo + (at.record ? "&record=" + at.record : "")
    + (at.show !== "open" ? "&show=" + at.show : "") + (at.q ? "&q=" + encodeURIComponent(at.q) : "")
    + (at.since ? "&since=" + at.since : "") + (at.until ? "&until=" + at.until : "") + (at.split ? "&split=1" : "");

/** The graph of a repository as it starts. */
export const records = (repo: string): RecordsRoute =>
    ({ repo, record: null, show: "open", q: "", since: "", until: "" });

/** The same view of another repository: its filter stays, the Record of the first one is left. */
export const switched = (at: RecordsRoute, repo: string): RecordsRoute => ({ ...at, repo, record: null });

/** The page of the Records or of the files that names no repository: it lists those to choose from. */
export type Chooser = "records" | "files";
export const parseChooser = (hash: string): Chooser | null => hash === "#records" ? "records" : hash === "#files" ? "files" : null;

/** The repository the pages of the head line belong to: that of the page where its address names one, else the
 * chosen one. Empty for all of them, also where the chosen one is not served any more. */
export function shownRepo(served: string[], named: string | undefined, chosen: string): string {
    if (served.length === 1) return served[0];
    const key = named ?? chosen;
    return served.includes(key) ? key : "";
}

/** Where a page of a repository is, or where it is chosen when all are shown. */
export const recordsPage = (repo: string) => repo ? formatRecords(records(repo)) : "#records";
export const filesPage = (repo: string) => repo ? formatFiles(files(repo)) : "#files";

/** Where the server answers about this Task. */
export const address = (route: Pick<Route, "repo" | "task">) => "/api/v1/tasks/" + route.repo + "/" + route.task;

/** The files of a repository, or one of them. `single` is the page of one file, opened from a Record; else the list
 * stands beside it. Without `record` the Record is HEAD. */
export interface FilesRoute {
    repo: string; record: string | null; path: string | null; view: View | null; line: number | null; single: boolean;
}
export const VIEWS = ["preview", "file", "annotate", "history"] as const;
export type View = (typeof VIEWS)[number];

export function parseFiles(hash: string): FilesRoute | null {
    const found = new URLSearchParams(hash.replace(/^#/, ""));
    const single = found.has("file");
    const repo = found.get(single ? "file" : "files") ?? "";
    const path = found.get("path") || null;
    const record = found.get("record");
    const line = Number(found.get("line"));
    if (!KEY.test(repo) || (single && !path)) return null;
    return {
        repo, path, single, record: record !== null && COMMIT.test(record) ? record : null,
        view: VIEWS.find(view => view === found.get("view")) ?? null,
        line: Number.isSafeInteger(line) && line > 0 ? line : null,
    };
}

export const formatFiles = (at: FilesRoute) => (at.single ? "#file=" : "#files=") + at.repo
    + (at.record ? "&record=" + at.record : "") + (at.path ? "&path=" + encodeURIComponent(at.path) : "")
    + (at.view ? "&view=" + at.view : "") + (at.line ? "&line=" + at.line : "");

/** The files of a repository at HEAD, or at a Record of it. */
export const files = (repo: string, record: string | null = null): FilesRoute =>
    ({ repo, record, path: null, view: null, line: null, single: false });

/** The page of one file at one Record. */
export const fileAt = (repo: string, record: string, path: string): FilesRoute =>
    ({ repo, record, path, view: null, line: null, single: true });
