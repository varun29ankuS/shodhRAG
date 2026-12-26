/**
 * A task's History in words (src/features/tasks/history.ts).
 *   node --experimental-strip-types --test app/tests/taskHistory.test.ts
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { historyRows, whenText } from '../src/features/tasks/history.ts';
import type { TaskChange } from '../src/features/tasks/types.ts';

const NOW = new Date('2026-11-28T12:00:00Z');
const change = (partial: Partial<TaskChange>): TaskChange => ({
  at: '2026-11-28T10:00:00Z',
  actor: 'user',
  field: 'status',
  before: null,
  after: null,
  ...partial,
});

test('each change says who made it and what changed, newest first', () => {
  const rows = historyRows(
    [
      change({ field: 'imported', actor: 'import', at: '2026-11-01T09:00:00Z' }),
      change({ field: 'status', before: 'pending', after: 'canceled' }),
      change({ field: 'priority', actor: 'agent', before: 'none', after: 'urgent', at: '2026-11-28T11:55:00Z' }),
      change({ field: 'project', actor: 'user', before: 'Baselines', after: null, reason: 'project deleted', at: '2026-11-28T11:59:40Z' }),
    ],
    NOW,
  );
  assert.deepEqual(
    rows.map(r => `${r.who} · ${r.what} · ${r.when}`),
    [
      'You · Project: Baselines → none (project deleted) · just now',
      'Shodh · Priority: No priority → Urgent · 5 min ago',
      'You · Status: Todo → Canceled · 2 h ago',
      `Moved here · Kept from the old task list · ${new Intl.DateTimeFormat(undefined, { day: 'numeric', month: 'short' }).format(new Date('2026-11-01T09:00:00Z'))}`,
    ],
  );
});

test('a change Apply made in the daily review is the user\'s, and says where', () => {
  const fix = { field: 'due', before: '2026-11-24', after: '2026-11-30', reason: 'Overdue since Tue 24 Nov' };
  const [row] = historyRows([change({ ...fix, actorRef: 'review:run-9' })], NOW);
  assert.equal(row.who, 'You, from the daily review');
  assert.equal(row.what, 'Due: 2026-11-24 → 2026-11-30 (Overdue since Tue 24 Nov)');
  // Any other reference, and another actor's, keeps the actor's name.
  assert.equal(historyRows([change({ ...fix, actorRef: 'conversation:c-1' })], NOW)[0].who, 'You');
  assert.equal(historyRows([change({ ...fix, actor: 'agent', actorRef: 'review:run-9' })], NOW)[0].who, 'Shodh');
});

test('times read in short words', () => {
  assert.equal(whenText('2026-11-28T11:59:50Z', NOW), 'just now');
  assert.equal(whenText('2026-11-28T09:00:00Z', NOW), '3 h ago');
  assert.equal(whenText('nonsense', NOW), '');
});
