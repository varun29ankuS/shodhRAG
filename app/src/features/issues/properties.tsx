/**
 * An issue's properties as the popover sets them: the choices of each, which are chosen
 * now, and the patch a choice makes. A change of one or more issues is one patch each, and
 * an undo toast puts back what they were.
 */
import React from 'react';
import { Circle, CircleDashed, CircleDot, CircleCheck, CircleX, Flag, User, Bot, Folder, CalendarDays } from 'lucide-react';
import { toast } from 'sonner';
import { tr } from '../../i18n/tr';
import { PRIORITIES, STATUSES } from '../tasks/types';
import type { TodoItem } from '../tasks/types';
import type { TaskPatch } from '../tasks/taskStore';
import { dueInDays } from '../tasks/QuickMenus';
import { fromInputs } from '../tasks/dueDate';
import { assigneeKey, personOf } from './model';
import type { ProjectSummary } from './model';
import { assigneeLabel, priorityLabel, statusLabel } from './labels';
import type { PropertyOption } from './PropertyPopover';
import type { LabelDef } from '../tasks/historyApi';

export type PropertyField = 'status' | 'priority' | 'assignee' | 'labels' | 'project' | 'due';

export function propertyTitle(field: PropertyField): string {
  switch (field) {
    case 'status': return tr('tasks.labels.status');
    case 'priority': return tr('tasks.labels.priority');
    case 'assignee': return tr('tasks.labels.assignee');
    case 'labels': return tr('tasks.properties.labels');
    case 'project': return tr('tasks.labels.project');
    case 'due': return tr('tasks.labels.dueDate');
  }
}

const STATUS_ICON: Record<string, React.ElementType> = {
  backlog: CircleDashed,
  pending: Circle,
  in_progress: CircleDot,
  completed: CircleCheck,
  canceled: CircleX,
};

export function StatusIcon({ status, className }: { status: string; className?: string }) {
  const Icon = STATUS_ICON[status] ?? Circle;
  return <Icon className={className ?? 'w-3.5 h-3.5'} aria-hidden="true" />;
}

const icon = (Icon: React.ElementType) => <Icon className="w-3.5 h-3.5" aria-hidden="true" />;

/** What the choices are read from besides the issue. */
export interface PropertyContext {
  projects: readonly ProjectSummary[];
  labels: readonly LabelDef[];
  /** Names already given to people, for the assignee choices. */
  people: readonly string[];
}

/** The choices of `field` for `issues` (the projects of their workspace, when they share one). */
export function optionsFor(field: PropertyField, issues: readonly TodoItem[], ctx: PropertyContext): PropertyOption[] {
  switch (field) {
    case 'status':
      return STATUSES.map(s => ({ value: s, label: statusLabel(s), icon: <StatusIcon status={s} /> }));
    case 'priority':
      return PRIORITIES.map(p => ({ value: p, label: priorityLabel(p), icon: icon(Flag) }));
    case 'assignee':
      return [
        { value: 'me', label: assigneeLabel('me'), icon: icon(User) },
        { value: 'shodh', label: assigneeLabel('shodh'), icon: icon(Bot) },
        ...ctx.people.map(name => ({ value: `person:${name}`, label: name, icon: icon(User) })),
      ];
    case 'labels':
      return ctx.labels.map(l => ({ value: l.name, label: l.name, color: l.color }));
    case 'project': {
      const workspaces = new Set(issues.map(t => t.workspaceId ?? ''));
      const workspace = workspaces.size === 1 ? [...workspaces][0] : '';
      const own = workspace ? ctx.projects.filter(p => p.workspaceId === workspace && !p.archivedAt) : [];
      return [
        { value: '', label: tr('tasks.properties.noProject'), icon: icon(Folder) },
        ...own.map(p => ({ value: p.name, label: p.name, icon: icon(Folder) })),
      ];
    }
    case 'due':
      return [
        { value: 'today', label: tr('tasks.properties.today'), icon: icon(CalendarDays) },
        { value: 'tomorrow', label: tr('tasks.properties.tomorrow'), icon: icon(CalendarDays) },
        { value: 'nextWeek', label: tr('tasks.properties.nextWeek'), icon: icon(CalendarDays) },
        { value: '', label: tr('tasks.labels.noDueDate'), icon: icon(CalendarDays) },
      ];
  }
}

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

/** A typed choice `field` takes: a new label, a person's name, a date (`YYYY-MM-DD`). */
export function createFor(field: PropertyField): ((text: string) => PropertyOption | null) | undefined {
  if (field === 'labels') return text => ({ value: text, label: tr('tasks.properties.addLabel', { name: text }) });
  if (field === 'assignee') return text => ({ value: `person:${text}`, label: tr('tasks.properties.assignTo', { name: text }), icon: icon(User) });
  if (field === 'due') return text => (fromInputs(text, '') ? { value: `date:${text}`, label: text, icon: icon(CalendarDays) } : null);
  return undefined;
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

/**
 * Applies one patch per issue, then offers to undo them all: the toast's Undo writes back
 * what each issue had.
 */
export async function applyWithUndo(
  changes: readonly { task: TodoItem; patch: TaskPatch }[],
  update: (id: string, patch: TaskPatch) => Promise<boolean>,
): Promise<void> {
  if (changes.length === 0) return;
  const results = await Promise.all(changes.map(c => update(c.task.id, c.patch)));
  const done = changes.filter((_, i) => results[i]);
  if (done.length === 0) return;
  toast(done.length === 1 ? tr('tasks.properties.issueUpdated') : tr('tasks.properties.issuesUpdated', { count: done.length }), {
    action: {
      label: tr('tasks.properties.undo'),
      onClick: () => { void Promise.all(done.map(c => update(c.task.id, undoPatch(c.task, c.patch)))); },
    },
  });
}
