/** The task history and issue key commands (`calendar_commands.rs`), by their literal names. */
import { invoke } from '@tauri-apps/api/core';
import type { TaskChange } from './types';

/** What changed on a task, oldest first. */
export function taskHistory(taskId: string): Promise<TaskChange[]> {
  return invoke<TaskChange[]>('task_history', { taskId });
}

/** A workspace's issue key (`THE` of `THE-12`) and the id its next task will be given. */
export function issueKey(workspaceId: string): Promise<{ key: string; next: string }> {
  return invoke<{ key: string; next: string }>('task_issue_key_get', { workspaceId });
}

/** Changes the key of a workspace's new tasks; returns it as stored. */
export function setIssueKey(workspaceId: string, key: string): Promise<string> {
  return invoke<string>('task_issue_key_set', { workspaceId, key });
}

/** Links a task to another; a block that would make a task wait for itself is refused. */
export function linkTasks(taskId: string, kind: 'blocks' | 'relates' | 'duplicate_of', target: string): Promise<void> {
  return invoke<void>('task_link', { taskId, kind, target });
}

/** Deletes a project; its tasks stay in their workspace. Returns how many it had. */
export function deleteProject(projectId: string): Promise<number> {
  return invoke<number>('task_project_delete', { projectId });
}

/** A project, with its issues counted by status (`task_db.rs::ProjectSummary`). */
export type { ProjectSummary } from '../issues/model';

/** One change of a project's History: the project's own, or one of its issues'. */
export interface ProjectChange extends TaskChange {
  taskId?: string | null;
  taskKey?: string | null;
  taskTitle?: string | null;
}

/** A link between two tasks, with both tasks' keys and titles (`task_db.rs::TaskLinkView`). */
export interface TaskLinkView {
  from: string;
  kind: 'blocks' | 'relates' | 'duplicate_of';
  to: string;
  fromKey: string;
  fromTitle: string;
  toKey: string;
  toTitle: string;
}

/** A shared label and its colour. */
export interface LabelDef {
  name: string;
  color: string;
}

/** Fields `task_project_update` sets; `null` clears the lead or the target date. */
export interface ProjectPatch {
  name?: string;
  description?: string;
  status?: string;
  lead?: { kind: 'me' | 'person' | 'shodh'; ref?: string | null } | null;
  targetDate?: string | null;
  archived?: boolean;
}

/** The projects of a workspace, or of every workspace. */
export function listProjects(workspaceId: string | null): Promise<import('../issues/model').ProjectSummary[]> {
  return invoke('task_projects_list', { workspaceId });
}

/** Makes a project in a workspace. */
export function createProject(workspaceId: string, name: string): Promise<import('../issues/model').ProjectSummary> {
  return invoke('task_project_create', { workspaceId, name });
}

/** Changes a project. */
export function updateProject(projectId: string, patch: ProjectPatch): Promise<import('../issues/model').ProjectSummary> {
  const args: Record<string, unknown> = { projectId };
  const clear: string[] = [];
  for (const [key, value] of Object.entries(patch)) {
    if (value === undefined) continue;
    if (value === null) {
      clear.push(key === 'targetDate' ? 'target_date' : key);
      continue;
    }
    args[key] = value;
  }
  if (clear.length > 0) args.clear = clear;
  return invoke('task_project_update', args);
}

/** A project's History, newest first. */
export function projectHistory(projectId: string): Promise<ProjectChange[]> {
  return invoke<ProjectChange[]>('task_project_history', { projectId });
}

/** Every link between tasks, or a task's in both directions. */
export function taskLinks(taskId: string | null): Promise<TaskLinkView[]> {
  return invoke<TaskLinkView[]>('task_links', { taskId });
}

/** Removes a link. */
export function unlinkTasks(taskId: string, kind: 'blocks' | 'relates' | 'duplicate_of', target: string): Promise<void> {
  return invoke<void>('task_unlink', { taskId, kind, target });
}

/** Every label, with its colour. */
export function taskLabels(): Promise<LabelDef[]> {
  return invoke<LabelDef[]>('task_labels');
}
