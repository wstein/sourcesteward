// The list of files as folders: folders first, numbers in a name by their value.
import type { WebTreeEntry } from "./api.gen.ts";

export interface Folder { name: string; path: string; folders: Folder[]; files: (WebTreeEntry & { name: string })[] }

const order = new Intl.Collator("en", { numeric: true });
const byName = (a: { name: string }, b: { name: string }) => order.compare(a.name, b.name);

export function tree(entries: readonly WebTreeEntry[]): Folder {
    const top: Folder = { name: "", path: "", folders: [], files: [] };
    const known = new Map<string, Folder>([["", top]]);
    const folder = (path: string): Folder => {
        let found = known.get(path);
        if (!found) {
            const slash = path.lastIndexOf("/");
            found = { name: path.slice(slash + 1), path, folders: [], files: [] };
            known.set(path, found);
            folder(path.slice(0, Math.max(0, slash))).folders.push(found);
        }
        return found;
    };
    for (const entry of entries) {
        const slash = entry.path.lastIndexOf("/");
        folder(entry.path.slice(0, Math.max(0, slash))).files.push({ ...entry, name: entry.path.slice(slash + 1) });
    }
    for (const found of known.values()) {
        found.folders.sort(byName);
        found.files.sort(byName);
    }
    return top;
}

/** The folders above a path, outermost first. */
export const above = (path: string): string[] =>
    path.split("/").slice(0, -1).map((_, index, names) => names.slice(0, index + 1).join("/"));

/** The lines of a text as a page numbers them: a last newline starts no line. */
export function lines(text: string): string[] {
    const found = text.split("\n");
    if (found[found.length - 1] === "") found.pop();
    return found.map(line => line.replace(/\r$/, ""));
}

export const markdownName = (path: string) => /\.(md|markdown)$/i.test(path);
