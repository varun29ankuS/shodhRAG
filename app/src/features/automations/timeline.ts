/**
 * An automation on the calendar: the eight days every row's line covers (two back, today,
 * five ahead), where its runs fall on it, and when it runs, in words written with the
 * user's own clock ("Mon 8:00 AM").
 *
 * The next run is the backend's (`nextDueAt`). The ones after it, and those of a schedule
 * still being edited, follow the engine's rules (`engine/schedule.rs`): a local time each
 * day; a time the clocks skip is the first minute after the gap; one that happens twice is
 * its first; every few hours counts real hours from a fixed instant.
 *
 * Pure (no React, no Tauri), so `node --test` loads it (`app/tests/automationsTimeline.test.ts`).
 */
import { formatDate } from '../../i18n/format.ts';
import { WEEK_DAYS, WEEK_DAY_LABELS, runOutcome } from './model.ts';
import type { Run, Schedule } from './model.ts';

export const PAST_DAYS = 2;
export const SHOWN_DAYS = 8;
const DAY_MS = 86_400_000;
const HOUR_MS = 3_600_000;
const MINUTE_MS = 60_000;
/** The most dates walked to find a calendar schedule's next time (`MAX_DAYS_AHEAD`). */
const MAX_DAYS_AHEAD = 800;
/** Closer together than this (in % of the line), marks run into each other. */
const MIN_GAP = 2.6;
/** Repeats more often than this are drawn as a dotted line, not one mark each. */
const STREAM_BELOW_HOURS = 4;

/** Midnight at the start of the day of `ms`, `days` days later, in the user's zone. */
export function midnight(ms: number, days = 0): number {
  const d = new Date(ms);
  return new Date(d.getFullYear(), d.getMonth(), d.getDate() + days).getTime();
}

/** How many calendar days `ms` is after `now`'s day (a day the clocks change is still one). */
function daysFrom(now: number, ms: number): number {
  return Math.round((midnight(ms) - midnight(now)) / DAY_MS);
}

/** The first moment the line shows. */
export function windowStart(now: number): number {
  return midnight(now, -PAST_DAYS);
}

/** Where `ms` falls on the line starting at `start`, in percent: every day is one column. */
export function position(ms: number, start: number): number {
  const day = midnight(ms);
  const within = (ms - day) / (midnight(ms, 1) - day);
  return ((daysFrom(start, ms) + within) * 100) / SHOWN_DAYS;
}

/** The instant of `HH:MM` on the day of `day`, or null when it is not a time. */
function timeOn(day: number, at: string): number | null {
  const m = /^([01]\d|2[0-3]):([0-5]\d)$/.exec(at);
  if (!m) return null;
  const wanted = Number(m[1]) * 60 + Number(m[2]);
  const d = new Date(day);
  let ms = new Date(d.getFullYear(), d.getMonth(), d.getDate(), Number(m[1]), Number(m[2])).getTime();
  // Skipped by the clocks: JavaScript lands as far past the gap as the time was into it.
  const minutes = (t: number) => new Date(t).getHours() * 60 + new Date(t).getMinutes();
  if (minutes(ms) !== wanted) while (minutes(ms - MINUTE_MS) > wanted) ms -= MINUTE_MS;
  return ms;
}

function fallsOn(schedule: Exclude<Schedule, { kind: 'once' } | { kind: 'every_hours' }>, day: number): boolean {
  const d = new Date(day);
  const weekday = (d.getDay() + 6) % 7;
  switch (schedule.kind) {
    case 'daily':
      return true;
    case 'weekdays':
      return weekday < 5;
    case 'weekly':
      return schedule.days.includes(WEEK_DAYS[weekday]);
    case 'monthly': {
      const last = new Date(d.getFullYear(), d.getMonth() + 1, 0).getDate();
      return d.getDate() === (schedule.day === 'last' ? last : Math.min(schedule.day, last));
    }
  }
}

/** The first time of `schedule` strictly after `after`, or null when there is none. */
export function nextAfter(schedule: Schedule, after: number): number | null {
  if (schedule.kind === 'every_hours') {
    const from = Date.parse(schedule.from);
    const step = schedule.hours * HOUR_MS;
    if (Number.isNaN(from) || !(step > 0)) return null;
    return after < from ? from : from + (Math.floor((after - from) / step) + 1) * step;
  }
  if (schedule.kind === 'once') {
    const [date, at] = schedule.at.split('T');
    const [year, month, day] = date.split('-').map(Number);
    const ms = timeOn(new Date(year, month - 1, day).getTime(), at ?? '');
    return ms !== null && ms > after ? ms : null;
  }
  for (let i = 0; i < MAX_DAYS_AHEAD; i += 1) {
    const day = midnight(after, i);
    if (!fallsOn(schedule, day)) continue;
    const ms = timeOn(day, schedule.at);
    if (ms === null) return null;
    if (ms > after) return ms;
  }
  return null;
}

/** Every time of `schedule` after `after` and before `end`. */
export function timesBetween(schedule: Schedule, after: number, end: number): number[] {
  const out: number[] = [];
  for (let at = nextAfter(schedule, after); at !== null && at < end; at = nextAfter(schedule, at)) out.push(at);
  return out;
}

// ── Words ──────────────────────────────────────────────────────────

/** "8:00 AM" or "08:00", as the user's computer writes it. */
export function clock(ms: number): string {
  return formatDate(ms, { hour: 'numeric', minute: '2-digit' });
}

/** "Today", "Yesterday", "Tomorrow", "Mon" within the week ahead, else "1 Dec". */
export function dayWord(ms: number, now: number): string {
  const days = daysFrom(now, ms);
  if (days === 0) return 'Today';
  if (days === 1) return 'Tomorrow';
  if (days === -1) return 'Yesterday';
  return days > 1 && days < 7 ? formatDate(ms, { weekday: 'short' }) : formatDate(ms, { day: 'numeric', month: 'short' });
}

export function momentWords(ms: number, now: number): string {
  return `${dayWord(ms, now)} ${clock(ms)}`;
}

/** When a schedule runs: "Every Mon, Fri at 9:00 AM". */
export function scheduleWords(schedule: Schedule, now: number): string {
  if (schedule.kind === 'every_hours') return schedule.hours === 1 ? 'Every hour' : `Every ${schedule.hours} hours`;
  if (schedule.kind === 'once') {
    const at = nextAfter(schedule, Number.NEGATIVE_INFINITY);
    return at === null ? 'Once' : `Once, ${momentWords(at, now)}`;
  }
  const at = timeOn(now, schedule.at);
  const time = at === null ? '' : ` at ${clock(at)}`;
  switch (schedule.kind) {
    case 'daily':
      return `Every day${time}`;
    case 'weekdays':
      return `Weekdays${time}`;
    case 'weekly':
      return schedule.days.length === 7 ? `Every day${time}` : `Every ${WEEK_DAYS.filter(d => schedule.days.includes(d)).map(d => WEEK_DAY_LABELS[d]).join(', ')}${time}`;
    case 'monthly':
      return `Monthly on ${schedule.day === 'last' ? 'the last day' : `day ${schedule.day}`}${time}`;
  }
}

/** The next run in words; one whose time has come and has not started yet is due. */
export function nextWords(next: number | null, now: number): string {
  if (next === null) return '';
  return next <= now ? 'Due now' : momentWords(next, now);
}

// ── Marks ──────────────────────────────────────────────────────────

export type MarkKind = 'done' | 'failed' | 'needs_you' | 'running' | 'quiet' | 'next' | 'later';

export interface Mark {
  /** Stays the same while the mark is the same run, or the same place in the queue. */
  key: string;
  kind: MarkKind;
  /** Percent from the line's start. */
  at: number;
  title: string;
}

export interface Line {
  marks: Mark[];
  /** Runs too often for a mark each: the line ahead is dotted. */
  stream: boolean;
}

/** When a run happened. */
export function runTime(run: Run): number {
  return Date.parse(run.startedAt ?? run.createdAt);
}

export function runKind(run: Run): MarkKind {
  switch (run.state) {
    case 'succeeded':
      return 'done';
    case 'failed':
      return 'failed';
    case 'queued':
    case 'running':
      return 'running';
    case 'waiting':
      return run.waitReason === 'approval' ? 'needs_you' : 'quiet';
    default:
      return 'quiet';
  }
}

/**
 * A row's marks: its runs behind now, then the next run and those after it. Runs that went
 * well give way where marks would run into each other; one that failed, is going or needs
 * the user never does.
 */
export function lineOf(input: { schedule: Schedule | null; next: number | null; runs: Run[] }, now: number): Line {
  const start = windowStart(now);
  const end = midnight(now, SHOWN_DAYS - PAST_DAYS);
  const marks: Mark[] = [];
  let kept = Number.POSITIVE_INFINITY;
  const runs = input.runs
    .map(run => ({ run, ms: runTime(run) }))
    .filter(({ ms }) => ms >= start && ms < end)
    .sort((a, b) => b.ms - a.ms);
  for (const { run, ms } of runs) {
    const at = position(ms, start);
    const kind = runKind(run);
    if ((kind === 'done' || kind === 'quiet') && kept - at < MIN_GAP) continue;
    kept = at;
    marks.unshift({ key: `run-${run.id}`, kind, at, title: `${momentWords(ms, now)}: ${runOutcome(run)}` });
  }
  const { schedule, next } = input;
  const stream = schedule?.kind === 'every_hours' && schedule.hours < STREAM_BELOW_HOURS && next !== null;
  if (next !== null && next > now && next < end) {
    const times = schedule && !stream ? [next, ...timesBetween(schedule, next, end)] : [next];
    times.forEach((ms, i) => marks.push({ key: `next-${i}`, kind: i === 0 ? 'next' : 'later', at: position(ms, start), title: momentWords(ms, now) }));
  }
  return { marks, stream };
}
