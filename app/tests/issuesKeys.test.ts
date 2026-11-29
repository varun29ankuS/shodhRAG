/**
 * The issue views' keys (`features/issues/keys.ts`): every key of the plan's map against its
 * action, the `G` sequences, the focus rule (no key acts while typing), the palette entries
 * made from the same table, and the word "Inbox" kept out of Tasks (the app's Inbox is the
 * bell's). Run with Node 22.6+:
 *   node --experimental-strip-types --test app/tests/issuesKeys.test.ts
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { ISSUE_KEYS, KEY_STATE, actionHint, isTypingTarget, paletteEntries, resolveKey } from '../src/features/issues/keys.ts';
import type { IssueAction, KeyState } from '../src/features/issues/keys.ts';
import type { KeyChord } from '../src/lib/shortcuts.ts';
import { en } from '../src/i18n/en.ts';

function chord(key: string, code: string, mods: Partial<KeyChord> = {}): KeyChord {
  return { key, code, ctrlKey: false, metaKey: false, shiftKey: false, altKey: false, ...mods };
}

function press(keys: KeyChord[]): (IssueAction | null)[] {
  let state: KeyState = KEY_STATE;
  return keys.map(k => {
    const out = resolveKey(k, state, false);
    state = out.state;
    return out.action;
  });
}

const letter = (l: string, shift = false) => chord(shift ? l.toUpperCase() : l, `Key${l.toUpperCase()}`, { shiftKey: shift });

test('every key of the map is its action', () => {
  const table: [KeyChord, IssueAction][] = [
    [letter('c'), 'newIssue'],
    [letter('j'), 'down'],
    [letter('k'), 'up'],
    [chord('Enter', 'Enter'), 'open'],
    [chord('Escape', 'Escape'), 'back'],
    [letter('x'), 'select'],
    [letter('j', true), 'extendDown'],
    [letter('k', true), 'extendUp'],
    [letter('e'), 'editTitle'],
    [letter('s'), 'status'],
    [letter('p'), 'priority'],
    [letter('a'), 'assignee'],
    [letter('l'), 'labels'],
    [letter('m'), 'project'],
    [letter('d'), 'due'],
    [letter('n'), 'newProject'],
    [chord('/', 'Slash'), 'filter'],
  ];
  for (const [key, action] of table) assert.deepEqual(press([key]), [action], `${key.key} -> ${action}`);
  // Every bound action of the map is in the table or a G sequence.
  const bound = ISSUE_KEYS.filter(b => b.shortcut && !b.then).map(b => b.action);
  assert.deepEqual(bound.sort(), table.map(([, a]) => a).sort());
});

test('G then I, P or B goes to a view; any other second key ends the wait', () => {
  assert.deepEqual(press([letter('g'), letter('i')]), [null, 'goMy']);
  assert.deepEqual(press([letter('g'), letter('p')]), [null, 'goProjects']);
  assert.deepEqual(press([letter('g'), letter('b')]), [null, 'goBoard']);
  assert.deepEqual(press([letter('g'), letter('z'), letter('s')]), [null, null, 'status']);
  // On a layout without Latin letters, by where the key is.
  assert.deepEqual(press([chord('п', 'KeyG'), chord('ш', 'KeyI')]), [null, 'goMy']);
});

test('no issue key acts with Ctrl, Cmd or Alt held', () => {
  for (const mods of [{ ctrlKey: true }, { metaKey: true }, { altKey: true }]) {
    assert.deepEqual(press([chord('s', 'KeyS', mods)]), [null]);
    assert.deepEqual(press([chord('c', 'KeyC', mods)]), [null]);
  }
});

test('the focus rule: no key while a field, a menu or a dialog has the focus', () => {
  const el = (tagName: string, role: string | null = null, isContentEditable = false) => ({
    tagName, isContentEditable, getAttribute: (name: string) => (name === 'role' ? role : null),
  });
  assert.ok(isTypingTarget(el('INPUT')));
  assert.ok(isTypingTarget(el('textarea')));
  assert.ok(isTypingTarget(el('SELECT')));
  assert.ok(isTypingTarget(el('DIV', null, true)));
  assert.ok(isTypingTarget(el('DIV', 'textbox')));
  assert.ok(isTypingTarget(el('BUTTON', 'menuitem')));
  assert.ok(isTypingTarget(el('DIV', 'dialog')));
  assert.ok(!isTypingTarget(el('DIV', 'row')));
  assert.ok(!isTypingTarget(el('BUTTON')));
  assert.ok(!isTypingTarget(null));
});

test('palette entries are the same actions as the keys, with their hints', () => {
  const withIssue = paletteEntries(true, false);
  const without = paletteEntries(false, false);
  assert.ok(withIssue.some(e => e.action === 'status' && e.hint === 'S' && e.label === 'Set status…'));
  assert.ok(withIssue.some(e => e.action === 'assignShodh' && e.hint === '' && e.label === 'Assign to Shodh'));
  assert.ok(without.some(e => e.action === 'newIssue' && e.hint === 'C'));
  assert.ok(without.some(e => e.action === 'goProjects' && e.hint === 'G P'));
  assert.ok(!without.some(e => e.action === 'status'), 'an issue action needs an issue');
  for (const entry of withIssue) {
    assert.ok(ISSUE_KEYS.some(b => b.action === entry.action && b.palette));
  }
  assert.equal(actionHint('extendDown', false), 'Shift+J');
  assert.equal(actionHint('extendDown', true), '⇧J');
});

test('the word "Inbox" is nowhere in the issue views or their words', () => {
  const dir = fileURLToPath(new URL('../src/features/issues/', import.meta.url));
  const found: string[] = [];
  for (const name of readdirSync(dir)) {
    const text = readFileSync(join(dir, name), 'utf8');
    if (/\binbox\b/i.test(text)) found.push(name);
  }
  for (const [key, value] of Object.entries(en)) {
    if (key.startsWith('tasks.') && /\binbox\b/i.test(value)) found.push(key);
  }
  assert.deepEqual(found, []);
});
