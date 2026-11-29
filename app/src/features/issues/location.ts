/**
 * Where the issue views are: a rail view (My issues, Shodh's issues, All issues, optionally
 * narrowed to a workspace), the projects list, or a project's page; and the requests that
 * move them there from outside the view (the launch tour, a link in another view). A
 * request made before the view mounts waits for it.
 *
 * No React, so Node loads it.
 */
import type { Grouping, IssueFilters, IssuesViewId } from './model.ts';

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
