// What the page of one Task says, in words and pieces.
import type { FileKind, FileStatus, WebFile, WebTaskPage } from "./api.gen.ts";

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
    switch (page.task.state) {
        case "planned": return "Planned: not started, so it has no commits and no files yet.";
        case "unreadable": return "This Task cannot be read by this version. Nothing is known about its content.";
        case "elsewhere": return "Claimed, with no checkout here: only what the Records hold is shown; work that is not "
            + "committed, and commits that are no Record, are unknown.";
        case "landed": return "Landed. " + (page.checkout ? "" : "Its checkout is gone: the Records are shown.");
        case "abandoned": return "Abandoned.";
        default: return page.checkout || !page.records ? ""
            : "No checkout here: only what the Records hold is shown.";
    }
}

/** The label of a tab: its number, "+n" for what is not saved, "?" never as 0. */
export function counted(label: string, count: number | null, extra = 0): string {
    return label + " · " + (count ?? "?") + (extra ? " +" + extra : "");
}

export const when = (seconds: number | null) => seconds === null ? "unknown" : new Date(seconds * 1000).toLocaleString();

const list = (value: unknown) => value === null || Array.isArray(value);

/** Whether an answer has the shape this page can show: an open page may be older than the server. */
export function usable(answer: unknown, task: string): answer is WebTaskPage {
    const page = answer as Partial<WebTaskPage> | null;
    return page?.api === "v1" && page.task?.id === task && list(page.records) && list(page.unrecorded)
        && (page.files === null || Array.isArray(page.files?.files));
}
