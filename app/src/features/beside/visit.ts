/**
 * What Shodh comes to say, when, and where it stands to say it. What there is to say is the
 * Inbox's: its notices and its approvals, with their own words and answers. The rest of the
 * Inbox (memory suggestions, reminders, work in the background) waits under the bell.
 *
 * Pure: Node's tests load it (`app/tests/besideVisit.test.ts`). What was said before and what
 * the user sent home are remembered in `visitLog.ts`.
 */
import { tr } from '../../i18n/tr.ts';
import { agentItemKey } from '../../lib/agentItem.ts';
import { normalizeViewTab } from '../../lib/viewTabs.ts';
import type { ViewTab } from '../../lib/viewTabs.ts';
import { parseTarget } from '../agent/navigation.ts';
import type { InboxItem, InboxLink } from '../inbox/model.ts';
import { evidenceLink, lineUnder, noticeOf, noticeWords, whenWords } from '../notices/model.ts';
import type { Arrival, Evidence, Notice } from '../notices/model.ts';
import { dayKey } from '../tasks/calendarGrid.ts';
import { eventMark, fileMark, folderMarksOf } from './marks.ts';

export type { Arrival } from '../notices/model.ts';

/** The shortest time between two visits, but for what cannot wait ({@link Visit.urgent}). */
export const VISIT_GAP_MS = 15 * 60_000;

/**
 * Where Shodh stands. `keys` are `data-agent-item` marks, the best first: it goes to the first
 * that is drawn and in sight. The last is always the page's entry in the sidebar
 * (`view:…`): when that is the one, the item is on another page, or on this one but not drawn,
 * and "Show me" goes there. `view` is the page of `Visit.link`. `home`: nothing in the
 * app shows it, and it is said from the corner.
 */
export type Anchor = { kind: 'item'; keys: string[]; view: ViewTab } | { kind: 'home' };

export interface Visit {
  item: InboxItem;
  /** One line. */
  line: string;
  /**
   * What has to be read before the answer, to be shown under the line: what an automation
   * would do, when and where it would run; what the Inbox says of an approval. Of a brief,
   * its line. It may have line breaks.
   */
  more: string | null;
  anchor: Anchor;
  /** What "Show me" opens (`openLink`); null when nothing in the app shows it. */
  link: InboxLink | null;
  /** An approval, or a meeting about to start: it does not wait for {@link VISIT_GAP_MS}. */
  urgent: boolean;
}

export interface Moment {
  now: number;
  /** When this window opened: what waited before then is not gone through one by one. */
  startedAt: number;
  view: ViewTab;
  typing: boolean;
  /** Talking, dragging, a dialog or a menu open, a document at full size, an answer spoken, a visit under way. */
  busy: boolean;
  hidden: boolean;
  arrival: Arrival;
  /** `NoticePrefs.prepMinutes`: a meeting this near is about to start. */
  prepMinutes: number;
  lastVisitAt: number | null;
  /** Ids of items said once already. */
  visited: ReadonlySet<string>;
  /** Ids of items the user answered "Not now" today. An item's id is its subject's. */
  sentHome: ReadonlySet<string>;
}

/** Waits for the user's yes: a step of an answer, or what an automation would change. */
function isApproval(item: InboxItem): boolean {
  return item.kind === 'approval' || (item.kind === 'automation' && typeof item.data.approvalId === 'string');
}

/** When the meeting a notice is about starts; null for what is about none. */
function startOf(notice: Notice | null): number | null {
  const facts = notice?.facts;
  return facts?.kind === 'meeting_prep' || facts?.kind === 'clash' ? Date.parse(facts.startsAt) : null;
}

/** Whether there is still something to say about `item`: it waits, and its meeting has not begun. */
function isWorthSaying(item: InboxItem, now: number): boolean {
  if (item.status !== 'needs_you') return false;
  if (isApproval(item)) return true;
  const notice = noticeOf(item);
  const start = startOf(notice);
  return notice !== null && (start === null || start > now);
}

/** Marks of what `link` shows, and less exact ones, to be used when none of the first is drawn. */
interface Marks {
  view: ViewTab;
  exact: string[];
  near: string[];
}

function dayMark(at: string | number): string[] {
  const date = new Date(at);
  return Number.isNaN(date.getTime()) ? [] : [agentItemKey('day', dayKey(date))];
}

function marksOfLink(link: InboxLink): Marks | null {
  const view = normalizeViewTab(link.view);
  if (!view) return null;
  const marks: Marks = { view, exact: [], near: [] };
  const target = parseTarget(link.target);
  switch (target?.kind) {
    case 'calendar':
      if (target.eventId) marks.exact.push(eventMark(target.eventId));
      if (target.taskId) marks.exact.push(agentItemKey('task', target.taskId));
      if (target.date) marks.near.push(agentItemKey('day', target.date));
      break;
    case 'issues':
      if (target.taskId) marks.exact.push(agentItemKey('task', target.taskId));
      break;
    case 'automation':
      marks.exact.push(agentItemKey('automation', target.automationId));
      break;
    case 'document':
      marks.exact.push(fileMark(target.path));
      marks.near.push(...folderMarksOf(target.path));
      break;
    default:
      break;
  }
  return marks;
}

function marksOfEvidence(evidence: Evidence): Marks | null {
  const link = evidenceLink(evidence);
  const marks = link && marksOfLink(link);
  // A linked calendar's event has no target of its own, only its day; its row has a mark.
  if (marks && evidence.kind === 'event' && evidence.parent) marks.exact.push(eventMark(evidence.id, evidence.parent));
  return marks;
}

/** What "Show me" opens for `item`: its own link, or the first thing it rests on that has one. */
function linkOf(item: InboxItem, notice: Notice | null): InboxLink | null {
  return item.link ?? notice?.evidence.map(evidenceLink).find(link => link !== null) ?? null;
}

function anchorOf(link: InboxLink | null, notice: Notice | null, at: Pick<Moment, 'view' | 'now'>): Anchor {
  const about = link && marksOfLink(link);
  if (!about) return { kind: 'home' };
  // The brief is about the day, not about the first thing in it.
  const found = notice?.facts.kind === 'morning_brief'
    ? [{ view: about.view, exact: dayMark(at.now), near: [] }]
    : [about, ...(notice?.evidence ?? []).map(marksOfEvidence)];
  const here = found.filter((marks): marks is Marks => marks !== null && marks.view === at.view);
  const keys = [...here.flatMap(m => m.exact), ...here.flatMap(m => m.near), agentItemKey('view', about.view)];
  return { kind: 'item', keys: [...new Set(keys)], view: about.view };
}

/** {@link Visit.more}: the same words as the Inbox's row (`NoticeDetails`). */
function moreOf(item: InboxItem, notice: Notice | null, now: number): string | null {
  if (!notice) return item.detail;
  if (notice.facts.kind !== 'suggested_automation') return lineUnder(notice.facts);
  const runsOn = notice.runsOn === 'laptop' ? tr('shell.notices.thisComputer') : notice.runsOn === 'no_model' ? tr('shell.notices.needsLocalModel') : null;
  return `${notice.facts.instruction}\n${[whenWords(notice.facts, now), runsOn].filter(Boolean).join(' · ')}`;
}

function visitOf(item: InboxItem, at: Moment): Visit {
  const notice = noticeOf(item);
  const link = linkOf(item, notice);
  const words = notice && noticeWords(notice.facts, at.now);
  const start = startOf(notice);
  return {
    item,
    line: words ? [words.title, words.detail].filter(Boolean).join(' · ') : item.title,
    more: moreOf(item, notice, at.now),
    anchor: anchorOf(link, notice, at),
    link,
    urgent: isApproval(item) || (start !== null && start - at.now <= at.prepMinutes * 60_000),
  };
}

/**
 * What waited when the window opened was there to be seen before, and stays under the bell: but
 * for a meeting about to start, and a step an answer waits with. An automation's changes may
 * have waited for days.
 */
function isNews({ item, urgent }: Visit, startedAt: number): boolean {
  return Date.parse(item.createdAt) >= startedAt || (urgent && item.kind !== 'automation');
}

/**
 * What there is to say and was not said yet, the first to say first. `items` are those the
 * Inbox shows (`useInbox().items`): one that was answered, dismissed or withdrawn is not among
 * them. An approval comes first, then the meeting that starts soonest, then the Inbox's order.
 *
 * With the arrival `wait` this is what the corner counts, and what it says when called.
 */
export function toSay(items: readonly InboxItem[], at: Moment): Visit[] {
  const rank = (visit: Visit) => (isApproval(visit.item) ? -Infinity : visit.urgent ? startOf(noticeOf(visit.item)) ?? Infinity : Infinity);
  return items
    .filter(item => !at.visited.has(item.id) && !at.sentHome.has(item.id) && isWorthSaying(item, at.now))
    .map(item => visitOf(item, at))
    .filter(visit => isNews(visit, at.startedAt))
    .map(visit => ({ visit, rank: rank(visit) }))
    .sort((a, b) => (a.rank === b.rank ? 0 : a.rank - b.rank))
    .map(({ visit }) => visit);
}

/** The end of the rest after a visit; null when it does not rest. A clock set back does not silence it until the old time comes again. */
export function restsUntil(at: Pick<Moment, 'now' | 'lastVisitAt'>): number | null {
  if (at.lastVisitAt === null || at.now < at.lastVisitAt || at.now - at.lastVisitAt >= VISIT_GAP_MS) return null;
  return at.lastVisitAt + VISIT_GAP_MS;
}

/**
 * The one thing to go and say now, or null. On Ask there is no visit: the conversation is
 * there, with its own approvals.
 */
export function nextVisit(items: readonly InboxItem[], at: Moment): Visit | null {
  if (at.arrival === 'wait' || at.typing || at.busy || at.hidden || at.view === 'ask') return null;
  const rests = restsUntil(at) !== null;
  return toSay(items, at).find(visit => visit.urgent || !rests) ?? null;
}

/**
 * When `nextVisit` may have another answer by the clock alone: the rest ends, a meeting is
 * about to start, or the day of a "Not now" is over. Null when nothing waits for a time.
 */
export function nextChange(items: readonly InboxItem[], at: Moment): number | null {
  const times: number[] = [];
  const rest = restsUntil(at);
  for (const item of items) {
    if (at.visited.has(item.id) || !isWorthSaying(item, at.now)) continue;
    if (at.sentHome.has(item.id)) {
      const day = new Date(at.now);
      times.push(new Date(day.getFullYear(), day.getMonth(), day.getDate() + 1).getTime());
      continue;
    }
    const start = startOf(noticeOf(item));
    if (start !== null) times.push(start - at.prepMinutes * 60_000);
    if (rest !== null && isNews(visitOf(item, at), at.startedAt)) times.push(rest);
  }
  const later = times.filter(time => time > at.now);
  return later.length > 0 ? Math.min(...later) : null;
}

/** `visit` seen from another page than it was made on: where it would stand there. */
export function seenFrom(visit: Visit, at: Pick<Moment, 'view' | 'now'>): Visit {
  return { ...visit, anchor: anchorOf(visit.link, noticeOf(visit.item), at) };
}

/**
 * Whether `visit`, under way or with its bubble open, still has something to say: its item is
 * among `items` as they are shown now. When not, Shodh goes home and gives no answer.
 */
export function stillStands(visit: Visit, items: readonly InboxItem[], now: number): boolean {
  const item = items.find(i => i.id === visit.item.id);
  return item !== undefined && isWorthSaying(item, now);
}
