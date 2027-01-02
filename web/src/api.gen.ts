// Generated from crates/stw-model by tests/web_types.rs. Do not edit.
export type AgentTool = "claude" | "codex" | "grok" | "agy";
export type ContentKind = "text" | "secret" | "binary" | "submodule" | "large" | "link" | "missing" | "unread";
export type FileChange = "added" | "modified" | "deleted" | "renamed" | "copied";
export type FileKind = "text" | "binary" | "submodule" | "large" | "secret" | "filtered" | "unread";
export type FileStatus = "added" | "modified" | "deleted" | "renamed";
export type LabelKind = "head" | "stream" | "branch" | "tag";
export type LineKind = "context" | "added" | "removed" | "hunk" | "note";
export type PushIdentity = "same" | "author" | "committer" | "both" | "unknown";
export type TaskState = "not-started" | "in-work" | "planned" | "elsewhere" | "finished" | "landed" | "abandoned" | "unreadable" | "on-stream" | "unread" | "unsaved" | "finished-on-stream" | "finished-stream-unknown";
export type Unavailable = "votes" | "findings" | "review-states" | "needs-owner" | "postponed" | "work-item" | "stale-claim" | "author";
export interface WebBase {
  commit: string;
  on_stream: boolean | null;
  task: string | null;
}
export interface WebBlameBlock {
  author: string;
  len: number;
  record: string;
  start: number;
  subject: string;
  time: number;
}
export interface WebCommit {
  added: number | null;
  author: string;
  files: number | null;
  id: string;
  on_stream: boolean;
  removed: number | null;
  subject: string;
  time: number;
  tool: AgentTool | null;
}
export interface WebEnd {
  at: number;
  repository: string;
  task: string;
}
export interface WebFile {
  added: number | null;
  kind: FileKind;
  mode: string | null;
  old_path: string | null;
  path: string;
  removed: number | null;
  similarity: number | null;
  status: FileStatus;
  unsaved: boolean;
  untracked: boolean;
}
export interface WebFiles {
  files: WebFile[];
  total: number;
}
export interface WebHistoryEntry {
  author: string;
  change: FileChange;
  from: string | null;
  path: string;
  record: string;
  subject: string;
  task: WebRecordTask | null;
  time: number;
  tool: AgentTool | null;
}
export interface WebItemTask {
  repository: string;
  repository_name: string;
  short: string;
  state: TaskState;
  task: string;
  title: string | null;
}
export interface WebLabel {
  kind: LabelKind;
  name: string;
}
export interface WebLabelled {
  name: string;
  record: string;
}
export interface WebLine {
  kind: LineKind;
  new: number | null;
  old: number | null;
  text: string;
}
export interface WebPush {
  action: string;
  branch: string;
  command: string | null;
  command_copy: string | null;
  count: number;
  identity: PushIdentity;
}
export interface WebRecordRow {
  author: string;
  id: string;
  labels: WebLabel[];
  on_stream: boolean | null;
  parents: string[];
  subject: string;
  task: WebRecordTask | null;
  time: number;
  tip: boolean;
  tool: AgentTool | null;
  unassigned: boolean;
}
export interface WebRecordTask {
  abandoned: boolean;
  id: string;
  short: string;
  title: string | null;
}
export interface WebRelease {
  known: boolean;
  tag: string | null;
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
  work_item_source: string | null;
}
export interface WebSubject {
  id: string;
  subject: string;
}
export interface WebSync {
  ahead: number;
  behind: number;
  pushed: boolean | null;
  records_apart: boolean;
}
export interface WebTask {
  activity: number[];
  author: AgentTool | null;
  base: WebBase | null;
  claimed_at: number | null;
  copied: boolean;
  created_at: number | null;
  finished_by: string | null;
  holder: string | null;
  id: string;
  record: string | null;
  record_at: number | null;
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
export interface WebTaskItem {
  changed: boolean | null;
  id: string;
  number: number | null;
  title: string | null;
}
export interface WebTreeEntry {
  odd: boolean;
  path: string;
  secret: boolean;
  submodule: string | null;
}
export interface WebUncommitted {
  files: number | null;
  head: string | null;
  task: WebRecordTask;
  unassigned: number;
}
export interface WebWork {
  added: number | null;
  files: number | null;
  removed: number | null;
  unassigned: number | null;
  unsaved: number | null;
}
export interface WebWorkItem {
  description: string | null;
  id: string | null;
  number: number;
  priority: string | null;
  problem: string | null;
  state: string | null;
  title: string | null;
}
export interface Overview {
  api: string;
  repositories: WebRepository[];
  unavailable: Unavailable[];
  version: string;
  workspace: string | null;
}
export interface WebTaskPage {
  api: string;
  base: WebCommit | null;
  branches: string[];
  checkout: string | null;
  checkout_copy: string | null;
  description: string | null;
  files: WebFiles | null;
  predecessor: string | null;
  records: WebCommit[] | null;
  release: WebRelease | null;
  sync: WebSync | null;
  task: WebTask;
  unassigned: WebCommit[] | null;
}
export interface WebWorkItems {
  api: string;
  items: WebWorkItem[] | null;
  problem: string | null;
  source: string | null;
}
export interface WebWorkItemPage {
  api: string;
  item: WebWorkItem;
  source: string | null;
  tasks: WebItemTask[];
  tasks_problem: string | null;
}
export interface WebTaskItems {
  api: string;
  items: WebTaskItem[];
}
export interface WebCommitPage {
  files: WebFiles | null;
  message: string;
  message_cut: boolean;
  parents: string[];
  record: WebCommit;
}
export interface WebDiff {
  cut: boolean;
  kind: FileKind;
  lines: WebLine[];
  more: boolean;
  new_record: string | null;
  old_record: string | null;
  path: string;
  records: WebSubject[] | null;
}
export interface WebEnds {
  api: string;
  ends: WebEnd[];
}
export interface WebRecords {
  api: string;
  cut: boolean;
  from: number;
  name: string;
  problem: string | null;
  records: WebRecordRow[];
  repository: string;
  shallow: boolean;
  streams: WebLabelled[];
  total: number;
  uncommitted: WebUncommitted[];
}
export interface WebRecordPage {
  api: string;
  children: string[];
  committer: string | null;
  files: WebFiles | null;
  labels: WebLabel[];
  message: string;
  message_cut: boolean;
  name: string;
  parents: string[];
  patch_id: string | null;
  record: WebCommit;
  repository: string;
  task: WebRecordTask | null;
  unassigned: boolean;
}
export interface WebTree {
  api: string;
  at: string | null;
  cut: boolean;
  entries: WebTreeEntry[];
  name: string;
  repository: string;
  streams: WebLabelled[];
  unnamed: number;
}
export interface WebContent {
  api: string;
  at: string;
  body: string | null;
  kind: ContentKind;
  name: string;
  path: string;
  repository: string;
  submodule: string | null;
}
export interface WebAnnotation {
  api: string;
  at: string;
  blocks: WebBlameBlock[];
  body: string | null;
  kind: ContentKind;
  name: string;
  path: string;
  repository: string;
  unavailable: boolean;
}
export interface WebHistory {
  api: string;
  at: string;
  entries: WebHistoryEntry[];
  more: boolean;
  name: string;
  path: string;
  repository: string;
  stopped: boolean;
  unread: boolean;
}
