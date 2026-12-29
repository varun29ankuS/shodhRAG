/**
 * "Speak answers": which answers are spoken by themselves (features/voice/followAnswer).
 *   node --experimental-strip-types --test app/tests/followAnswer.test.ts
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { FOLLOW_START, aloudFor, followAnswer, saidSince, unfollow } from '../src/features/voice/followAnswer.ts';
import type { FollowAct, FollowInput } from '../src/features/voice/followAnswer.ts';

/** Runs the rule over what the page shows, with a voice that does as it is told. */
function page(first: Partial<FollowInput> = {}) {
  let state = FOLLOW_START;
  let input: FollowInput = { conversationId: 'c1', answer: null, speaks: true, sayingKey: null, ...first };
  const show = (change: Partial<FollowInput>): FollowAct[] => {
    input = { ...input, ...change };
    const out = followAnswer(state, input);
    state = out.state;
    for (const act of out.acts) input = { ...input, sayingKey: act.kind === 'quiet' ? null : act.key };
    return out.acts;
  };
  show({});
  return { show, saying: () => input.sayingKey, hush: () => { state = unfollow(state); input = { ...input, sayingKey: null }; } };
}
const answer = (key: string, text: string, status: 'live' | 'stopping' | 'done' | 'stopped' = 'live') => ({ answer: { key, text, status } });

test('a new answer is spoken from its first words to its end', () => {
  const p = page();
  assert.deepEqual(p.show(answer('r1', '')), []);
  assert.deepEqual(p.show(answer('r1', 'One')), [{ kind: 'begin', key: 'r1', text: 'One', finished: false }]);
  assert.deepEqual(p.show(answer('r1', 'One. Two')), [{ kind: 'update', key: 'r1', text: 'One. Two', finished: false }]);
  assert.deepEqual(p.show(answer('r1', 'One. Two.', 'done')), [{ kind: 'update', key: 'r1', text: 'One. Two.', finished: true }]);
  assert.deepEqual(p.show(answer('r1', 'One. Two.', 'done')), []);
});

test('nothing is spoken with the switch off, or when it is turned on half way', () => {
  const p = page({ speaks: false });
  p.show(answer('r1', ''));
  assert.deepEqual(p.show(answer('r1', 'One')), []);
  assert.deepEqual(p.show({ speaks: true }), []);
  assert.deepEqual(p.show(answer('r1', 'One. Two.', 'done')), []);
});

test('an answer found half written, or finished, in a chat that is opened stays unspoken', () => {
  const p = page();
  assert.deepEqual(p.show({ conversationId: 'c2', ...answer('r5', 'Half of') }), []);
  assert.deepEqual(p.show(answer('r5', 'Half of it.', 'done')), []);
  assert.deepEqual(p.show({ conversationId: 'c3', ...answer('r6', 'All of it.', 'done') }), []);
});

test('leaving the chat is quiet, and coming back does not go on', () => {
  const p = page();
  p.show(answer('r1', ''));
  p.show(answer('r1', 'One'));
  assert.deepEqual(p.show({ conversationId: 'c2', answer: null }), [{ kind: 'quiet' }]);
  assert.deepEqual(p.show({ conversationId: 'c1', ...answer('r1', 'One. Two') }), []);
});

test('once made quiet, the answer stays quiet', () => {
  const p = page();
  p.show(answer('r1', ''));
  p.show(answer('r1', 'One'));
  assert.deepEqual(p.show({ sayingKey: null }), []);
  assert.deepEqual(p.show(answer('r1', 'One. Two')), []);
});

test("a new question ends what is said, also another answer's or a sample", () => {
  const p = page();
  p.show(answer('r1', 'Old.', 'done'));
  p.show({ sayingKey: 'r1' });
  assert.deepEqual(p.show(answer('r2', '')), [{ kind: 'quiet' }]);
  assert.deepEqual(p.show(answer('r2', 'New')), [{ kind: 'begin', key: 'r2', text: 'New', finished: false }]);
  const off = page({ speaks: false });
  off.show({ sayingKey: 'try:priya' });
  assert.deepEqual(off.show(answer('r2', '')), [{ kind: 'quiet' }]);
});

test('an answer the user listens to is not talked over', () => {
  const p = page();
  p.show(answer('r1', ''));
  p.show({ sayingKey: 'r0' });
  assert.deepEqual(p.show(answer('r1', 'One')), []);
  assert.equal(p.saying(), 'r0');
});

test('stopping the answer, a failure, hiding the window and the switch are quiet', () => {
  for (const change of [answer('r1', 'One', 'stopping'), answer('r1', 'One', 'stopped'), { speaks: false }]) {
    const p = page();
    p.show(answer('r1', ''));
    p.show(answer('r1', 'One'));
    assert.deepEqual(p.show(change), [{ kind: 'quiet' }]);
    assert.deepEqual(p.show({ speaks: true, ...answer('r1', 'One. Two') }), []);
  }
});

test('an answer whose window went away before its first word stays unspoken', () => {
  const p = page();
  p.show(answer('r1', ''));
  p.hush();
  assert.deepEqual(p.show(answer('r1', 'One')), []);
  p.show(answer('r1', 'One.', 'done'));
  p.show(answer('r2', ''));
  assert.equal(p.show(answer('r2', 'Next')).length, 1, 'the next question is answered aloud again');
});

test('the first answer of a new chat is spoken, whether the chat opens before it or with it', () => {
  const before = page({ conversationId: null });
  before.show({ conversationId: 'new' });
  before.show(answer('r1', ''));
  assert.equal(before.show(answer('r1', 'One'))[0]?.kind, 'begin');
  const together = page({ conversationId: null });
  together.show({ conversationId: 'new', ...answer('r1', '') });
  assert.equal(together.show(answer('r1', 'One'))[0]?.kind, 'begin');
});

test('the answer to a spoken question is found, and no other', () => {
  const answer = { key: 'r2', live: true, question: 'What is due?', steers: [], text: '' };
  assert.deepEqual(aloudFor({ words: 'What is due?', answer, lastKey: 'r1' }), { key: 'r2', before: '' });
  assert.equal(aloudFor({ words: null, answer, lastKey: 'r1' }), null);
  assert.equal(aloudFor({ words: 'What is due?', answer: { ...answer, question: 'Typed instead' }, lastKey: 'r1' }), 'other');
  // Not there yet: the answer on screen is an earlier one.
  assert.equal(aloudFor({ words: 'What is due?', answer: { ...answer, key: 'r1' }, lastKey: 'r1' }), null);
  assert.equal(aloudFor({ words: 'What is due?', answer: { ...answer, live: false }, lastKey: 'r1' }), null);
});

test('talked into, an answer is spoken from there on', () => {
  const answer = { key: 'r1', live: true, question: 'What is due?', steers: ['> The hall\n\nOnly this week'], text: 'Three things.' };
  assert.deepEqual(aloudFor({ words: 'Only this week', answer, lastKey: 'r1' }), { key: 'r1', before: 'Three things.' });
  assert.equal(saidSince('Three things. This week, one.', 'Three things.'), ' This week, one.');
  assert.equal(saidSince('This week, one.', 'Three things.'), 'This week, one.');

  const p = page({ speaks: false });
  p.show({ answer: { key: 'r1', text: 'Three things.', status: 'live' } });
  assert.deepEqual(p.show({ speaks: true, again: true, answer: { key: 'r1', text: '', status: 'live' } }), []);
  assert.deepEqual(p.show({ again: false, answer: { key: 'r1', text: ' This', status: 'live' } }), [{ kind: 'begin', key: 'r1', text: ' This', finished: false }]);
});

test('a line about the work opens the answer’s own turn, and the answer goes on in it', () => {
  const line = { text: 'Reading files.', asks: false };
  const p = page();
  p.show(answer('r1', ''));
  assert.deepEqual(p.show({ line }), [{ kind: 'begin', key: 'r1', text: '', finished: false }, { kind: 'line', key: 'r1', line }]);
  assert.deepEqual(p.show({ line }).at(-1), { kind: 'line', key: 'r1', line });
  assert.deepEqual(p.show({ line: null, ...answer('r1', 'One') }), [{ kind: 'update', key: 'r1', text: 'One', finished: false }]);
  // Told to stop talking: no line of that answer, and no word.
  p.show({ sayingKey: null });
  assert.deepEqual(p.show({ line }), []);
  assert.deepEqual(p.show({ line: null, ...answer('r1', 'One. Two.', 'done') }), []);
  const off = page({ speaks: false });
  off.show(answer('r1', ''));
  assert.deepEqual(off.show({ line }), [], 'an answer that is not spoken has no lines');
});
