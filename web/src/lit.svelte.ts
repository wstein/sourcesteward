// The row that is stressed, shared by the list and the Active Work beside it: `row` is the one the list stresses,
// `side` the one the pointer is on in Active Work. Both are row keys: two repositories may hold the same Task ID.
let row = $state<string | null>(null);
let side = $state<string | null>(null);

export const marks = {
    get row() { return row; },
    set row(key: string | null) { row = key; },
    get side() { return side; },
    set side(key: string | null) { side = key; },
};
