/**
 * The foot line of a task's or an event's sheet (src/features/tasks/stamps.ts).
 *   node --experimental-strip-types --test app/tests/sheetStamps.test.ts
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { shortStamp, stampLine } from '../src/features/tasks/stamps.ts';

const NOW = new Date(2026, 10, 29, 10, 0);
const at = (d: Date) => d.toISOString();
const time = (d: Date) => new Intl.DateTimeFormat(undefined, { hour: 'numeric', minute: '2-digit' }).format(d);
const day = (d: Date) => new Intl.DateTimeFormat(undefined, { day: 'numeric', month: 'short' }).format(d);

test('a save in the minute it was made is not an edit', () => {
  const made = new Date(2026, 10, 29, 3, 40, 5);
  const saved = new Date(2026, 10, 29, 3, 40, 50);
  assert.equal(stampLine(at(made), at(saved), NOW), `Created ${time(made)}`);
  assert.equal(stampLine(at(made), null, NOW), `Created ${time(made)}`);
});

test('a real change adds when, as short as it can be', () => {
  const made = new Date(2026, 10, 20, 9, 0);
  const changed = new Date(2026, 10, 29, 3, 52);
  assert.equal(stampLine(at(made), at(changed), NOW), `Created ${day(made)} · Edited ${time(changed)}`);
  // Short enough for one line in the sheet's footer, whatever the dates.
  const old = new Date(2025, 0, 31, 23, 59);
  const line = stampLine(at(old), at(changed), NOW) ?? '';
  assert.ok(line.length <= 40, line);
});

test('a day this year has no year; an older one has', () => {
  assert.equal(shortStamp(at(new Date(2026, 1, 3, 8, 0)), NOW), day(new Date(2026, 1, 3, 8, 0)));
  assert.ok(shortStamp(at(new Date(2024, 1, 3, 8, 0)), NOW)?.includes('2024'));
  assert.equal(shortStamp('nonsense', NOW), null);
  assert.equal(stampLine('nonsense', null, NOW), null);
});
