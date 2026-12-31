// Generated from crates/stw-model by tests/web_types.rs. Do not edit.
export type AgentTool = "claude" | "codex" | "grok" | "agy";
export type PushIdentity = "same" | "author" | "committer" | "both" | "unknown";
export type TaskState = "not-started" | "in-work" | "planned" | "elsewhere" | "landed" | "abandoned" | "unreadable" | "on-stream" | "unread" | "unsaved";
export type Unavailable = "votes" | "findings" | "review-states" | "needs-owner" | "postponed" | "work-item" | "stale-claim" | "author";
export interface WebPush {
  action: string;
  branch: string;
  command: string | null;
  count: number;
  identity: PushIdentity;
}
export interface WebRepository {
  ahead: number | null;
  behind: number | null;
  branch: string | null;
  fetched_at: number | null;
  files: number | null;
  id: string;
  key: string;
  name: string;
  problem: string | null;
  push: WebPush | null;
  registered: boolean;
  tasks: WebTask[];
  upstream: string | null;
}
export interface WebTask {
  activity: number[];
  author: AgentTool | null;
  claimed_at: number | null;
  created_at: number | null;
  holder: string | null;
  id: string;
  records: number | null;
  short: string;
  since: number | null;
  state: TaskState;
  stream: string | null;
  title: string | null;
  tool: AgentTool | null;
  work: WebWork | null;
  worktree: string | null;
}
export interface WebWork {
  added: number | null;
  files: number | null;
  removed: number | null;
  unrecorded: number | null;
  unsaved: number | null;
}
export interface Overview {
  api: string;
  repositories: WebRepository[];
  unavailable: Unavailable[];
  version: string;
}
