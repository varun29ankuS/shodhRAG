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
import { undoPatch } from './propertyPatch';
import type { PropertyField } from './propertyPatch';
import { fromInputs } from '../tasks/dueDate';

import type { ProjectSummary } from './model';
import { assigneeLabel, priorityLabel, statusLabel } from './labels';
import type { PropertyOption } from './PropertyPopover';
import type { LabelDef } from '../tasks/historyApi';

export type { PropertyField } from './propertyPatch';
export { patchFor, selectedFor, undoPatch } from './propertyPatch';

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

/** A typed choice `field` takes: a new label, a person's name, a date (`YYYY-MM-DD`). */
export function createFor(field: PropertyField): ((text: string) => PropertyOption | null) | undefined {
  if (field === 'labels') return text => ({ value: text, label: tr('tasks.properties.addLabel', { name: text }) });
  if (field === 'assignee') return text => ({ value: `person:${text}`, label: tr('tasks.properties.assignTo', { name: text }), icon: icon(User) });
  if (field === 'due') return text => (fromInputs(text, '') ? { value: `date:${text}`, label: text, icon: icon(CalendarDays) } : null);
  return undefined;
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
