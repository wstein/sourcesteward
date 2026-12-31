const KEY = "stw-overview-closed";
const read = (): string[] => {
    try { return JSON.parse(localStorage.getItem(KEY) ?? "[]"); } catch { return []; }
};

let closed = $state(new Set<string>(read()));

export const folds = {
    open: (id: string) => !closed.has(id),
    toggle(id: string) {
        const next = new Set(closed);
        if (!next.delete(id)) next.add(id);
        closed = next;
        try { localStorage.setItem(KEY, JSON.stringify([...next])); } catch { /* not remembered */ }
    },
};
