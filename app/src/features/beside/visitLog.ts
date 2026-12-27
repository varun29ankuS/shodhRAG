/**
 * What Shodh remembers of its visits: when the last one was, what it said, and what the user
 * sent it home with ("Not now"), which holds until the local day ends. The last visit and the
 * day's "Not now" are kept over a restart; what was said is not, as nothing from before a
 * start is gone through again (`visit.ts`).
 *
 * Pure: Node's tests load it (`app/tests/besideVisit.test.ts`).
 */
import type { InboxItem } from '../inbox/model.ts';
import { dayKey } from '../tasks/calendarGrid.ts';
import type { Moment } from './visit.ts';

export interface VisitLog {
  readonly lastVisitAt: number | null;
  readonly visited: ReadonlySet<string>;
  /** The local day of the "Not now"s, and the ids of their items. */
  readonly home: { readonly day: string; readonly ids: ReadonlySet<string> };
  /** It asked an empty Library's user for their folder, which it does once. */
  readonly folderAsked: boolean;
}

export const NO_VISITS: VisitLog = { lastVisitAt: null, visited: new Set(), home: { day: '', ids: new Set() }, folderAsked: false };

const today = (now: number) => dayKey(new Date(now));

/** Shodh sets out to say `item`. */
export function visitBegan(log: VisitLog, item: Pick<InboxItem, 'id'>, now: number): VisitLog {
  return { ...log, lastVisitAt: now, visited: new Set(log.visited).add(item.id) };
}

/** Shodh sets out to ask for the folder: turned back on its way it has not asked, and rests as after a visit. */
export function folderSought(log: VisitLog, now: number): VisitLog {
  return { ...log, lastVisitAt: now };
}

/** The question for the folder is before the user. */
export function folderAsked(log: VisitLog, now: number): VisitLog {
  return { ...log, lastVisitAt: now, folderAsked: true };
}

/** The item `id` was before the user where they were, and is not gone to: no visit, so no rest after it. */
export function saidHere(log: VisitLog, id: string): VisitLog {
  return log.visited.has(id) ? log : { ...log, visited: new Set(log.visited).add(id) };
}

/** "Not now" on `item`: nothing about it for the rest of the day; after that it may be said once more. */
export function notNow(log: VisitLog, item: Pick<InboxItem, 'id'>, now: number): VisitLog {
  const visited = new Set(log.visited);
  visited.delete(item.id);
  const day = today(now);
  return { ...log, visited, home: { day, ids: new Set(log.home.day === day ? log.home.ids : []).add(item.id) } };
}

/** What {@link Moment} needs of the log. */
export function remembered(log: VisitLog, now: number): Pick<Moment, 'lastVisitAt' | 'visited' | 'sentHome'> {
  return { lastVisitAt: log.lastVisitAt, visited: log.visited, sentHome: log.home.day === today(now) ? log.home.ids : new Set() };
}

/** The log as it is stored. */
export function writeVisitLog(log: VisitLog): string {
  return JSON.stringify({ lastVisitAt: log.lastVisitAt, day: log.home.day, sentHome: [...log.home.ids], folderAsked: log.folderAsked });
}

/** The log as it was stored; what cannot be read is nothing remembered. */
export function readVisitLog(text: string | null): VisitLog {
  let stored: unknown;
  try {
    stored = JSON.parse(text ?? 'null');
  } catch {
    return NO_VISITS;
  }
  if (typeof stored !== 'object' || stored === null) return NO_VISITS;
  const { lastVisitAt, day, sentHome, folderAsked } = stored as Record<string, unknown>;
  const ids = Array.isArray(sentHome) ? sentHome.filter((id): id is string => typeof id === 'string') : [];
  return {
    ...NO_VISITS,
    lastVisitAt: typeof lastVisitAt === 'number' ? lastVisitAt : null,
    home: { day: typeof day === 'string' ? day : '', ids: new Set(ids) },
    folderAsked: folderAsked === true,
  };
}
