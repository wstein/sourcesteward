// The signs of the graphs: one shape and one name each, for the drawing and for its legend. The shape says the level
// and the state of integration, the colour says which Task.

export type SignKind = "stream" | "task" | "planned" | "tip" | "unknown" | "abandoned" | "open";

export const SIGN_NAMES: Record<SignKind, string> = {
    stream: "On a Stream",
    task: "Open Task",
    planned: "Planned Task, not started",
    tip: "Tip",
    unknown: "Not known whether on a Stream",
    abandoned: "Abandoned Task",
    open: "Base not shown",
};

/** Each sign around the point 0 0, 8 to 12 px wide: paths with the class that paints them. */
export const SIGN_PATHS: Record<SignKind, readonly (readonly [string, string])[]> = {
    stream: [["record-node", "M-4-4h8v8h-8z"]],
    task: [["record-node", "M0-5l5 5-5 5-5-5z"]],
    // The same diamond, never with a line: nothing is claimed that it could stand on.
    planned: [["record-node", "M0-5l5 5-5 5-5-5z"]],
    // The dot that marks a tip, drawn into the node of the Task or Record that has it.
    tip: [["record-dot", "M0-1.8a1.8 1.8 0 1 0 0 3.6a1.8 1.8 0 1 0 0-3.6z"]],
    unknown: [["record-node", "M-5.25-5.25h10.5v10.5h-10.5z"],
        ["rail-mark", "M-1.8-1.6C-1.8-3.6 1.8-3.6 1.8-1.6C1.8-.2 0-.3 0 1.3"], ["rail-point", "M-.7 2.4h1.4v1.4h-1.4z"]],
    abandoned: [["rail-cross", "M-4-4l8 8m0-8l-8 8"]],
    // The short dashed end of a line: what the Task stands on is not in the list, or not known.
    open: [["rail-open", "M0-6v12"]],
};
