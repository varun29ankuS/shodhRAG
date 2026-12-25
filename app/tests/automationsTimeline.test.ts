/**
 * An automation's line and its words follow the engine's schedule rules
 * (`crates/shodh-rag/src/engine/schedule.rs`). Run with Node 22.6+:
 *   node --experimental-strip-types --test app/tests/automationsTimeline.test.ts
 */
// A zone whose clocks change: forward on 8 March 2026 at 02:00, back on 1 November.
process.env.TZ = 'America/New_York';
import { after, before, test } from 'node:test';
import assert from 'node:assert/strict';
import { setFormatLocale } from '../src/i18n/format.ts';
import { DEFAULT_WHEN, formOf, planOf, prefillFromWords, runsKey } from '../src/features/automations/model.ts';
import type { Automation, Run, Schedule } from '../src/features/automations/model.ts';
import { lineOf, midnight, momentWords, nextAfter, nextWords, position, scheduleWords, timesBetween, windowStart } from '../src/features/automations/timeline.ts';

before(() => setFormatLocale('en-US'));
after(() => setFormatLocale());

/** A Wednesday. */
const NOW = new Date(2026, 10, 25, 10, 0).getTime();
const at = (month: number, day: number, hour = 0, minute = 0) => new Date(2026, month - 1, day, hour, minute).getTime();

function run(id: string, ms: number, patch: Partial<Run> = {}): Run {
  return {
    id, jobId: 'j', trigger: 'schedule', scheduledFor: null, missed: 0, state: 'succeeded', waitReason: null, attempt: 0, nextAttemptAt: null,
    plannedCalls: 4, usedCalls: 1, conversationId: null, summary: 'Done it', errorCode: null, errorDetail: null, startedAt: null, endedAt: null,
    createdAt: new Date(ms).toISOString(), ...patch,
  };
}

test('the zone under test is one whose clocks change', () => {
  assert.notEqual(new Date(2026, 0, 1).getTimezoneOffset(), new Date(2026, 6, 1).getTimezoneOffset());
});

test('calendar schedules give the next local time strictly after a moment', () => {
  const daily: Schedule = { kind: 'daily', at: '10:00' };
  assert.equal(nextAfter(daily, NOW), at(11, 26, 10));
  assert.equal(nextAfter(daily, NOW - 1), NOW);
  assert.equal(nextAfter({ kind: 'weekdays', at: '08:00' }, at(11, 27, 9)), at(11, 30, 8));
  assert.equal(nextAfter({ kind: 'weekly', days: ['mon', 'thu'], at: '09:00' }, NOW), at(11, 26, 9));
  assert.equal(nextAfter({ kind: 'monthly', day: 'last', at: '09:00' }, NOW), at(11, 30, 9));
  // A month without the day uses its last.
  assert.equal(nextAfter({ kind: 'monthly', day: 31, at: '09:00' }, NOW), at(11, 30, 9));
  assert.equal(nextAfter({ kind: 'once', at: '2026-11-25T17:00' }, NOW), at(11, 25, 17));
  assert.equal(nextAfter({ kind: 'once', at: '2026-11-25T09:00' }, NOW), null);
  assert.equal(nextAfter({ kind: 'weekly', days: [], at: '09:00' }, NOW), null);
  assert.equal(nextAfter({ kind: 'daily', at: '' }, NOW), null);
});

test('a skipped time is the first minute after the gap; a repeated one is its first', () => {
  const early: Schedule = { kind: 'daily', at: '02:30' };
  assert.equal(new Date(nextAfter(early, at(3, 8)) ?? 0).toISOString(), '2026-03-08T07:00:00.000Z');
  assert.equal(new Date(nextAfter({ kind: 'daily', at: '01:30' }, at(11, 1)) ?? 0).toISOString(), '2026-11-01T05:30:00.000Z');
  // And a day never has two.
  assert.equal(timesBetween({ kind: 'daily', at: '01:30' }, at(11, 1), at(11, 3)).length, 2);
});

test('every few hours counts real hours from its own start, not from midnight', () => {
  const from = new Date(at(11, 24, 9, 20)).toISOString();
  const every: Schedule = { kind: 'every_hours', hours: 6, from };
  assert.equal(nextAfter(every, NOW), at(11, 25, 15, 20));
  assert.equal(nextAfter(every, at(11, 24)), at(11, 24, 9, 20));
  assert.equal(nextAfter(every, at(11, 24, 9, 20)), at(11, 24, 15, 20));
  assert.equal(nextAfter({ ...every, from: 'nonsense' }, NOW), null);
});

test('every day is one column, also one the clocks change', () => {
  const start = windowStart(NOW);
  assert.equal(start, at(11, 23));
  assert.equal(position(start, start), 0);
  assert.equal(position(at(11, 25, 12), start), 31.25);
  const spring = windowStart(at(3, 8, 12));
  assert.equal(position(at(3, 9), spring), 37.5);
  assert.equal(midnight(at(3, 8, 12), 1), at(3, 9));
});

test('words use the computer’s own clock, with a day a person would say', () => {
  assert.equal(momentWords(at(11, 25, 17, 5), NOW).replace(/\u202f/g, ' '), 'Today 5:05 PM');
  assert.equal(momentWords(at(11, 26), NOW).replace(/\u202f/g, ' '), 'Tomorrow 12:00 AM');
  assert.equal(momentWords(at(11, 24, 8), NOW).replace(/\u202f/g, ' '), 'Yesterday 8:00 AM');
  assert.equal(momentWords(at(11, 30, 9), NOW).replace(/\u202f/g, ' '), 'Mon 9:00 AM');
  // A week on, "Wed" would read as today.
  assert.equal(momentWords(at(12, 2, 9), NOW).replace(/\u202f/g, ' '), 'Dec 2 9:00 AM');
  assert.equal(nextWords(null, NOW), '');
  assert.equal(nextWords(NOW - 5, NOW), 'Due now');
  const words = (s: Schedule) => scheduleWords(s, NOW).replace(/\u202f/g, ' ');
  assert.equal(words({ kind: 'weekly', days: ['fri', 'mon'], at: '09:00' }), 'Every Mon, Fri at 9:00 AM');
  assert.equal(words({ kind: 'weekly', days: ['mon', 'tue', 'wed', 'thu', 'fri', 'sat', 'sun'], at: '09:00' }), 'Every day at 9:00 AM');
  assert.equal(words({ kind: 'monthly', day: 'last', at: '18:30' }), 'Monthly on the last day at 6:30 PM');
  assert.equal(words({ kind: 'every_hours', hours: 1, from: '' }), 'Every hour');
  assert.equal(words({ kind: 'once', at: '2026-11-25T17:00' }), 'Once, Today 5:00 PM');
  setFormatLocale('de-DE');
  assert.equal(words({ kind: 'daily', at: '18:30' }), 'Every day at 18:30');
  setFormatLocale('en-US');
});

test('the line holds the runs behind now, the next one, and those after it', () => {
  const schedule: Schedule = { kind: 'weekdays', at: '09:00' };
  const { marks, stream } = lineOf({ schedule, next: at(11, 26, 9), runs: [run('b', at(11, 25, 9)), run('a', at(11, 24, 9)), run('old', at(11, 20, 9))] }, NOW);
  assert.equal(stream, false);
  assert.deepEqual(marks.map(m => [m.key, m.kind]), [['run-a', 'done'], ['run-b', 'done'], ['next-0', 'next'], ['next-1', 'later'], ['next-2', 'later']]);
  assert.ok(marks.every((m, i) => i === 0 || m.at > marks[i - 1].at));
  assert.ok(marks[0].title.endsWith(': Done it'));
});

test('a next run that is off the line, past or absent has no mark', () => {
  for (const next of [null, NOW - 1, at(12, 24, 9)]) {
    assert.deepEqual(lineOf({ schedule: { kind: 'monthly', day: 24, at: '09:00' }, next, runs: [] }, NOW).marks, []);
  }
});

test('a form that still says the same keeps the schedule to the letter', () => {
  const every = { schedule: { kind: 'every_hours', hours: 6, from: '2026-11-24T09:20:00Z' } as Schedule, trigger: null };
  const form = formOf(every.schedule);
  // Renamed only: the hours go on from where they were.
  assert.equal(planOf(form, every, 'now'), every);
  assert.deepEqual(planOf({ ...form, hours: 8 }, every, 'now'), { schedule: { kind: 'every_hours', hours: 8, from: 'now' }, trigger: null });
  // A single date is not "manual": choosing manual over it is a change.
  const once = { schedule: { kind: 'once', at: '2026-12-01T09:00' } as Schedule, trigger: null };
  assert.deepEqual(planOf({ ...DEFAULT_WHEN, kind: 'manual' }, once, 'now'), { schedule: null, trigger: null });
  assert.deepEqual(planOf({ ...DEFAULT_WHEN, days: [] }, null, 'now'), { error: 'Pick at least one day.' });
});

test('words no model drafted are the instruction, and run only when started', () => {
  const form = prefillFromWords('  Every day at 8, tell me what is due ', 'No model');
  assert.equal(form.instruction, 'Every day at 8, tell me what is due');
  assert.equal(form.when.kind, 'manual');
  assert.equal(form.note, 'No model');
});

test('runs are read again when one came, moved on or ended, and not otherwise', () => {
  const base = { active: run('a', NOW, { state: 'running' }), last: null, name: 'x' } as unknown as Automation;
  assert.equal(runsKey(base), runsKey({ ...base, name: 'y' }));
  assert.notEqual(runsKey(base), runsKey({ ...base, active: run('a', NOW, { state: 'waiting', waitReason: 'approval' }) }));
  assert.notEqual(runsKey(base), runsKey({ ...base, active: null, last: run('a', NOW, { endedAt: '2026-11-25T10:01:00Z' }) }));
});

test('hourly runs thin out, but never one that failed or needs the user', () => {
  const runs = Array.from({ length: 20 }, (_, i) => run(`r${i}`, NOW - i * 3_600_000, i === 1 ? { state: 'failed' } : i === 2 ? { state: 'waiting', waitReason: 'approval' } : {}));
  const { marks, stream } = lineOf({ schedule: { kind: 'every_hours', hours: 1, from: new Date(NOW).toISOString() }, next: NOW + 3_600_000, runs }, NOW);
  assert.equal(stream, true);
  assert.equal(marks.filter(m => m.kind === 'next').length, 1);
  assert.equal(marks.filter(m => m.kind === 'later').length, 0);
  assert.equal(marks.filter(m => m.kind === 'failed').length, 1);
  assert.equal(marks.filter(m => m.kind === 'needs_you').length, 1);
  const done = marks.filter(m => m.kind === 'done').length;
  assert.ok(done > 0 && done < 18, String(done));
});
