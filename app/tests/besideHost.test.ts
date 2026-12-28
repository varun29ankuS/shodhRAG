/**
 * How Shodh beside you is put together, read from its sources. Run with Node 22.6+:
 *   node --experimental-strip-types --test app/tests/besideHost.test.ts
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { BODY, BUTTON_HEIGHT } from '../src/lib/dockPlacement.ts';
import { TALL, WIDE } from '../src/lib/walk/walker.ts';

const source = (path: string) => readFileSync(new URL(`../src/${path}`, import.meta.url), 'utf8');
const beside = readdirSync(new URL('../src/features/beside/', import.meta.url)).map(name => source(`features/beside/${name}`));
const dock = source('components/shell/ConversationDock.tsx');
const css = source('index.css');

test('the bubble and the walk are loaded once the window is idle, and by nothing at the start', () => {
  assert.match(dock, /whenIdle\(\(\) => \{\s*loadBeside\(\)/);
  assert.match(dock, /import\('\.\.\/\.\.\/features\/beside\/BesideHost'\)/);
  for (const file of [dock, source('components/shell/DockPanel.tsx'), source('components/shell/AskBody.tsx'), source('App-SplitView.tsx')]) {
    assert.doesNotMatch(file, /^import (?!type).*features\/beside\//m);
    assert.doesNotMatch(file, /^import (?!type).*lib\/walk\//m);
  }
});

test('nothing looks again and again: one timer, and no interval', () => {
  for (const file of beside) assert.doesNotMatch(file, /setInterval/);
  assert.equal(source('features/beside/BesideHost.tsx').match(/setTimeout\(/g)?.length, 1);
});

test('Shodh takes the room the walk draws it in, and stands in a button as tall as the closed chat', () => {
  assert.deepEqual([BODY.w, BODY.h], [WIDE, TALL]);
  assert.match(css, new RegExp(`\\.beside-walker \\{[^}]*width: ${WIDE}px;\\s*height: ${TALL}px;`));
  assert.match(css, new RegExp(`\\.ask-standing \\{[^}]*width: ${WIDE}px;\\s*height: ${BUTTON_HEIGHT}px;`));
  assert.match(css, /\.beside-walker \{[^}]*pointer-events: none;/);
});

test('Esc closes the bubble and answers nothing; its prompts name no keys', () => {
  const bubble = source('features/beside/Bubble.tsx');
  const escape = /onKeyDown=\{event => \{([\s\S]*?)\n {6}\}\}/.exec(bubble)?.[1] ?? '';
  assert.match(escape, /'Escape'[\s\S]*onClose\(\);/);
  assert.doesNotMatch(escape, /secondary|primary|approve|onAction/);
  assert.match(source('features/beside/Talk.tsx'), /<ApprovalPrompt[\s\S]*?\bplain\b/);
});

test('its answers are the Inbox’s own, given only by a press', () => {
  const bubble = source('features/beside/Bubble.tsx');
  assert.equal(bubble.match(/inbox\.primary\(/g)?.length, 1);
  assert.equal(bubble.match(/onClick=\{yes\}/g)?.length, 1);
  for (const file of beside) assert.doesNotMatch(file, /agent_approve|notice_accept/);
});
