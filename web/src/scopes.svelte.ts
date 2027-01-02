// Whether the column of prefixes of the Tasks and the Records shows the whole `type(scope):` or the type alone. One
// choice for both lists, kept in this browser; without one the lists show types.
const KEY = "stw-monitor-scopes";
const stored = (): boolean => {
    try { return localStorage.getItem(KEY) === "full"; } catch { return false; }
};

let full = $state(stored());
addEventListener("storage", event => { if (event.key === KEY) full = stored(); });

export const scopes = {
    get full() { return full; },
    toggle() {
        full = !full;
        try { localStorage.setItem(KEY, full ? "full" : "type"); } catch { /* until the page is closed */ }
    },
};
