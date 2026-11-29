/**
 * The line at the foot of a task's or an event's sheet: when it was made, and when it
 * was last changed, only if it was (a save in the same minute it was made is not an
 * edit). Short enough for one line: a time today, a day and month this year, the year
 * only before it. Pure (tested in tests/sheetStamps.test.ts).
 */
import { formatDate } from '../../i18n/format.ts';

/** `iso` in a few characters, against `now`: "3:40 AM", "29 Nov", "29 Nov 2025". */
export function shortStamp(iso: string, now: Date): string | null {
  const at = new Date(iso);
  if (Number.isNaN(at.getTime())) return null;
  if (at.toDateString() === now.toDateString()) return formatDate(at, { hour: 'numeric', minute: '2-digit' });
  if (at.getFullYear() === now.getFullYear()) return formatDate(at, { day: 'numeric', month: 'short' });
  return formatDate(at, { day: 'numeric', month: 'short', year: 'numeric' });
}

/** The minute `iso` falls in, or null for no time. */
function minuteOf(iso: string): number | null {
  const ms = new Date(iso).getTime();
  return Number.isNaN(ms) ? null : Math.floor(ms / 60_000);
}

/** "Created 29 Nov", with " · Edited 3:52 AM" only after a real change. */
export function stampLine(createdAt: string, updatedAt: string | null | undefined, now: Date): string | null {
  const created = shortStamp(createdAt, now);
  if (!created) return null;
  const edited = updatedAt && minuteOf(updatedAt) !== null && minuteOf(updatedAt) !== minuteOf(createdAt)
    ? shortStamp(updatedAt, now)
    : null;
  return edited ? `Created ${created} · Edited ${edited}` : `Created ${created}`;
}
