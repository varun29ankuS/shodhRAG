/**
 * The issue views' model (spec §9.2, plan PR 7): which issues a view shows, the filters,
 * the ordering, the grouping, the rows a list draws, a parent's progress, at risk with its
 * reason, and a project's progress and risk. Everything is computed from the tasks and
 * their links as read; nothing here is stored.
 *
 * Pure (no React, no Tauri) so Node runs its tests (`app/tests/issuesModel.test.ts`).
 */
import { storedDayKey, storedTime } from '../tasks/dueDate.ts';
import { PRIORITIES, STATUSES } from '../tasks/types.ts';
import type { TodoItem } from '../tasks/types.ts';

// ── Shapes ────────────────────────────────────────────────────────

/** A link between two tasks (`task_links`): `from` blocks, relates to, or duplicates `to`. */
export interface IssueLink {
  from: string;
  kind: 'blocks' | 'relates' | 'duplicate_of';
  to: string;
}

/** A project as `task_projects_list` reads it, with its issues counted by status. */
export interface ProjectSummary {
  id: string;
  workspaceId: string;
  name: string;
  description: string;
  /** Linear's six: backlog, planned, in_progress, paused, completed, canceled. */
  status: string;
  lead?: { kind: 'me' | 'person' | 'shodh'; ref?: string | null } | null;
  /** `YYYY-MM-DD`. */
  targetDate?: string | null;
  archivedAt?: string | null;
  createdAt: string;
  updatedAt: string;
  /** Its issues by status (`backlog`, `pending`, `in_progress`, `completed`, `canceled`). */
  counts: Record<string, number>;
}

/** Project statuses, in their order (migration 24's `task_project.status`). */
export const PROJECT_STATUSES = ['backlog', 'planned', 'in_progress', 'paused', 'completed', 'canceled'] as const;

export type Grouping = 'status' | 'priority' | 'assignee' | 'project' | 'label';
export type Ordering = 'priority' | 'due' | 'updated' | 'created' | 'manual';
export type DueWindow = 'overdue' | 'week' | 'none';
/** The rail's issue views. */
export type IssuesViewId = 'my' | 'shodh' | 'all';

export const GROUPINGS: readonly Grouping[] = ['status', 'priority', 'assignee', 'project', 'label'];
export const ORDERINGS: readonly Ordering[] = ['priority', 'due', 'updated', 'created', 'manual'];
export const DUE_WINDOWS: readonly DueWindow[] = ['overdue', 'week', 'none'];

/** The filter bar's chips; an empty list (or absent) filters nothing. */
export interface IssueFilters {
  status: string[];
  priority: string[];
  /** Assignee keys (`assigneeKey`). */
  assignee: string[];
  label: string[];
  /** Project ids; `NO_PROJECT` is the issues without one. */
  project: string[];
  due: DueWindow | null;
  hasSubIssues: boolean;
  blocked: boolean;
  /** Overdue, due soon and not started, or waiting on a late issue (`riskOf`). */
  atRisk: boolean;
}

export const NO_FILTERS: IssueFilters = {
  status: [], priority: [], assignee: [], label: [], project: [], due: null, hasSubIssues: false, blocked: false, atRisk: false,
};

/** The group and filter key of issues with no project, and of issues with no label. */
export const NO_PROJECT = '';
export const NO_LABEL = '';

/** What a view shows: its grouping, ordering and whether sub-issues have rows of their own. */
export interface DisplayOptions {
  grouping: Grouping;
  ordering: Ordering;
  showSubIssues: boolean;
}

export const DEFAULT_DISPLAY: DisplayOptions = { grouping: 'status', ordering: 'priority', showSubIssues: false };

/** The links and tasks every rule reads, indexed once per render. */
export interface IssueIndex {
  byId: Map<string, TodoItem>;
  /** The tasks that block a task, by its id. */
  blockers: Map<string, string[]>;
  /** The tasks a task blocks, by its id. */
  blocking: Map<string, string[]>;
  /** A parent's sub-issues, by its id. */
  children: Map<string, TodoItem[]>;
}

// ── Basics ────────────────────────────────────────────────────────

export function isOpen(task: Pick<TodoItem, 'status'>): boolean {
  return task.status !== 'completed' && task.status !== 'canceled';
}

/** Who an issue is for, as one key: `me`, `shodh` or `person:<name>`. */
export function assigneeKey(task: Pick<TodoItem, 'owner'>): string {
  const owner = task.owner;
  if (!owner || owner.kind === 'me') return 'me';
  if (owner.kind === 'shodh') return 'shodh';
  return `person:${(owner.ref ?? '').trim()}`;
}

/** The person's name of a `person:` assignee key, or null. */
export function personOf(key: string): string | null {
  return key.startsWith('person:') ? key.slice('person:'.length) : null;
}

function push<T>(map: Map<string, T[]>, key: string, value: T): void {
  const list = map.get(key);
  if (list) list.push(value);
  else map.set(key, [value]);
}

export function indexIssues(tasks: readonly TodoItem[], links: readonly IssueLink[]): IssueIndex {
  const byId = new Map<string, TodoItem>();
  for (const task of tasks) byId.set(task.id, task);
  const blockers = new Map<string, string[]>();
  const blocking = new Map<string, string[]>();
  for (const link of links) {
    if (link.kind !== 'blocks' || !byId.has(link.from) || !byId.has(link.to)) continue;
    push(blockers, link.to, link.from);
    push(blocking, link.from, link.to);
  }
  const children = new Map<string, TodoItem[]>();
  for (const task of tasks) {
    if (task.parentId && byId.has(task.parentId)) {
      push(children, task.parentId, task);
    }
  }
  return { byId, blockers, blocking, children };
}

/** The open issues that block `task`. */
export function openBlockers(task: Pick<TodoItem, 'id'>, index: IssueIndex): TodoItem[] {
  return (index.blockers.get(task.id) ?? [])
    .map(id => index.byId.get(id))
    .filter((t): t is TodoItem => t !== undefined && isOpen(t));
}

/** Blocked: an open issue still waits on another open one. */
export function isBlocked(task: TodoItem, index: IssueIndex): boolean {
  return isOpen(task) && openBlockers(task, index).length > 0;
}

/** A parent's sub-issues done (or canceled) of all. */
export function subIssueProgress(task: Pick<TodoItem, 'id'>, index: IssueIndex): { done: number; total: number } {
  const kids = index.children.get(task.id) ?? [];
  return { done: kids.filter(k => !isOpen(k)).length, total: kids.length };
}

// ── At risk (spec §9.2) ───────────────────────────────────────────

/** Why an issue is at risk; the row shows it. */
export type RiskReason =
  | { kind: 'overdue' }
  | { kind: 'dueSoon' }
  | { kind: 'blockerLate'; blocker: TodoItem }
  | { kind: 'blockerOverdue'; blocker: TodoItem };

/** Days before its due date an issue not started is at risk. */
export const DUE_SOON_DAYS = 2;

const DAY_MS = 86_400_000;

/** `YYYY-MM-DD` of `now`, local. */
export function dayKeyOf(now: Date): string {
  const p = (n: number) => String(n).padStart(2, '0');
  return `${now.getFullYear()}-${p(now.getMonth() + 1)}-${p(now.getDate())}`;
}

function dayNumber(key: string): number {
  const [y, m, d] = key.split('-').map(Number);
  return Date.UTC(y, m - 1, d) / DAY_MS;
}

/**
 * At risk, deterministic: overdue; due within two days and not started (Backlog or Todo); a
 * blocker not done and due after this issue; or a blocker overdue. The first that holds is
 * the reason. A closed issue is never at risk.
 */
export function riskOf(task: TodoItem, index: IssueIndex, now: Date): RiskReason | null {
  if (!isOpen(task)) return null;
  const today = dayNumber(dayKeyOf(now));
  const due = storedDayKey(task.dueDate);
  if (due !== null) {
    const left = dayNumber(due) - today;
    if (left < 0) return { kind: 'overdue' };
    if (left <= DUE_SOON_DAYS && (task.status === 'pending' || task.status === 'backlog')) return { kind: 'dueSoon' };
  }
  for (const blocker of openBlockers(task, index)) {
    const blockerDue = storedDayKey(blocker.dueDate);
    if (blockerDue === null) continue;
    if (dayNumber(blockerDue) < today) return { kind: 'blockerOverdue', blocker };
    if (due !== null && dayNumber(blockerDue) > dayNumber(due)) return { kind: 'blockerLate', blocker };
  }
  return null;
}

/** Why a project is at risk. */
export type ProjectRisk =
  | { kind: 'dueAfterTarget'; issue: TodoItem }
  | { kind: 'issuesAtRisk'; count: number };

/**
 * A project is at risk when it has a target date and an open issue is due after it, or an
 * open issue of it is at risk. Done and canceled projects are not at risk.
 */
export function projectRisk(
  project: Pick<ProjectSummary, 'id' | 'targetDate' | 'status'>,
  tasks: readonly TodoItem[],
  index: IssueIndex,
  now: Date,
): ProjectRisk | null {
  if (project.status === 'completed' || project.status === 'canceled') return null;
  const own = tasks.filter(t => t.projectId === project.id && isOpen(t));
  if (project.targetDate) {
    const target = dayNumber(project.targetDate.slice(0, 10));
    const late = own.find(t => {
      const due = storedDayKey(t.dueDate);
      return due !== null && dayNumber(due) > target;
    });
    if (late) return { kind: 'dueAfterTarget', issue: late };
  }
  const risky = own.filter(t => riskOf(t, index, now) !== null).length;
  return risky > 0 ? { kind: 'issuesAtRisk', count: risky } : null;
}

/** A project's progress from its issues' counts: done and canceled of all. Never stored. */
export function projectProgress(counts: Readonly<Record<string, number>>): { done: number; total: number } {
  let total = 0;
  for (const n of Object.values(counts)) total += n;
  return { done: (counts.completed ?? 0) + (counts.canceled ?? 0), total };
}

/** The projects list's order: by workspace (as given), then target date (none last), then name. */
export function sortProjects(projects: readonly ProjectSummary[], workspaceOrder: readonly string[]): ProjectSummary[] {
  const rank = (id: string) => {
    const i = workspaceOrder.indexOf(id);
    return i < 0 ? workspaceOrder.length : i;
  };
  return [...projects].sort((a, b) =>
    rank(a.workspaceId) - rank(b.workspaceId)
    || (a.targetDate ?? '9999').localeCompare(b.targetDate ?? '9999')
    || a.name.localeCompare(b.name));
}

// ── Views ─────────────────────────────────────────────────────────

/**
 * "Waiting on you": a Shodh issue blocked by an open issue of yours. Shodh's issues list
 * these first, since Shodh cannot go on until you do.
 */
export function waitsOnYou(task: TodoItem, index: IssueIndex): boolean {
  return assigneeKey(task) === 'shodh' && openBlockers(task, index).some(b => assigneeKey(b) === 'me');
}

/**
 * The issues of a rail view, in its own order:
 * - `my`: yours, open, by due date (none last);
 * - `shodh`: Shodh's, open, those waiting on you first;
 * - `all`: every issue, as stored.
 */
export function viewIssues(view: IssuesViewId, tasks: readonly TodoItem[], index: IssueIndex): TodoItem[] {
  if (view === 'my') {
    return orderIssues(tasks.filter(t => assigneeKey(t) === 'me' && isOpen(t)), 'due');
  }
  if (view === 'shodh') {
    const mine = tasks.filter(t => assigneeKey(t) === 'shodh' && isOpen(t));
    const waiting = mine.filter(t => waitsOnYou(t, index));
    const rest = mine.filter(t => !waitsOnYou(t, index));
    return [...waiting, ...rest];
  }
  return [...tasks];
}

/** A view's display options before any are chosen: My issues by due date (decision 2). */
export function defaultDisplayFor(view: string): DisplayOptions {
  return view === 'my' ? { ...DEFAULT_DISPLAY, ordering: 'due' } : DEFAULT_DISPLAY;
}

/**
 * A view's issues in the chosen order. Shodh's issues keep those waiting on you first under
 * any order, each part in that order.
 */
export function orderView(view: IssuesViewId | null, issues: readonly TodoItem[], ordering: Ordering, index: IssueIndex): TodoItem[] {
  const ordered = orderIssues(issues, ordering);
  if (view !== 'shodh') return ordered;
  const waiting = ordered.filter(t => waitsOnYou(t, index));
  return waiting.length === 0 ? ordered : [...waiting, ...ordered.filter(t => !waitsOnYou(t, index))];
}

// ── Filters ───────────────────────────────────────────────────────

/** Whether a stored due date falls in a window: overdue, this week (today to 6 days on), or none. */
export function inDueWindow(dueDate: string | null | undefined, window: DueWindow, now: Date): boolean {
  const due = storedDayKey(dueDate);
  if (window === 'none') return due === null;
  if (due === null) return false;
  const left = dayNumber(due) - dayNumber(dayKeyOf(now));
  return window === 'overdue' ? left < 0 : left >= 0 && left <= 6;
}

export function filterCount(filters: IssueFilters): number {
  return filters.status.length + filters.priority.length + filters.assignee.length + filters.label.length
    + filters.project.length + (filters.due ? 1 : 0) + (filters.hasSubIssues ? 1 : 0) + (filters.blocked ? 1 : 0)
    + (filters.atRisk ? 1 : 0);
}

/** The issues every chip lets through: within a chip any value, across chips all of them. */
export function filterIssues(tasks: readonly TodoItem[], filters: IssueFilters, index: IssueIndex, now: Date): TodoItem[] {
  if (filterCount(filters) === 0) return [...tasks];
  return tasks.filter(t =>
    (filters.status.length === 0 || filters.status.includes(t.status))
    && (filters.priority.length === 0 || filters.priority.includes(t.priority))
    && (filters.assignee.length === 0 || filters.assignee.includes(assigneeKey(t)))
    && (filters.label.length === 0 || (t.tags.length === 0 ? filters.label.includes(NO_LABEL) : t.tags.some(l => filters.label.includes(l))))
    && (filters.project.length === 0 || filters.project.includes(t.projectId ?? NO_PROJECT))
    && (filters.due === null || inDueWindow(t.dueDate, filters.due, now))
    && (!filters.hasSubIssues || (index.children.get(t.id)?.length ?? 0) > 0)
    && (!filters.blocked || isBlocked(t, index))
    && (!filters.atRisk || riskOf(t, index, now) !== null));
}

/** `filters` with `value` added to or removed from the chip `field`. */
export function toggleFilter(
  filters: IssueFilters,
  field: 'status' | 'priority' | 'assignee' | 'label' | 'project',
  value: string,
): IssueFilters {
  const current = filters[field];
  const next = current.includes(value) ? current.filter(v => v !== value) : [...current, value];
  return { ...filters, [field]: next };
}

// ── Ordering ──────────────────────────────────────────────────────

const PRIORITY_RANK = new Map<string, number>(PRIORITIES.map((p, i) => [p, i]));
const STATUS_RANK = new Map<string, number>(STATUSES.map((s, i) => [s, i]));

function rankOf(map: Map<string, number>, value: string): number {
  return map.get(value) ?? map.size;
}

/**
 * Issues in an order: priority (urgent first, none last), due (soonest first, none last),
 * updated or created (newest first), or manual (as stored). Ties keep the stored order.
 */
export function orderIssues(tasks: readonly TodoItem[], ordering: Ordering): TodoItem[] {
  if (ordering === 'manual') return [...tasks];
  // Each issue's sort keys are read once, not in every comparison.
  const keyed = tasks.map((task, stored) => ({
    task,
    stored,
    priority: rankOf(PRIORITY_RANK, task.priority),
    due: ordering === 'priority' || ordering === 'due' ? storedTime(task.dueDate) ?? Number.POSITIVE_INFINITY : 0,
    stamp: ordering === 'updated' ? task.updatedAt : ordering === 'created' ? task.createdAt : '',
  }));
  type Keyed = (typeof keyed)[number];
  const byDue = (a: Keyed, b: Keyed) => (a.due === b.due ? 0 : a.due < b.due ? -1 : 1);
  const by: (a: Keyed, b: Keyed) => number =
    ordering === 'priority' ? (a, b) => a.priority - b.priority || byDue(a, b)
      : ordering === 'due' ? byDue
        : (a, b) => (a.stamp === b.stamp ? 0 : a.stamp < b.stamp ? 1 : -1);
  return keyed.sort((a, b) => by(a, b) || a.stored - b.stored).map(k => k.task);
}

// ── Grouping ──────────────────────────────────────────────────────

export interface IssueGroup {
  /** `grouping:value`, unique in a list. */
  id: string;
  grouping: Grouping;
  /** The status, priority, assignee key, project id or label it groups; `''` for none. */
  value: string;
  issues: TodoItem[];
}

/** The values an issue is grouped under: one, except labels (each of its labels, or none). */
function groupValues(task: TodoItem, grouping: Grouping): string[] {
  switch (grouping) {
    case 'status': return [task.status];
    case 'priority': return [task.priority];
    case 'assignee': return [assigneeKey(task)];
    case 'project': return [task.projectId ?? NO_PROJECT];
    case 'label': return task.tags.length > 0 ? [...new Set(task.tags)] : [NO_LABEL];
  }
}

/** Group order: statuses and priorities in theirs, you then Shodh then people, names A-Z, none last. */
function compareGroups(grouping: Grouping, projectNames: ReadonlyMap<string, string>) {
  return (a: string, b: string): number => {
    if (grouping === 'status') return rankOf(STATUS_RANK, a) - rankOf(STATUS_RANK, b);
    if (grouping === 'priority') return rankOf(PRIORITY_RANK, a) - rankOf(PRIORITY_RANK, b);
    if (a === '' || b === '') return a === b ? 0 : a === '' ? 1 : -1;
    if (grouping === 'assignee') {
      const rank = (k: string) => (k === 'me' ? 0 : k === 'shodh' ? 1 : 2);
      return rank(a) - rank(b) || a.localeCompare(b);
    }
    if (grouping === 'project') return (projectNames.get(a) ?? a).localeCompare(projectNames.get(b) ?? b);
    return a.localeCompare(b);
  };
}

/**
 * Issues in groups, each group's issues in the order given. With `showSubIssues` off, a
 * sub-issue whose parent is among `tasks` has no row of its own (the parent's row counts
 * it); a sub-issue whose parent is not shown keeps its row. Statuses and priorities show
 * every group, even empty, so a board has all its columns.
 */
export function groupIssues(
  tasks: readonly TodoItem[],
  grouping: Grouping,
  options: { showSubIssues: boolean; projectNames?: ReadonlyMap<string, string> },
): IssueGroup[] {
  const present = new Set(tasks.map(t => t.id));
  const shown = options.showSubIssues ? tasks : tasks.filter(t => !t.parentId || !present.has(t.parentId));
  const groups = new Map<string, TodoItem[]>();
  if (grouping === 'status') for (const s of STATUSES) groups.set(s, []);
  if (grouping === 'priority') for (const p of PRIORITIES) groups.set(p, []);
  for (const task of shown) {
    for (const value of groupValues(task, grouping)) {
      const list = groups.get(value);
      if (list) list.push(task);
      else groups.set(value, [task]);
    }
  }
  const order = compareGroups(grouping, options.projectNames ?? new Map());
  return [...groups.keys()].sort(order).map(value => ({
    id: `${grouping}:${value}`,
    grouping,
    value,
    issues: groups.get(value) ?? [],
  }));
}

// ── Rows ──────────────────────────────────────────────────────────

export type IssueRow =
  | { kind: 'group'; group: IssueGroup; collapsed: boolean }
  | { kind: 'issue'; issue: TodoItem; groupId: string };

/**
 * The rows a list draws: each group's header, then its issues unless collapsed. A list
 * skips empty groups (a board keeps them as columns).
 */
export function issueRows(groups: readonly IssueGroup[], collapsed: ReadonlySet<string>): IssueRow[] {
  const rows: IssueRow[] = [];
  for (const group of groups) {
    if (group.issues.length === 0) continue;
    const folded = collapsed.has(group.id);
    rows.push({ kind: 'group', group, collapsed: folded });
    if (!folded) for (const issue of group.issues) rows.push({ kind: 'issue', issue, groupId: group.id });
  }
  return rows;
}

/** The rows of `rows` drawn for a viewport: the visible ones and `overscan` either side. */
export function visibleRange(
  scrollTop: number,
  viewport: number,
  rowHeight: number,
  count: number,
  overscan: number,
): { start: number; end: number } {
  if (count === 0 || rowHeight <= 0) return { start: 0, end: 0 };
  const first = Math.max(0, Math.floor(scrollTop / rowHeight) - overscan);
  const last = Math.min(count, Math.ceil((scrollTop + viewport) / rowHeight) + overscan);
  return { start: first, end: Math.max(first, last) };
}

// ── Selection and movement ────────────────────────────────────────

/** The issue `step` rows from `current` among `ids` (the first when none is current). */
export function moveFocus(ids: readonly string[], current: string | null, step: number): string | null {
  if (ids.length === 0) return null;
  const at = current === null ? -1 : ids.indexOf(current);
  if (at < 0) return ids[step < 0 ? ids.length - 1 : 0];
  return ids[Math.min(ids.length - 1, Math.max(0, at + step))];
}

/** The selection after `Shift+J/K`: from the anchor to the newly focused issue. */
export function extendSelection(ids: readonly string[], anchor: string, focus: string): Set<string> {
  const a = ids.indexOf(anchor);
  const b = ids.indexOf(focus);
  if (a < 0 || b < 0) return new Set([focus]);
  const [lo, hi] = a < b ? [a, b] : [b, a];
  return new Set(ids.slice(lo, hi + 1));
}

/** The issue `KEY-12` names (case-insensitive), or null. */
export function issueByKey(tasks: readonly TodoItem[], key: string): TodoItem | null {
  const wanted = key.trim().toUpperCase();
  if (!/^[A-Z][A-Z0-9]{1,4}-\d+$/.test(wanted)) return null;
  return tasks.find(t => (t.key ?? '').toUpperCase() === wanted) ?? null;
}

// ── Display options, kept per view and workspace ──────────────────

/** The storage key of a view's display options in a workspace (or all of them). */
export function displayStorageKey(view: string, workspaceId: string | null): string {
  return `shodh.issues.display.${view}.${workspaceId ?? '*'}`;
}

/** Display options as stored, each field checked; anything unreadable is the default. */
export function parseDisplay(raw: string | null | undefined, fallback: DisplayOptions = DEFAULT_DISPLAY): DisplayOptions {
  if (!raw) return fallback;
  let value: unknown;
  try {
    value = JSON.parse(raw);
  } catch {
    return fallback;
  }
  if (typeof value !== 'object' || value === null) return fallback;
  const v = value as Record<string, unknown>;
  return {
    grouping: GROUPINGS.includes(v.grouping as Grouping) ? (v.grouping as Grouping) : fallback.grouping,
    ordering: ORDERINGS.includes(v.ordering as Ordering) ? (v.ordering as Ordering) : fallback.ordering,
    showSubIssues: typeof v.showSubIssues === 'boolean' ? v.showSubIssues : fallback.showSubIssues,
  };
}

/** The storage key of a view's filters in a workspace (or all of them). */
export function filtersStorageKey(view: string, workspaceId: string | null): string {
  return `shodh.issues.filters.${view}.${workspaceId ?? '*'}`;
}

/** Filters as stored, each chip checked; anything unreadable filters nothing. */
export function parseFilters(raw: string | null | undefined): IssueFilters {
  if (!raw) return NO_FILTERS;
  let value: unknown;
  try {
    value = JSON.parse(raw);
  } catch {
    return NO_FILTERS;
  }
  if (typeof value !== 'object' || value === null) return NO_FILTERS;
  const v = value as Record<string, unknown>;
  const strings = (x: unknown) => (Array.isArray(x) ? x.filter((s): s is string => typeof s === 'string') : []);
  return {
    status: strings(v.status).filter(s => (STATUSES as readonly string[]).includes(s)),
    priority: strings(v.priority).filter(p => (PRIORITIES as readonly string[]).includes(p)),
    assignee: strings(v.assignee),
    label: strings(v.label),
    project: strings(v.project),
    due: DUE_WINDOWS.includes(v.due as DueWindow) ? (v.due as DueWindow) : null,
    hasSubIssues: v.hasSubIssues === true,
    blocked: v.blocked === true,
    atRisk: v.atRisk === true,
  };
}
