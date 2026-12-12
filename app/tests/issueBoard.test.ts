/**
 * The issue board's columns scroll on their own, and nothing in a column hangs out of it.
 *   node --experimental-strip-types --test app/tests/issueBoard.test.ts
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

const board = readFileSync(new URL('../src/features/issues/IssueBoard.tsx', import.meta.url), 'utf8');

test('a column scrolls its cards and is their labels\' containing block', () => {
  // The board hides its own vertical overflow; each column scrolls instead. The cards carry
  // screen-reader labels (sr-only, absolutely placed): without a positioned column they
  // would be placed against the board, below a long column, as overflow no one can scroll.
  assert.match(board, /className="absolute inset-0 flex overflow-x-auto overflow-y-hidden"/);
  assert.match(board, /className="relative flex-1 min-h-0 overflow-y-auto px-2 pb-2 flex flex-col gap-2"/);
  assert.match(board, /className="sr-only"/);
});
