import type { Overview, WebWorkItem, WebWorkItems } from "./api.gen.ts";
export interface BacklogRoute { repo: string; number: number | null; q: string; state: "open" | "closed" | "all" }
const PRIORITY: Record<string, number> = { P0: 0, P1: 1, P2: 2, P3: 3 };
const KEY = /^[0-9A-Za-z-]+$/;
export function parseBacklog(hash: string): BacklogRoute | null {
    const [page, ...rest] = hash.replace(/^#/, "").split("&");
    if (page !== "backlog") return null;
    const found = new URLSearchParams(rest.join("&")), repo = found.get("repo") ?? "", wi = found.get("wi");
    if (repo && !KEY.test(repo)) return null;
    const number = wi === null ? null : /^\d+$/.test(wi) ? Number(wi) : NaN;
    if (number !== null && (!Number.isSafeInteger(number) || number < 1 || number > 0xffffffff)) return null;
    const state = found.get("state");
    return { repo, number, q: found.get("q") ?? "", state: state === "closed" || state === "all" ? state : "open" };
}
export function formatBacklog(at: BacklogRoute): string {
    return "#backlog" + (at.repo ? "&repo=" + at.repo : "") + (at.number ? "&wi=" + at.number : "")
        + (at.q ? "&q=" + encodeURIComponent(at.q) : "") + (at.state !== "open" ? "&state=" + at.state : "");
}
export const reference = (number: number) => "WI-" + String(number).padStart(4, "0");
export const COLORS = ["#184aa9", "#006b66", "#7431ac", "#885000", "#155a80", "#48611a", "#874082", "#174575", "#246637", "#543ec0", "#026785", "#735332"];
export function filtered(items: WebWorkItem[], at: Pick<BacklogRoute, "q" | "state">): WebWorkItem[] {
    const q = at.q.trim().toLocaleLowerCase();
    return items.filter(item => (!item.state || at.state === "all" || item.state === at.state)
        && (!q || [reference(item.number), "W" + item.number, item.title, item.description].join(" ").toLocaleLowerCase().includes(q)))
        .sort((a, b) => Number(b.problem !== null) - Number(a.problem !== null)
            || Number(a.state === "closed") - Number(b.state === "closed")
            || (PRIORITY[a.priority ?? ""] ?? 4) - (PRIORITY[b.priority ?? ""] ?? 4) || a.number - b.number);
}
export function sourceFor(overview: Overview | null, repo: string): string {
    const all = overview?.repositories ?? [];
    if (repo) return all.some(item => item.key === repo) ? repo : "";
    const common = all[0]?.work_item_source;
    if (common && all.every(item => item.work_item_source === common)) return all[0].key;
    return all.length === 1 ? all[0].key : all.find(item => item.name === overview?.workspace)?.key ?? "";
}
const nullable = (value: unknown) => value === null || typeof value === "string";
export function usableItem(found: unknown): found is WebWorkItem {
    if (!found || typeof found !== "object") return false;
    const row = found as WebWorkItem;
    return Number.isSafeInteger(row.number) && row.number > 0 && row.number <= 0xffffffff
        && [row.id, row.title, row.state, row.priority, row.description, row.problem].every(nullable);
}
export function usableItems(found: unknown): found is WebWorkItems {
    if (!found || typeof found !== "object") return false;
    const page = found as WebWorkItems;
    return page.api === "v1" && nullable(page.source) && nullable(page.problem)
        && (Array.isArray(page.items) ? page.items.every(usableItem) : page.items === null && typeof page.problem === "string");
}
