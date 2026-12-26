/**
 * The start screen's "Today" block (src/features/ask/today.ts): the rows `today_brief`
 * answers with, their words and buttons, when they may change, and going on with a
 * stopped answer.
 *   node --experimental-strip-types --test app/tests/todayBlock.test.ts
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { setFormatLocale } from '../src/i18n/format.ts';
import { MAX_ROWS, NO_ROWS_YET, arrived, blockState, goOnStep, released, rowAction, rowKey, rowText, rowsOf } from '../src/features/ask/today.ts';
import type { TodayRow } from '../src/features/ask/today.ts';

const source = (path: string) => readFileSync(new URL(`../src/${path}`, import.meta.url), 'utf8').replace(/\r\n/g, '\n');

const TASKS: TodayRow = { kind: 'tasks', due: 2, overdue: 1 };
const FILES: TodayRow = { kind: 'files', count: 4, folder: 'Papers' };
const stopped = (id: string): TodayRow => ({ kind: 'stopped', conversationId: id, messageId: `${id}-a`, title: 'Vector DB comparison' });

test('the brief is read in its order, without what is not a row', () => {
  const sent = [
    TASKS,
    { kind: 'suggestions', count: 3, conversationId: 'c1', messageId: 'a1' },
    stopped('c2'),
    FILES,
  ];
  assert.deepEqual(rowsOf(sent), sent);
  // A window with an older backend, or none (the performance harness), shows nothing.
  for (const nothing of [null, undefined, {}, 'rows', 3]) assert.deepEqual(rowsOf(nothing), []);
  assert.deepEqual(rowsOf([
    null,
    { kind: 'weather', count: 1 },
    { kind: 'tasks', due: 0, overdue: 0 },
    { kind: 'suggestions', count: 2, conversationId: 'c1' },
    { kind: 'stopped', messageId: 'a1', title: 'No chat' },
    { kind: 'reminders', count: 1, taskId: 't1', title: 'Call', at: 'soon' },
    { kind: 'files', count: -1, folder: null },
  ]), []);
  assert.equal(rowsOf(Array.from({ length: 9 }, (_, i) => stopped(`c${i}`))).length, MAX_ROWS);
});

test('each row says a few words and has one button', () => {
  setFormatLocale('en-GB');
  try {
    const at = new Date(2026, 11, 25, 18, 5).toISOString();
    const cases: Array<[TodayRow, string, string]> = [
      [TASKS, '2 tasks due · 1 overdue', 'Review'],
      [{ kind: 'tasks', due: 1, overdue: 0 }, '1 task due', 'Review'],
      [{ kind: 'tasks', due: 0, overdue: 1 }, '1 task overdue', 'Review'],
      [{ kind: 'tasks', due: 0, overdue: 3 }, '3 tasks overdue', 'Review'],
      [{ kind: 'reminders', count: 1, taskId: 't1', title: 'Call Asha', at }, '18:05 · Call Asha', 'Open'],
      [{ kind: 'reminders', count: 3, taskId: 't1', title: 'Call Asha', at }, '18:05 · Call Asha · 2 more', 'Open'],
      [{ kind: 'automations', count: 1, automationId: 'p1', name: 'Digest', trouble: 'on_hold' }, '“Digest” is on hold', 'Open'],
      [{ kind: 'automations', count: 1, automationId: 'p1', name: 'Digest', trouble: 'failed' }, '“Digest” failed', 'Open'],
      [{ kind: 'automations', count: 2, automationId: 'p1', name: 'Digest', trouble: 'failed' }, '2 automations stopped', 'Open'],
      [{ kind: 'suggestions', count: 1, conversationId: 'c', messageId: 'a' }, '1 suggestion from a chat, not saved', 'Show'],
      [{ kind: 'suggestions', count: 3, conversationId: 'c', messageId: 'a' }, '3 suggestions from chats, not saved', 'Show'],
      [stopped('c'), '“Vector DB comparison” stopped halfway', 'Continue'],
      [FILES, '4 new files in Papers', 'Show'],
      [{ kind: 'files', count: 1, folder: 'Papers' }, '1 new file in Papers', 'Show'],
      [{ kind: 'files', count: 1, folder: null }, '1 new file', 'Show'],
      [{ kind: 'files', count: 5, folder: null }, '5 new files', 'Show'],
    ];
    for (const [row, words, action] of cases) {
      assert.equal(rowText(row), words);
      assert.equal(rowAction(row), action);
    }
  } finally {
    setFormatLocale();
  }
});

test('a row keeps its identity when its counts change', () => {
  assert.equal(rowKey(TASKS), rowKey({ kind: 'tasks', due: 9, overdue: 0 }));
  assert.notEqual(rowKey(stopped('c1')), rowKey(stopped('c2')));
});

test('rows never change while the user is in the block', () => {
  const first = arrived(NO_ROWS_YET, [FILES], false);
  assert.deepEqual(first, { shown: [FILES], waiting: null });
  // The pointer or the focus is inside: newer rows wait, the latest of them wins.
  const held = arrived(arrived(first, [TASKS, FILES], true), [TASKS], true);
  assert.deepEqual(held, { shown: [FILES], waiting: [TASKS] });
  assert.deepEqual(released(held), { shown: [TASKS], waiting: null });
  // Nothing waited: leaving redraws nothing.
  assert.equal(released(first), first);
  // Nothing was drawn under the pointer yet, so there is nothing to move.
  assert.deepEqual(arrived(NO_ROWS_YET, [TASKS], true), { shown: [TASKS], waiting: null });
});

test('rows, the offer of a folder, or nothing at all', () => {
  assert.equal(blockState(null, false), 'nothing', 'nothing is offered before the brief is read');
  assert.equal(blockState([], false), 'offer');
  assert.equal(blockState([], true), 'nothing');
  assert.equal(blockState([TASKS], false), 'rows');
  assert.equal(blockState([TASKS], true), 'rows');
});

test('a stopped answer is gone on with only once it is the one shown', () => {
  const request = { conversationId: 'c1', messageId: 'a1' };
  const now = { conversationId: 'c1', stored: 'a1', shown: 'a1', free: true };
  assert.equal(goOnStep(request, now), 'go');
  assert.equal(goOnStep(request, { ...now, shown: null }), 'wait');
  assert.equal(goOnStep(request, { ...now, shown: 'other' }), 'wait');
  // The user went to another chat, asked on, or another answer is being written.
  assert.equal(goOnStep(request, { ...now, conversationId: 'c2' }), 'drop');
  assert.equal(goOnStep(request, { ...now, stored: 'a2' }), 'drop');
  assert.equal(goOnStep(request, { ...now, free: false }), 'drop');
});

test('the block loads apart from Ask, last in its column, in a chat known to be new', () => {
  const ask = source('features/ask/AskView.tsx');
  assert.match(ask, /const TodayBlock = lazy\(\(\) => import\('\.\/TodayBlock'\)/);
  assert.doesNotMatch(ask, /from '\.\/(TodayBlock|todayApi)'/);
  assert.match(ask, /const startScreen = empty && session\.conversationsLoaded && /);
  // Nothing comes after it, and the column starts from the top: its arrival moves nothing.
  assert.match(ask, /\{startScreen && \(\s*<Suspense fallback=\{null\}>\s*<TodayBlock [^\n]*\/>\s*<\/Suspense>\s*\)\}\s*<\/div>\s*<\/div>\s*\);/);
  assert.match(ask, /flex items-start justify-center[^"]*" style=\{\{ paddingTop: EMPTY_CHAT_TOP \}\} data-testid="ask-empty"/);
});
