// The address of the page: which Task is open, on which tab, and which of its commits. Reload, back and a link work.
export type Tab = "records" | "files";
export interface Route { repo: string; task: string; tab: Tab; commit: string | null; split?: boolean }

const KEY = /^[0-9A-Za-z-]+$/;
const COMMIT = /^[0-9a-f]{40}([0-9a-f]{24})?$/;

/** `null` for the overview alone, and for an address that names nothing this page could ask for. */
export function parse(hash: string): Route | null {
    const found = new URLSearchParams(hash.replace(/^#/, ""));
    const [repo, task, ...rest] = (found.get("task") ?? "").split("/");
    if (!KEY.test(repo ?? "") || !KEY.test(task ?? "") || rest.length) return null;
    const commit = found.get("commit");
    return {
        repo, task, tab: found.get("tab") === "files" ? "files" : "records",
        commit: commit !== null && COMMIT.test(commit) ? commit : null,
        ...(found.get("split") === "1" ? { split: true } : {}),
    };
}

export function format(route: Route): string {
    return "#task=" + route.repo + "/" + route.task + (route.tab === "files" ? "&tab=files" : "")
        + (route.commit ? "&commit=" + route.commit : "") + (route.split ? "&split=1" : "");
}

/** Where the server answers about this Task. */
export const address = (route: Pick<Route, "repo" | "task">) => "/api/v1/tasks/" + route.repo + "/" + route.task;
