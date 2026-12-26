/**
 * The conversation's one column (features/ask/textColumn.ts). Run with Node 22.6+:
 *   node --experimental-strip-types --test app/tests/textColumn.test.ts
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { HTML_PREVIEW_HEIGHT_CLASS } from '../src/features/ask/htmlPreview.ts';

const css = readFileSync(new URL('../src/index.css', import.meta.url), 'utf8');
const source = (path: string) => readFileSync(new URL(`../src/${path}`, import.meta.url), 'utf8');

test('every conversation reads in the same column', () => {
  assert.match(source('features/ask/ConversationLog.tsx'), /maxWidth: TEXT_COLUMN_PX/);
  const connector = source('features/connectors/ConnectorConversationView.tsx');
  assert.doesNotMatch(connector, /max-w-\[700px\]/);
  assert.equal(connector.match(/style=\{\{ maxWidth: TEXT_COLUMN_PX \}\}/g)?.length, 3);
});

test('a previewed page is no longer held to 360px', () => {
  const block = source('features/ask/HtmlPreviewBlock.tsx');
  assert.doesNotMatch(block, /h-\[360px\]/);
  assert.match(block, /HTML_PREVIEW_HEIGHT_CLASS/);
  assert.ok(css.includes(`.${HTML_PREVIEW_HEIGHT_CLASS} {\n  height: clamp(360px, 60vh, 720px);`));
});

test('a table\'s buttons sit in a row above it, never over a header cell', () => {
  const renderer = source('features/ask/MessageContentRenderer.tsx');
  const tables = renderer.match(/<FocusFrame[^>]*noun="table"[^>]*>/g) ?? [];
  assert.equal(tables.length, 2);
  for (const frame of tables) assert.match(frame, /placement="above"/);
  const frame = source('features/focus/FocusFrame.tsx');
  assert.match(frame, /placement === 'over' \? 'absolute top-2 end-2 z-10 inline-flex' : 'flex justify-end mb-1\.5'/);
  assert.match(frame, /\{placement === 'above' && children\}/);
});

test('a code block paints no band behind its lines', () => {
  const view = source('components/CodeHighlightView.tsx');
  assert.match(view, /\[CODE_SELECTOR\]: \{ \.\.\.theme\[CODE_SELECTOR\], background: 'transparent' \}/);
  assert.match(view, /style: dark \? DARK_THEME : LIGHT_THEME,/);
});
