/**
 * The local day of a window left open (src/lib/localDay.ts), and the start screen's
 * "Today" read again when it changes.
 *   node --experimental-strip-types --test app/tests/localDay.test.ts
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { LONGEST_WAIT_MS, dayWait, localDay, watchLocalDay } from '../src/lib/localDay.ts';
import { NO_ROWS_YET, arrived, released } from '../src/features/ask/today.ts';
import type { TodayRow } from '../src/features/ask/today.ts';
import { source, withoutComments } from './moduleGraph.ts';

/** A window whose wall clock and timers move apart, as they do over sleep. */
function sampleWindow(start: Date) {
  let wall = start.getTime();
  let pending: { left: number; callback: () => void } | null = null;
  let back: (() => void) | null = null;
  let fired = 0;
  return {
    clock: {
      now: () => new Date(wall),
      after: (ms: number, callback: () => void) => {
        assert.equal(pending, null, 'one timer at a time');
        const timer = { left: ms, callback };
        pending = timer;
        return () => { if (pending === timer) pending = null; };
      },
      onReturn: (callback: () => void) => {
        back = callback;
        return () => { back = null; };
      },
    },
    /** Time passes with the window awake. */
    pass(ms: number) {
      let left = ms;
      while (pending && pending.left <= left) {
        const { callback, left: wait } = pending;
        left -= wait;
        wall += wait;
        pending = null;
        fired += 1;
        callback();
      }
      wall += left;
      if (pending) pending.left -= left;
    },
    /** Sleep, or a changed clock: the wall clock moves, timers do not. */
    jump(ms: number) { wall += ms; },
    comeBack() { back?.(); },
    fired: () => fired,
    idle: () => pending === null && back === null,
  };
}

const HOUR = 3_600_000;

test('the wait ends at local midnight, and is never long', () => {
  assert.equal(localDay(new Date(2026, 0, 5, 23, 59)), '2026-01-05');
  assert.equal(dayWait(new Date(2026, 11, 25, 12, 0)), LONGEST_WAIT_MS);
  assert.equal(dayWait(new Date(2026, 11, 25, 23, 58)), 2 * 60_000);
  assert.equal(dayWait(new Date(2026, 11, 31, 23, 59, 59, 990)), 1000, 'never a busy timer');
});

test('a window left open says the new day at midnight, once', () => {
  const sample = sampleWindow(new Date(2026, 11, 25, 22, 0));
  let changes = 0;
  const end = watchLocalDay(() => { changes += 1; }, sample.clock);
  sample.pass(2 * HOUR - 1);
  assert.equal(changes, 0);
  sample.pass(1);
  assert.equal(changes, 1);
  sample.pass(10 * HOUR);
  assert.equal(changes, 1);
  assert.ok(sample.fired() <= 12 * 6 + 1, 'at most one check in ten minutes');
  sample.pass(14 * HOUR);
  assert.equal(changes, 2);
  end();
  assert.ok(sample.idle(), 'nothing is left behind');
});

test('sleep past midnight is noticed when the window comes back, else within the longest wait', () => {
  for (const comesBack of [true, false]) {
    const sample = sampleWindow(new Date(2026, 11, 25, 20, 0));
    let changes = 0;
    watchLocalDay(() => { changes += 1; }, sample.clock);
    sample.jump(12 * HOUR);
    if (comesBack) sample.comeBack();
    else sample.pass(LONGEST_WAIT_MS);
    assert.equal(changes, 1);
    sample.comeBack();
    assert.equal(changes, 1, 'the same day again is no change');
  }
});

test('a clock put to another day, forward or back, is a change; within the day it is not', () => {
  const sample = sampleWindow(new Date(2026, 11, 25, 12, 0));
  let changes = 0;
  watchLocalDay(() => { changes += 1; }, sample.clock);
  sample.jump(3 * HOUR);
  sample.comeBack();
  assert.equal(changes, 0);
  sample.jump(-24 * HOUR);
  sample.comeBack();
  assert.equal(changes, 1);
  sample.jump(24 * HOUR);
  sample.pass(LONGEST_WAIT_MS);
  assert.equal(changes, 2);
});

test("Today is read again on a new day, its rows still held while the user is among them", () => {
  const block = withoutComments(source('features/ask/TodayBlock.tsx'));
  assert.match(block, /const endDay = watchLocalDay\(soon\);/);
  assert.match(block, /endDay\(\);/);
  const yesterday: TodayRow[] = [{ kind: 'tasks', due: 1, overdue: 0 }];
  const today: TodayRow[] = [{ kind: 'tasks', due: 0, overdue: 1 }];
  const drawn = arrived(NO_ROWS_YET, yesterday, false);
  const held = arrived(drawn, today, true);
  assert.deepEqual(held.shown, yesterday);
  assert.deepEqual(released(held).shown, today);
  assert.deepEqual(arrived(drawn, today, false).shown, today);
});
