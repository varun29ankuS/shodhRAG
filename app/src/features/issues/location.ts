/**
 * Where the issue views are: a rail view (My issues, Shodh's issues, All issues, optionally
 * narrowed to a workspace), the projects list, or a project's page; and the requests that
 * move them there from outside the view (the launch tour, a link in another view). A
 * request made before the view mounts waits for it.
 *
 * No React, so Node loads it.
 */
import type { Grouping, IssueFilters, IssuesViewId } from './model.ts';
import type { IssuesTarget } from '../agent/events.ts';

export type IssuesPlace =
  | { kind: 'view'; view: IssuesViewId; workspaceId: string | null }
  | { kind: 'projects'; workspaceId: string | null }
  | { kind: 'project'; projectId: string };

export const FIRST_PLACE: IssuesPlace = { kind: 'view', view: 'my', workspaceId: null };

/** A request to show a place, a layout, a grouping, filters or an issue. */
export interface IssuesRequest {
  seq: number;
  place?: IssuesPlace;
  layout?: 'list' | 'board';
  grouping?: Grouping;
  filters?: Partial<IssueFilters>;
  /** The issue to open on its page. */
  taskId?: string | null;
  /** Opens the daily review's strip, read again, over the issues shown (My issues from a project). */
  review?: boolean;
  /** The item to highlight once shown: the issue's row, the project, or the rail entry. */
  highlight?: IssuesHighlight;
}

/** An item the issue views mark with `agentItemKey(kind, id)`. */
export interface IssuesHighlight {
  kind: 'task' | 'project' | 'issues-view' | 'issues-workspace';
  id: string;
}

/**
 * What the assistant's `show_tasks` asks the issue views for: the place it names (a
 * project's page, the projects list, a view, a workspace's issues), the issue's page, and
 * what to highlight (the issue, else the project, else the rail entry). The daily review
 * (`view: 'review'`) opens over the issues already shown, and is itself highlighted.
 */
export function issuesRequestOf(target: IssuesTarget): Omit<IssuesRequest, 'seq'> {
  if (target.view === 'review') return { review: true, highlight: { kind: 'issues-view', id: 'review' } };
  let place: IssuesPlace | undefined;
  if (target.projectId) place = { kind: 'project', projectId: target.projectId };
  else if (target.view === 'projects') place = { kind: 'projects', workspaceId: target.workspaceId };
  else if (target.view) place = { kind: 'view', view: target.view, workspaceId: target.workspaceId };
  else if (target.workspaceId) place = { kind: 'view', view: 'all', workspaceId: target.workspaceId };
  const highlight: IssuesHighlight | undefined = target.taskId ? { kind: 'task', id: target.taskId }
    : target.projectId ? { kind: 'project', id: target.projectId }
      : target.workspaceId ? { kind: 'issues-workspace', id: target.workspaceId }
        : target.view ? { kind: 'issues-view', id: target.view }
          : undefined;
  return { place, taskId: target.taskId, highlight };
}

let seq = 0;
let pending: IssuesRequest | null = null;
const listeners = new Set<() => void>();

/** Asks the issue views to show something; shown at once if mounted, else when they mount. */
export function requestIssues(request: Omit<IssuesRequest, 'seq'>): void {
  seq += 1;
  pending = { ...request, seq };
  for (const listener of listeners) listener();
}

/** The request waiting, left for the issue views to take (Tasks reads its layout first). */
export function peekIssuesRequest(): IssuesRequest | null {
  return pending;
}

/** The request waiting, taken (so it is applied once). */
export function takeIssuesRequest(): IssuesRequest | null {
  const request = pending;
  pending = null;
  return request;
}

export function subscribeIssuesRequest(listener: () => void): () => void {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

/** Two places are the same place. */
export function samePlace(a: IssuesPlace, b: IssuesPlace): boolean {
  if (a.kind !== b.kind) return false;
  if (a.kind === 'project' && b.kind === 'project') return a.projectId === b.projectId;
  if (a.kind === 'view' && b.kind === 'view') return a.view === b.view && a.workspaceId === b.workspaceId;
  return a.kind === 'projects' && b.kind === 'projects' && a.workspaceId === b.workspaceId;
}

/** The key the display options and filters of a place are kept under. */
export function placeKey(place: IssuesPlace): { view: string; workspaceId: string | null } {
  if (place.kind === 'view') return { view: place.view, workspaceId: place.workspaceId };
  if (place.kind === 'project') return { view: `project-${place.projectId}`, workspaceId: null };
  return { view: 'projects', workspaceId: place.workspaceId };
}
