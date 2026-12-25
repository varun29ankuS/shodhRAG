/**
 * Where the agent asked the UI to go (`navigated` events with a target).
 *
 * `navigationFromEvent` validates the event (unknown target kinds or
 * malformed fields are dropped, keeping the plain view switch), and the
 * pending-target slot hands each target to the view that owns it: the view
 * may mount after the event (the tab switches first), so it takes the
 * target on mount and also listens for later ones.
 *
 * Pure apart from the module-level slot; type-only imports so Node's
 * strip-types test runner can load it.
 */

import type { NavigatedEvent, NavigationTarget } from './events';

export type TargetKind = NavigationTarget['kind'];

export interface AppNavigation {
  /** View id from the event (normalised by the caller). */
  view: string;
  focus: string | null;
  target: NavigationTarget | null;
  /** The item shown, in the user's words, at most `MAX_LABEL_CHARS`; null when unnamed. */
  label: string | null;
}

/** Longest item label shown (the backend clips to the same). */
export const MAX_LABEL_CHARS = 40;

/** `label` cut to `MAX_LABEL_CHARS`, with an ellipsis when cut. */
export function clipLabel(label: string): string {
  const chars = Array.from(label.trim());
  return chars.length <= MAX_LABEL_CHARS ? chars.join('') : `${chars.slice(0, MAX_LABEL_CHARS - 1).join('').trimEnd()}…`;
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function optString(value: unknown): string | null {
  return typeof value === 'string' && value.trim().length > 0 ? value : null;
}

function reqString(value: unknown): string | null {
  return optString(value);
}

function positiveInt(value: unknown): number | null {
  return typeof value === 'number' && Number.isInteger(value) && value > 0 ? value : null;
}

/** Tabs of a workspace page a target may open. */
const WORKSPACE_TABS: readonly string[] = ['overview', 'sources', 'chats', 'tasks', 'memory', 'visuals', 'results', 'tables'];

/** Sections of Settings a target may open (`SettingsView`; the Rust coverage test checks both agree). */
export const SETTINGS_SECTIONS: readonly string[] = ['models', 'search', 'tools', 'code', 'tables', 'general', 'appearance', 'notifications', 'phone', 'privacy', 'memory', 'data'];

/** Parts of the Library a target may open: the snippet shelf, the paper graph, a paper's page, a coding session (at a receipt), What's new. */
export const LIBRARY_SECTIONS: readonly string[] = ['snippets', 'graph', 'paper', 'recall', 'whats_new'];

/** The issue views a target may open (`show_tasks`; Rust's `ISSUE_VIEWS`). */
export const ISSUE_VIEWS = ['my', 'shodh', 'all', 'projects'] as const;
/** What a target may open in Tasks: those views, and today's review (`task_review`, the Inbox's Review). */
export const NAV_ISSUE_VIEWS = [...ISSUE_VIEWS, 'review'] as const;
type IssueViewName = (typeof NAV_ISSUE_VIEWS)[number];

/** Panes of an artifact a target may open (`open_artifact`). */
export const ARTIFACT_PANES: readonly string[] = ['preview', 'files', 'versions'];

/** A valid target, or null for anything malformed or unknown. */
export function parseTarget(value: unknown): NavigationTarget | null {
  if (!isRecord(value)) return null;
  switch (value.kind) {
    case 'document': {
      const path = reqString(value.path);
      if (!path) return null;
      const page = typeof value.page === 'number' && Number.isInteger(value.page) && value.page > 0 ? value.page : null;
      return { kind: 'document', path, page, passage: optString(value.passage) };
    }
    case 'calendar': {
      const date = optString(value.date);
      const taskId = optString(value.taskId);
      const eventId = optString(value.eventId);
      if (!date && !taskId && !eventId) return null;
      return {
        kind: 'calendar',
        date: date && /^\d{4}-\d{2}-\d{2}$/.test(date) ? date : null,
        taskId,
        eventId,
        // Events from older builds have no flag: they opened the sheet.
        highlightOnly: value.highlightOnly === true,
      };
    }
    case 'conversation': {
      const conversationId = reqString(value.conversationId);
      return conversationId ? { kind: 'conversation', conversationId } : null;
    }
    case 'audit': {
      const types = Array.isArray(value.types) ? value.types.filter((t): t is string => typeof t === 'string') : [];
      return {
        kind: 'audit',
        types,
        tool: optString(value.tool),
        from: optString(value.from),
        to: optString(value.to),
        text: optString(value.text),
        entryId: positiveInt(value.entryId),
      };
    }
    case 'source': {
      const sourceId = reqString(value.sourceId);
      return sourceId ? { kind: 'source', sourceId } : null;
    }
    case 'visual': {
      const visualId = reqString(value.visualId);
      const version = typeof value.version === 'number' && Number.isInteger(value.version) && value.version > 0 ? value.version : null;
      return visualId ? { kind: 'visual', visualId, version, highlightOnly: value.highlightOnly === true } : null;
    }
    case 'workspace': {
      const workspaceId = reqString(value.workspaceId);
      const tab = optString(value.tab);
      return workspaceId
        ? { kind: 'workspace', workspaceId, tab: tab && WORKSPACE_TABS.includes(tab) ? tab : null }
        : null;
    }
    case 'artifact': {
      const artifactId = reqString(value.artifactId);
      const version = typeof value.version === 'number' && Number.isInteger(value.version) && value.version > 0 ? value.version : null;
      const pane = optString(value.pane);
      return artifactId
        ? { kind: 'artifact', artifactId, version, pane: pane && ARTIFACT_PANES.includes(pane) ? pane : null }
        : null;
    }
    case 'code': {
      const workspaceId = reqString(value.workspaceId);
      const line = positiveInt(value.line);
      const endLine = positiveInt(value.endLine);
      const view = optString(value.view);
      return workspaceId
        ? {
            kind: 'code',
            workspaceId,
            conversationId: optString(value.conversationId),
            path: optString(value.path),
            line,
            endLine: line !== null && endLine !== null && endLine >= line ? endLine : line,
            view: view === 'file' || view === 'diff' ? view : null,
          }
        : null;
    }
    case 'review': {
      const reviewId = reqString(value.reviewId);
      return reviewId ? { kind: 'review', reviewId } : null;
    }
    case 'design_check': {
      const checkId = reqString(value.checkId);
      return checkId ? { kind: 'design_check', checkId } : null;
    }
    case 'setting': {
      const section = reqString(value.section);
      return section && SETTINGS_SECTIONS.includes(section)
        ? { kind: 'setting', section, item: optString(value.item) }
        : null;
    }
    case 'library': {
      const section = reqString(value.section);
      if (!section || !LIBRARY_SECTIONS.includes(section)) return null;
      const item = optString(value.item);
      // A paper page needs its paper.
      if (section === 'paper' && !item) return null;
      return { kind: 'library', section, item };
    }
    case 'status': {
      const part = reqString(value.part);
      return part ? { kind: 'status', part } : null;
    }
    case 'automation': {
      const automationId = reqString(value.automationId);
      return automationId ? { kind: 'automation', automationId, runId: optString(value.runId) } : null;
    }
    case 'issues': {
      const view = optString(value.view);
      const target = {
        kind: 'issues' as const,
        view: view && (NAV_ISSUE_VIEWS as readonly string[]).includes(view) ? (view as IssueViewName) : null,
        workspaceId: optString(value.workspaceId),
        projectId: optString(value.projectId),
        taskId: optString(value.taskId),
      };
      return target.view || target.workspaceId || target.projectId || target.taskId ? target : null;
    }
    default:
      return null;
  }
}

/** The navigation a `navigated` event asks for. */
export function navigationFromEvent(event: NavigatedEvent): AppNavigation {
  return {
    view: event.view,
    focus: optString(event.focus),
    // Events from older builds have no `target` key at all.
    target: parseTarget((event as { target?: unknown }).target ?? null),
    label: typeof event.label === 'string' && event.label.trim().length > 0 ? clipLabel(event.label) : null,
  };
}

type Listener = (target: NavigationTarget) => void;

const pending = new Map<TargetKind, NavigationTarget>();
const listeners = new Set<Listener>();

/** Hand `target` to its view: listeners now, or the view when it mounts. */
export function publishTarget(target: NavigationTarget): void {
  pending.set(target.kind, target);
  for (const listener of listeners) listener(target);
}

/** Take (and clear) the pending target of `kind`, if any. */
export function takeTarget<K extends TargetKind>(kind: K): Extract<NavigationTarget, { kind: K }> | null {
  const target = pending.get(kind);
  if (!target) return null;
  pending.delete(kind);
  return target as Extract<NavigationTarget, { kind: K }>;
}

/** The pending target of `kind`, left pending for its owner. */
export function peekTarget<K extends TargetKind>(kind: K): Extract<NavigationTarget, { kind: K }> | null {
  const target = pending.get(kind);
  return target ? (target as Extract<NavigationTarget, { kind: K }>) : null;
}

/** Listen for targets; returns the unsubscribe function. */
export function subscribeTargets(listener: Listener): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}
