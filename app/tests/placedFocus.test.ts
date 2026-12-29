/**
 * What Space and Enter do during a conversation (features/listen/placedFocus). Run with Node 22.6+:
 *   node --experimental-strip-types --test app/tests/placedFocus.test.ts
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { PlacedFocus, keyInConversation } from '../src/features/listen/placedFocus.ts';
import type { KeyOn } from '../src/features/listen/placedFocus.ts';

const key = (over: Partial<KeyOn>) => keyInConversation({ key: ' ', field: null, free: false, byUser: false, speaking: false, ...over });

test('a button that got the focus by itself is not pressed', () => {
  for (const name of [' ', 'Enter']) assert.equal(key({ key: name }), 'nothing', name);
  assert.equal(key({ speaking: true }), 'interrupt');
  assert.equal(key({ key: 'Enter', speaking: true }), 'nothing');
});

test('one the user went to is pressed, but Space is for Shodh while it speaks', () => {
  for (const name of [' ', 'Enter']) assert.equal(key({ key: name, byUser: true }), 'pass', name);
  assert.equal(key({ key: 'Enter', byUser: true, speaking: true }), 'pass');
  assert.equal(key({ byUser: true, speaking: true }), 'interrupt');
});

test('with the focus nowhere, or on the conversation, Space makes Shodh listen', () => {
  assert.equal(key({ free: true, speaking: true }), 'interrupt');
  assert.equal(key({ free: true }), 'pass');
});

test('in a field Space is text; Enter sends the words there, and approves nothing in an empty one', () => {
  for (const speaking of [false, true]) assert.equal(key({ field: 'other', speaking }), 'pass');
  assert.equal(key({ key: 'Enter', field: 'words' }), 'pass');
  assert.equal(key({ key: 'Enter', field: 'other' }), 'nothing');
  assert.equal(key({ key: 'Enter', field: 'other', byUser: true }), 'pass');
  assert.equal(key({ key: 'a' }), 'pass');
});

test('the focus is the user’s when it moves with their press or Tab, and on that element only', () => {
  const [a, b] = [new EventTarget(), new EventTarget()];
  const focus = new PlacedFocus();
  focus.came(a);
  assert.equal(focus.byUser(a), false);
  focus.moves();
  focus.came(b);
  focus.moved();
  assert.equal(focus.byUser(b), true);
  assert.equal(focus.byUser(a), false);
  focus.came(a);
  assert.equal(focus.byUser(a), false, 'a page or a prompt took it');
  assert.equal(focus.byUser(b), false);
  focus.taken(a);
  assert.equal(focus.byUser(a), true);
  assert.equal(focus.byUser(null), false);
});
