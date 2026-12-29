/**
 * What Shodh is about, step by step. Run with Node 22.6+:
 *   node --experimental-strip-types --test app/tests/besideCourse.test.ts
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { AT_HOME, course, keepsTime, paced, saidOf } from '../src/features/beside/course.ts';
import type { Course, CourseEvent, Subject } from '../src/features/beside/course.ts';
import type { Visit } from '../src/features/beside/visit.ts';
import type { InboxItem } from '../src/features/inbox/model.ts';

const NOW = new Date(2026, 11, 14, 9, 0).getTime();

const visit = (id: string): Subject => {
  const item: InboxItem = {
    id, kind: 'approval', status: 'needs_you', title: id, detail: null,
    link: { view: 'ask', target: { kind: 'conversation', conversationId: 'c' } }, data: { sessionId: 's', stepId: id },
    createdAt: new Date(NOW).toISOString(), updatedAt: new Date(NOW).toISOString(),
  };
  return { kind: 'visit', visit: { item, anchor: { view: 'tasks', keys: ['x'] }, line: `Line of ${id}`, more: null, link: item.link, urgent: true } as unknown as Visit };
};

const run = (from: Course, ...events: CourseEvent[]) => events.reduce(course, from);
const setOut = (id: string): CourseEvent => ({ type: 'setOut', subject: visit(id), first: false });
const going = run(AT_HOME, setOut('a'));
const open = run(going, { type: 'arrived', turn: going.turn, clear: true });
const titleOf = (at: Course) => (at.subject?.kind === 'visit' ? at.subject.visit.item.id : at.subject?.kind ?? null);

test('it speaks only on arrival, and only if it still may', () => {
  assert.equal(going.phase, 'going');
  assert.equal(open.phase, 'open');
  assert.equal(open.held, false);
  assert.equal(run(going, { type: 'arrived', turn: going.turn, clear: false }).phase, 'home');
});

test('one at a time: another waits until this one is over', () => {
  assert.equal(run(going, setOut('b')), going);
  assert.equal(run(open, setOut('b')), open);
  assert.equal(titleOf(run(open, { type: 'closed' }, setOut('b'))), 'b');
});

test('what is heard of an earlier way does not open or close a later one', () => {
  const second = run(going, { type: 'closed' }, setOut('b'));
  assert.equal(run(second, { type: 'arrived', turn: going.turn, clear: true }), second);
  assert.equal(run(second, { type: 'lost', turn: going.turn }), second);
  assert.equal(run(second, { type: 'arrived', turn: second.turn, clear: true }).phase, 'open');
});

test('answered elsewhere while it is on its way: it goes home without a word', () => {
  assert.equal(run(going, { type: 'settled', busy: false }).phase, 'home');
  assert.equal(run(open, { type: 'settled', busy: false }).phase, 'home');
});

test('answered elsewhere while the user types in its box: the box and the words stay, the question goes', () => {
  const typing = run(open, { type: 'taken' }, { type: 'settled', busy: true });
  assert.equal(typing.phase, 'open');
  assert.equal(typing.subject, null);
  // Nothing written: nothing to keep.
  assert.equal(run(open, { type: 'taken' }, { type: 'settled', busy: false }).phase, 'home');
  // An answer being read is not taken away.
  assert.equal(run(open, { type: 'sent' }, { type: 'settled', busy: false }).phase, 'open');
});

test('the item leaves the page: home, unless the user has the bubble', () => {
  assert.equal(run(open, { type: 'lost', turn: open.turn }).phase, 'home');
  assert.equal(run(going, { type: 'lost', turn: going.turn }).phase, 'home');
  const held = run(open, { type: 'taken' });
  assert.equal(run(held, { type: 'lost', turn: held.turn }), held);
});

test('called: open at once, also with nothing to say; called on its way it says what it was coming to say', () => {
  const plain = run(AT_HOME, { type: 'called', subject: null, talking: false });
  assert.deepEqual([plain.phase, plain.subject, plain.held], ['open', null, true]);
  const caught = run(going, { type: 'called', subject: visit('b'), talking: false });
  assert.deepEqual([caught.phase, titleOf(caught), caught.held], ['open', 'a', true]);
  // Its earlier arrival is no longer waited for.
  assert.equal(run(caught, { type: 'arrived', turn: going.turn, clear: false }), caught);
  // What waited to be called is said then.
  assert.equal(titleOf(run(AT_HOME, { type: 'called', subject: visit('w'), talking: false })), 'w');
  // Called while its bubble is open: that bubble, now the user's.
  assert.deepEqual([run(open, { type: 'called', subject: visit('b'), talking: false })].map(at => [titleOf(at), at.held]), [['a', true]]);
});

test('called while an answer is written, it shows that answer', () => {
  assert.equal(run(AT_HOME, { type: 'called', subject: null, talking: true }).talking, true);
});

test('another page: it goes home; what the user called stays; on Ask there is nothing beside', () => {
  const at = { view: 'library' as const, now: NOW };
  assert.equal(run(open, { type: 'pageChanged', at }).phase, 'home');
  assert.equal(run(going, { type: 'pageChanged', at }).phase, 'home');
  const held = run(open, { type: 'taken' });
  assert.equal(run(held, { type: 'pageChanged', at }), held);
  assert.equal(run(held, { type: 'pageChanged', at: { view: 'ask', now: NOW } }).phase, 'home');
  assert.equal(run(AT_HOME, { type: 'pageChanged', at }), AT_HOME);
});

test('"Show me": its bubble closes, and it goes to the thing on the page that shows it', () => {
  const at = { view: 'library' as const, now: NOW };
  const seeks = run(open, { type: 'taken' }, { type: 'showMe' });
  assert.deepEqual([seeks.phase, seeks.seeks, seeks.held], ['going', true, false]);
  const there = run(seeks, { type: 'pageChanged', at });
  assert.deepEqual([there.phase, there.seeks, titleOf(there)], ['going', true, 'a']);
  assert.notEqual(there.turn, seeks.turn);
  // Arrived it is as any visit: the next page is the user's own.
  const again = run(there, { type: 'arrived', turn: there.turn, clear: true });
  assert.deepEqual([again.phase, again.seeks], ['open', false]);
  assert.equal(run(again, { type: 'pageChanged', at }).phase, 'home');
});

test('"Keep still" is offered on the first visit, until it is chosen', () => {
  const first = run(AT_HOME, { type: 'setOut', subject: visit('a'), first: true });
  const shown = run(first, { type: 'arrived', turn: first.turn, clear: true });
  assert.equal(shown.first, true);
  assert.equal(run(shown, { type: 'stilled' }).first, false);
});

test('what was said goes with the answer: the line, and all that it showed under it', () => {
  const subject = visit('a');
  assert.equal(saidOf(subject, 'Line of a'), 'Line of a');
  if (subject.kind === 'visit') subject.visit = { ...subject.visit, more: 'Every morning:\nread the mail' };
  assert.equal(saidOf(subject, 'Line of a'), 'Line of a\nEvery morning:\nread the mail');
  assert.equal(saidOf(null, ''), null);
});

test('a computer that misses more than one frame in a hundred does not walk, for half an hour', () => {
  const walk = (frames: number, late: number) => ({ at: 1000, gaps: [...Array(frames - late).fill(16.7), ...Array(late).fill(40)] });
  assert.equal(keepsTime(walk(200, 0), 1000), true);
  assert.equal(keepsTime(walk(200, 2), 1000), true);
  assert.equal(keepsTime(walk(200, 3), 1000), false);
  // Too few to judge by.
  assert.equal(keepsTime(walk(99, 99), 1000), true);
  const HALF_HOUR = 30 * 60_000;
  assert.equal(keepsTime(walk(200, 3), 999 + HALF_HOUR), false);
  assert.equal(keepsTime(walk(200, 3), 1000 + HALF_HOUR), true);
  // The walk after that is judged by itself, one before it together with the last.
  assert.deepEqual(paced(walk(200, 3), [16.7], 1000 + HALF_HOUR), { at: 1000 + HALF_HOUR, gaps: [16.7] });
  assert.equal(paced(walk(200, 3), [16.7], 2000).gaps.length, 201);
  assert.equal(paced(walk(200, 3), Array(400).fill(8), 2000).gaps.length, 300);
});

const near = run(going, { type: 'arrived', turn: going.turn, clear: true, near: true });

test("come for an approval of the answer being written, it stays near while that goes on, over the page's changes", () => {
  assert.deepEqual([near.phase, near.subject, near.talking, near.near, near.held], ['open', null, true, true, false]);
  assert.equal(near.turn, going.turn, 'it does not set out again');
  // Answered, another asked, a page opened by the assistant: it stands where it stood.
  assert.equal(run(near, { type: 'settled', busy: false }), near);
  assert.equal(run(near, setOut('b')), near);
  assert.equal(run(near, { type: 'pageChanged', at: { view: 'tasks', now: 0 } }), near);
  assert.equal(run(near, { type: 'pageChanged', at: { view: 'ask', now: 0 } }).phase, 'home');
  assert.equal(run(near, { type: 'closed' }).phase, 'home');
});

test('the answer over, it goes home, but not from under words being typed or an answer to them', () => {
  assert.equal(run(near, { type: 'ended', busy: false }).phase, 'home');
  assert.equal(run(near, { type: 'taken' }, { type: 'ended', busy: false }).phase, 'home', 'a press on the list is no wish to go on');
  const typing = run(near, { type: 'ended', busy: true });
  assert.deepEqual([typing.phase, typing.held, typing.near], ['open', true, false]);
  const said = run(near, { type: 'sent' });
  assert.equal(run(said, { type: 'ended', busy: false }), said);
  assert.equal(run(open, { type: 'ended', busy: false }), open, 'come for something else');
});

test('called on its way to such an approval, it shows the answer with all it asks', () => {
  const called = run(going, { type: 'called', subject: null, talking: true, own: true });
  assert.deepEqual([called.subject, called.talking, called.held], [null, true, true]);
});
