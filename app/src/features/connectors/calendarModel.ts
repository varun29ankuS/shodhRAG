/**
 * Linked calendars, from the status the backend sends
 * (`app/src-tauri/src/connectors/calendar.rs`): words and rules. Pure, so `node --test`
 * loads it (`app/tests/calendarConnector.test.ts`).
 */
import type { Pill } from './slackModel.ts';
import { tr } from '../../i18n/tr.ts';
import { formatDate } from '../../i18n/format.ts';

export const CALENDAR_STATUS_EVENT = 'connectors-calendar-status';

export const CALENDAR_COLOURS = ['blue', 'green', 'amber', 'rose', 'violet', 'teal'] as const;
export type CalendarColour = (typeof CALENDAR_COLOURS)[number];

/** Each colour, readable as a dot or an edge on light and dark. */
export const COLOUR_VALUE: Record<CalendarColour, string> = {
  blue: '#4f8ef7',
  green: '#3a9d63',
  amber: '#c98a1b',
  rose: '#d6577a',
  violet: '#8a6ff0',
  teal: '#2a9aa3',
};

export function colourName(colour: CalendarColour): string {
  switch (colour) {
    case 'blue':
      return tr('connectors.calendar.colourBlue');
    case 'green':
      return tr('connectors.calendar.colourGreen');
    case 'amber':
      return tr('connectors.calendar.colourAmber');
    case 'rose':
      return tr('connectors.calendar.colourRose');
    case 'violet':
      return tr('connectors.calendar.colourViolet');
    case 'teal':
      return tr('connectors.calendar.colourTeal');
  }
}

/** Minutes before the start a reminder can come; `null` is off. */
export const REMINDERS: readonly (number | null)[] = [null, 5, 10, 15, 30, 60];

/** Why a calendar could not be read (`FeedError`). */
export type ProblemKind =
  | 'offline'
  | 'timeout'
  | 'addressRefused'
  | 'addressMissing'
  | 'busy'
  | 'tooLarge'
  | 'notACalendar'
  | 'damaged'
  | 'blocked';

export interface CalendarView {
  id: string;
  name: string;
  colour: CalendarColour;
  host: string;
  remindMinutes: number | null;
  updated: string | null;
  problem: { kind: ProblemKind; text: string } | null;
  unread: number;
}

/** What the page shows. The address is never part of it. */
export interface CalendarStatus {
  localOnly: boolean;
  calendars: CalendarView[];
}

/** The problems only a new address solves; the others solve themselves or by Refresh. */
export function needsAddress(kind: ProblemKind): boolean {
  return kind === 'addressRefused' || kind === 'addressMissing' || kind === 'notACalendar' || kind === 'blocked';
}

export function calendarPill(status: CalendarStatus): Pill {
  const { calendars, localOnly } = status;
  if (calendars.length === 0) {
    return { kind: 'not_connected', tone: 'neutral', label: tr('connectors.calendar.notLinked'), reason: null, team: null };
  }
  const team = calendars.length === 1 ? tr('connectors.calendar.countOne') : tr('connectors.calendar.countMany', { count: calendars.length });
  if (localOnly) return { kind: 'off', tone: 'neutral', label: tr('connectors.calendar.paused'), reason: tr('connectors.page.localOnly'), team };
  const failing = calendars.find(c => c.problem);
  if (failing?.problem) {
    return {
      kind: 'attention',
      tone: 'warning',
      label: needsAddress(failing.problem.kind) ? tr('connectors.calendar.newAddressNeeded') : tr('connectors.calendar.notUpdated'),
      reason: failing.name,
      team,
    };
  }
  return { kind: 'connected', tone: 'ok', label: tr('connectors.calendar.linked'), reason: null, team };
}

export function calendarTileAction(status: CalendarStatus): 'Connect' | 'Manage' {
  return status.calendars.length === 0 ? 'Connect' : 'Manage';
}

/** "Updated 10:20", with the date when that was another day. */
export function updatedText(updated: string | null, now: number): string {
  if (!updated) return tr('connectors.page.notUpdatedYet');
  const at = new Date(updated);
  const today = at.toDateString() === new Date(now).toDateString();
  const time = formatDate(at, today ? { hour: 'numeric', minute: '2-digit' } : { day: 'numeric', month: 'short', hour: 'numeric', minute: '2-digit' });
  return tr('connectors.page.updatedAt', { time });
}

export function unreadText(unread: number): string {
  return unread === 1 ? tr('connectors.calendar.unreadOne') : tr('connectors.calendar.unreadMany', { count: unread });
}

/** The oldest of the calendars' updates: what is on screen is at least that current. */
export function oldestUpdate(calendars: readonly CalendarView[]): string | null {
  const times = calendars.map(c => c.updated);
  if (times.length === 0 || times.includes(null)) return null;
  return (times as string[]).reduce((a, b) => (Date.parse(a) <= Date.parse(b) ? a : b));
}

export function reminderLabel(minutes: number | null): string {
  if (minutes === null) return tr('connectors.calendar.reminderOff');
  return minutes === 60 ? tr('connectors.calendar.reminderHour') : tr('connectors.calendar.reminderMinutes', { minutes });
}

/** The services the setup explains; every other one with an iCal link works the same way. */
export const SERVICES = ['google', 'outlook', 'icloud', 'other'] as const;
export type Service = (typeof SERVICES)[number];

export interface ServiceGuide {
  name: string;
  /** Where the address is, step by step. */
  steps: string[];
  /** The page to start on. */
  url: string | null;
}

export function serviceGuide(service: Service): ServiceGuide {
  switch (service) {
    case 'google':
      return {
        name: tr('connectors.calendar.google'),
        steps: [tr('connectors.calendar.googleStep1'), tr('connectors.calendar.googleStep2'), tr('connectors.calendar.googleStep3')],
        url: 'https://calendar.google.com/calendar/u/0/r/settings',
      };
    case 'outlook':
      return {
        name: tr('connectors.calendar.outlook'),
        steps: [tr('connectors.calendar.outlookStep1'), tr('connectors.calendar.outlookStep2'), tr('connectors.calendar.outlookStep3')],
        url: 'https://outlook.live.com/calendar/0/options/calendar/SharedCalendars',
      };
    case 'icloud':
      return {
        name: tr('connectors.calendar.icloud'),
        steps: [tr('connectors.calendar.icloudStep1'), tr('connectors.calendar.icloudStep2'), tr('connectors.calendar.icloudStep3')],
        url: 'https://www.icloud.com/calendar',
      };
    case 'other':
      return { name: tr('connectors.calendar.other'), steps: [tr('connectors.calendar.otherStep1'), tr('connectors.calendar.otherStep2')], url: null };
  }
}
