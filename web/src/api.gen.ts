// Generated from crates/stw-model by tests/web_types.rs. Do not edit.
export type TaskState = "created" | "active" | "elsewhere" | "landed" | "abandoned" | "unknown";
export type Unavailable = "votes" | "findings" | "needs-owner" | "author" | "files-and-lines" | "focus";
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
  registered: boolean;
  tasks: WebTask[];
  upstream: string | null;
}
export interface WebTask {
  activity: number[];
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
  worktree: string | null;
}
export interface Overview {
  api: string;
  repositories: WebRepository[];
  unavailable: Unavailable[];
  version: string;
}
