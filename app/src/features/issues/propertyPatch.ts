/**
 * What a property choice does to an issue: the choices every one of a set of issues has now,
 * the one patch a choice makes (null when it changes nothing), and the patch that undoes it.
 *
 * Pure (no React) so Node runs its tests (`app/tests/issuesProperties.test.ts`).
 */
import { dueInDays, fromInputs } from '../tasks/dueDate.ts';
import type { TodoItem } from '../tasks/types.ts';
import type { TaskPatch } from '../tasks/taskStore.ts';
import { assigneeKey, personOf } from './model.ts';

export type PropertyField = 'status' | 'priority' | 'assignee' | 'labels' | 'project' | 'due';

/** The choices `field` has now: those every one of `issues` shares. */
export function selectedFor(field: PropertyField, issues: readonly TodoItem[]): string[] {
  if (issues.length === 0) return [];
  const of = (t: TodoItem): string[] => {
    switch (field) {
      case 'status': return [t.status];
      case 'priority': return [t.priority];
      case 'assignee': return [assigneeKey(t)];
      case 'labels': return t.tags;
      case 'project': return [t.project ?? ''];
      case 'due': return t.dueDate ? [] : [''];
    }
  };
  const [first, ...rest] = issues.map(of);
  return first.filter(v => rest.every(r => r.includes(v)));
}

/** The patch a choice makes on `task`, or null when it changes nothing. */
export function patchFor(field: PropertyField, value: string, task: TodoItem): TaskPatch | null {
  switch (field) {
    case 'status': return task.status === value ? null : { status: value };
    case 'priority': return task.priority === value ? null : { priority: value };
    case 'assignee': {
      if (assigneeKey(task) === value) return null;
      const person = personOf(value);
      return { owner: person !== null ? { kind: 'person', ref: person } : { kind: value === 'shodh' ? 'shodh' : 'me' } };
    }
    case 'labels':
      return { tags: task.tags.includes(value) ? task.tags.filter(t => t !== value) : [...task.tags, value] };
    case 'project':
      if (!task.workspaceId && value) return null;
      return (task.project ?? '') === value ? null : { project: value || null };
    case 'due': {
      if (value === '') return task.dueDate ? { dueDate: null } : null;
      if (value.startsWith('date:')) return { dueDate: fromInputs(value.slice(5), '') };
      const days = value === 'today' ? 0 : value === 'tomorrow' ? 1 : 7;
      return { dueDate: dueInDays(task.dueDate, days) };
    }
  }
}

/** What `task` had in the fields `patch` sets: the patch that undoes it. */
export function undoPatch(task: TodoItem, patch: TaskPatch): TaskPatch {
  const back: TaskPatch = {};
  for (const key of Object.keys(patch) as (keyof TaskPatch)[]) {
    switch (key) {
      case 'owner': back.owner = task.owner ?? { kind: 'me' }; break;
      case 'tags': back.tags = task.tags; break;
      case 'dueDate': back.dueDate = task.dueDate ?? null; break;
      case 'project': back.project = task.project ?? null; break;
      case 'parentId': back.parentId = task.parentId ?? null; break;
      case 'reminder': back.reminder = task.reminder ?? null; break;
      case 'workspaceId': back.workspaceId = task.workspaceId ?? null; break;
      case 'status': back.status = task.status; break;
      case 'priority': back.priority = task.priority; break;
      case 'title': back.title = task.title; break;
      case 'description': back.description = task.description; break;
    }
  }
  return back;
}
