/**
 * Issues on the phone, in words: the key, the five statuses and the priorities, read from
 * the desktop's own vocabulary (app/src/features/tasks/types.ts, never copied). Pure, so a
 * task of any shape the computer ever sent (an older one has no key, checklist or project)
 * reads the same in tests as on the screen.
 */
import { PRIORITIES, PRIORITY_LABELS, STATUSES, STATUS_LABELS, isClosed } from '../../../app/src/features/tasks/types.ts';
import type { Task } from './agenda';

export { PRIORITIES, STATUSES };

/** The status in words; one the phone does not know is shown as sent. */
export function statusWords(status: string): string {
  return STATUS_LABELS[status] ?? status;
}

/** The priority in words, or null when it has none (or none the phone knows). */
export function priorityWords(priority: string | undefined): string | null {
  if (!priority || priority === 'none') return null;
  return PRIORITY_LABELS[priority] ?? priority;
}

/** Done or canceled: not in To do. */
export function closed(task: Task): boolean {
  return isClosed(task);
}

/** Its sub-issues, in the computer's order. */
export function subIssues(tasks: readonly Task[], id: string): Task[] {
  return tasks.filter(t => t.parentId === id);
}

/** The issue it is a sub-issue of, when that is in the list. */
export function parentOf(tasks: readonly Task[], task: Task): Task | null {
  if (!task.parentId) return null;
  return tasks.find(t => t.id === task.parentId) ?? null;
}

/** Who it is for, in words. */
export function ownerWords(owner: Task['owner']): string {
  if (!owner || owner.kind === 'me') return 'You';
  if (owner.kind === 'shodh') return 'Shodh';
  return owner.ref?.trim() || 'Someone';
}

/** A link between two issues (`task_links`). */
export interface IssueLink {
  from: string;
  kind: string;
  to: string;
  fromKey: string;
  fromTitle: string;
  toKey: string;
  toTitle: string;
}

/** One of an issue's links as its page shows it: how the other issue relates, and which it is. */
export interface LinkRow {
  id: string;
  words: string;
  key: string;
  title: string;
}

const OUTGOING: Record<string, string> = { blocks: 'Blocks', relates: 'Related', duplicate_of: 'Duplicate of' };
const INCOMING: Record<string, string> = { blocks: 'Blocked by', relates: 'Related', duplicate_of: 'Duplicated by' };

/** `id`'s links, both ways: blocked-by first (what it waits on), then what it blocks, then the rest. */
export function linkRows(links: readonly IssueLink[], id: string): LinkRow[] {
  const ranked: Array<[number, LinkRow]> = [];
  for (const link of links) {
    if (link.from === id) {
      ranked.push([link.kind === 'blocks' ? 1 : 2, { id: link.to, words: OUTGOING[link.kind] ?? link.kind, key: link.toKey, title: link.toTitle }]);
    } else if (link.to === id) {
      ranked.push([link.kind === 'blocks' ? 0 : 2, { id: link.from, words: INCOMING[link.kind] ?? link.kind, key: link.fromKey, title: link.fromTitle }]);
    }
  }
  return ranked.sort((a, b) => a[0] - b[0]).map(([, row]) => row);
}

/** A checklist's progress: "2 of 3". */
export function checklistWords(task: Task): string | null {
  const items = task.subtasks ?? [];
  if (items.length === 0) return null;
  return `${items.filter(s => s.completed).length} of ${items.length}`;
}
