// The starred Tasks of this browser, kept as the present viewer keeps them: per browser and address.
import { toggled } from "./model.ts";

const KEY = "stw-overview-focus";
const stored = (): string[] => {
    try {
        const found: unknown = JSON.parse(localStorage.getItem(KEY) ?? "[]");
        return Array.isArray(found) ? found.filter(id => typeof id === "string") : [];
    } catch { return []; }
};

let marked = $state(stored());
addEventListener("storage", event => { if (event.key === KEY) marked = stored(); });

export const focus = {
    has: (id: string) => marked.includes(id),
    toggle(id: string) {
        marked = toggled(marked, id);
        try { localStorage.setItem(KEY, JSON.stringify(marked)); } catch { /* until the page is closed */ }
    },
};
