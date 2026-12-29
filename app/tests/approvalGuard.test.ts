import test from 'node:test';
import assert from 'node:assert/strict';
import { APPROVAL_SETTLE_MS, ApprovalGuard } from '../src/features/agent/approvalGuard.ts';
import { inboxCommand } from '../src/features/inbox/model.ts';

function clocked() {
  const clock = { now: 10_000 };
  return { clock, guard: new ApprovalGuard(() => clock.now) };
}

test('a double click answers one prompt, not the one that takes its place', () => {
  const { clock, guard } = clocked();
  guard.asked('delete-a');
  guard.asked('delete-b');
  clock.now += 5_000;
  assert.equal(guard.answer('delete-a', true), true);
  clock.now += 200;
  assert.equal(guard.answer('delete-b', true), false, 'the second click');
  clock.now += APPROVAL_SETTLE_MS;
  assert.equal(guard.answer('delete-b', true), true, 'a click of its own');
});

test('a click already on its way does not answer a prompt that just appeared', () => {
  const { clock, guard } = clocked();
  guard.asked('a');
  clock.now += APPROVAL_SETTLE_MS - 1;
  assert.equal(guard.answer('a', true), false);
  clock.now += 1;
  assert.equal(guard.answer('a', true), true, 'a yes that came too soon does not start the wait again');
});

test('a no always counts, and the prompt after it waits too', () => {
  const { clock, guard } = clocked();
  guard.asked('a');
  guard.asked('b');
  assert.equal(guard.answer('a', false), true);
  clock.now += 100;
  assert.equal(guard.answer('b', true), false);
  assert.equal(guard.answer('b', false), true);
});

test('one yes to a list counts for all of it, or for none when one only just came', () => {
  const { clock, guard } = clocked();
  guard.asked('a');
  guard.asked('b');
  clock.now += APPROVAL_SETTLE_MS;
  guard.asked('late');
  assert.equal(guard.answerAll(['a', 'b', 'late'], true), false, 'nobody read the third');
  assert.equal(guard.answerAll(['a', 'b'], true), true, 'the ones on screen when it was pressed');
  clock.now += 200;
  assert.equal(guard.answerAll(['late'], true), false, 'the second click');
  assert.equal(guard.answer('late', true), false, 'also on a prompt of its own');
  clock.now += APPROVAL_SETTLE_MS;
  assert.equal(guard.answerAll(['late'], true), true, 'a click of its own');
});

test('a no to a list always counts, and what comes after it waits', () => {
  const { clock, guard } = clocked();
  guard.asked('a');
  guard.asked('b');
  guard.asked('mail');
  assert.equal(guard.answerAll(['a', 'b'], false), true);
  clock.now += 100;
  assert.equal(guard.answer('mail', true), false);
});

test('taking one from a list starts the wait for the list that is left', () => {
  const { clock, guard } = clocked();
  guard.asked('a');
  guard.asked('b');
  guard.asked('c');
  clock.now += 5_000;
  assert.equal(guard.answer('a', false), true);
  clock.now += 100;
  assert.equal(guard.answerAll(['b', 'c'], true), false);
  clock.now += APPROVAL_SETTLE_MS;
  assert.equal(guard.answerAll(['b', 'c'], true), true);
});

test('a prompt this window did not see arrive can be answered', () => {
  const { guard } = clocked();
  assert.equal(guard.answer('from-the-inbox', true), true);
});

test('a key held down in the Inbox moves, and answers nothing', () => {
  for (const key of ['a', 'd', 'u', 'Enter']) assert.equal(inboxCommand({ key, repeat: true }), null, key);
  assert.equal(inboxCommand({ key: 'j', repeat: true }), 'next');
  assert.equal(inboxCommand({ key: 'a', repeat: false }), 'primary');
});
