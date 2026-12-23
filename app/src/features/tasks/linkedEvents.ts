/**
 * Events of linked calendars in the month grid (`linked_calendar_events`): which days they
 * are on and how their time reads. Pure (`app/tests/calendarConnector.test.ts`).
 */
import { formatDate } from '../../i18n/format.ts';
import { tr } from '../../i18n/tr.ts';
import type { CalendarColour } from '../connectors/calendarModel.ts';
import { addDays, dayKey } from './calendarGrid.ts';

export interface LinkedEvent {
  id: string;
  calendarId: string;
  calendar: string;
  colour: CalendarColour;
  title: string;
  /** Local: `2026-06-01T09:00`, or `2026-06-01` for whole days. */
  start: string;
  end: string;
  allDay: boolean;
  firstDay: string;
  lastDay: string;
  place: string;
  description: string;
  link: string | null;
  people: string[];
  busy: boolean;
  tentative: boolean;
  repeats: boolean;
  zoneUnknown: boolean;
}

function dateOf(key: string): Date {
  const [y, m, d] = key.split('-').map(Number);
  return new Date(y, m - 1, d);
}

/** Every event under each day it is on, from `first` to `last`: whole days first, then by start. */
export function linkedByDay(events: readonly LinkedEvent[], first: string, last: string): Map<string, LinkedEvent[]> {
  const map = new Map<string, LinkedEvent[]>();
  const ordered = [...events].sort((a, b) => Number(b.allDay) - Number(a.allDay) || a.start.localeCompare(b.start));
  for (const event of ordered) {
    const until = event.lastDay < last ? event.lastDay : last;
    for (let day = event.firstDay > first ? event.firstDay : first; day <= until; day = dayKey(addDays(dateOf(day), 1))) {
      const list = map.get(day);
      if (list) list.push(event);
      else map.set(day, [event]);
    }
  }
  return map;
}

function clock(local: string): string {
  return formatDate(new Date(local), { hour: 'numeric', minute: '2-digit' });
}

/** When the event is, on `day`: "All day", "9:00 – 10:00", "From 22:00", "Until 02:00". */
export function linkedTime(event: LinkedEvent, day: string): string {
  if (event.allDay || (event.firstDay < day && event.lastDay > day)) return tr('tasks.linked.allDay');
  if (event.firstDay === event.lastDay) {
    return event.start === event.end ? clock(event.start) : `${clock(event.start)} – ${clock(event.end)}`;
  }
  return event.firstDay === day ? tr('tasks.linked.from', { time: clock(event.start) }) : tr('tasks.linked.until', { time: clock(event.end) });
}

/** The start's time on the day it starts, for a chip; nothing for whole days. */
export function linkedChipTime(event: LinkedEvent, day: string): string {
  return event.allDay || event.firstDay !== day ? '' : clock(event.start);
}
