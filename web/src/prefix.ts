// The convention prefix of a subject, `type(scope)!:`, which stays in front of it in its own colour.

export type Kind = "fix" | "feat" | "docs" | "test" | "perf" | "other";
export interface Convention { prefix: string; kind: Kind; breaking: boolean; rest: string }

const PREFIX = /^([a-z]+)(\([^()]*\))?(!)?:[ \t]+(?=\S)/;
const KINDS: Record<string, Kind> = { fix: "fix", revert: "fix", feat: "feat", docs: "docs", test: "test", perf: "perf" };

export function convention(subject: string): Convention | null {
    const found = PREFIX.exec(subject);
    if (!found) return null;
    const [all, type, , bang] = found;
    return {
        prefix: all.trimEnd(), kind: Object.hasOwn(KINDS, type) ? KINDS[type] : "other",
        breaking: !!bang, rest: subject.slice(all.length),
    };
}
