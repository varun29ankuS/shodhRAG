/**
 * Spoken words in a message box, Space held, and the download (features/listen). Run with Node 22.6+:
 *   node --experimental-strip-types --test app/tests/listenBox.test.ts
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { goByThemselves, joined, keyInTake } from '../src/features/listen/box.ts';
import { Download, percentOf } from '../src/features/listen/download.ts';
import type { Part } from '../src/features/listen/download.ts';
import { HOLD_MS, HoldSpace } from '../src/features/listen/holdSpace.ts';
import { takesYes } from '../src/features/inbox/model.ts';

test('spoken words follow what is in the box', () => {
  assert.equal(joined('', 'Hello.'), 'Hello.');
  assert.equal(joined('Dear Asha,', 'hello.'), 'Dear Asha, hello.');
  assert.equal(joined('One\n', 'two'), 'One\ntwo');
});

test('they go by themselves only as a plain message of their own', () => {
  const free = { before: '', blocked: false, asks: false };
  assert.equal(goByThemselves(free), true);
  assert.equal(goByThemselves({ ...free, before: ' \n' }), true);
  assert.equal(goByThemselves({ ...free, asks: true }), false, 'a spoken yes');
  assert.equal(goByThemselves({ ...free, before: 'half a typed' }), false);
  assert.equal(goByThemselves({ ...free, blocked: true }), false);
});

test('what waits for a decision takes a press, not words', () => {
  const item = (kind: string, data = {}) => ({ kind, status: 'needs_you', data }) as Parameters<typeof takesYes>[0];
  assert.equal(takesYes(item('approval')), true);
  assert.equal(takesYes(item('approval', { ownPrompt: true })), true, 'an email is sent only from its own prompt');
  assert.equal(takesYes(item('reminder', { choices: ['make', 'skip'] })), true);
  assert.equal(takesYes(item('automation', { approvalId: 'a1' })), true);
  assert.equal(takesYes(item('notice', { notice: { facts: { kind: 'suggested_automation' } } })), true);
  assert.equal(takesYes(item('notice', { notice: { facts: { kind: 'clash' } } })), false);
});

test('Esc ends a take; working on the words keeps them; Enter is the user’s own', () => {
  const key = (name: string, more = {}) => ({ key: name, composing: false, inBox: true, ...more });
  assert.equal(keyInTake('idle', key('Escape')), 'ignore');
  for (const phase of ['opening', 'listening', 'hearing', 'sending'] as const) {
    assert.equal(keyInTake(phase, key('Escape', { inBox: false })), 'cancel');
    assert.equal(keyInTake(phase, key('Escape', { composing: true })), 'ignore');
  }
  assert.equal(keyInTake('sending', key('ArrowLeft')), 'edit');
  assert.equal(keyInTake('sending', key('a', { inBox: false })), 'ignore');
  assert.equal(keyInTake('sending', key('Enter')), 'ignore');
  assert.equal(keyInTake('sending', key('Shift')), 'ignore');
  assert.equal(keyInTake('listening', key('a')), 'ignore');
});

function space() {
  const log: string[] = [];
  let due: (() => void) | null = null;
  const hold = new HoldSpace({
    begin: () => log.push('begin'),
    end: () => log.push('end'),
    drop: () => log.push('drop'),
    scroll: () => log.push('scroll'),
    after: (ms, run) => {
      assert.equal(ms, HOLD_MS);
      due = run;
      return () => { due = null; };
    },
  });
  return { hold, log, pass: () => { const run = due; due = null; run?.(); } };
}

test('Space scrolls when pressed briefly, and is talked into when held', () => {
  const brief = space();
  brief.hold.press();
  brief.hold.release();
  brief.pass();
  assert.deepEqual(brief.log, ['scroll']);

  const held = space();
  held.hold.press();
  held.pass();
  assert.equal(held.hold.down, true);
  held.hold.press();
  held.hold.release();
  held.hold.release();
  assert.deepEqual(held.log, ['begin', 'end']);
  assert.equal(held.hold.down, false);
});

test('a window left with Space down hears no more, and scrolls nothing', () => {
  const held = space();
  held.hold.press();
  held.pass();
  held.hold.leave();
  held.hold.release();
  assert.deepEqual(held.log, ['begin', 'drop']);
  const brief = space();
  brief.hold.press();
  brief.hold.leave();
  brief.pass();
  assert.deepEqual(brief.log, []);
});

function downloads(answers: Partial<Record<Part, () => Promise<void>>> = {}) {
  const log: string[] = [];
  const port = (part: Part) => ({
    install: async () => { log.push(`install ${part}`); await answers[part]?.(); },
    stop: async () => { log.push(`stop ${part}`); },
  });
  return { download: new Download({ listening: port('listening'), voice: port('voice') }), log };
}

test('both come, one after the other, once', async () => {
  const { download, log } = downloads();
  const running = download.run(['listening', 'voice']);
  assert.equal(download.get().part, 'listening');
  await Promise.all([running, download.run(['listening'])]);
  assert.deepEqual(log, ['install listening', 'install voice']);
  assert.deepEqual(download.get(), { part: null, parts: ['listening', 'voice'], problem: null });
});

test('Stop stops both, also when the first ended in that moment', async () => {
  for (const answer of [() => Promise.reject('install_stopped'), () => Promise.resolve()]) {
    let end: () => void = () => undefined;
    const { download, log } = downloads({ listening: async () => { await new Promise<void>(done => { end = done; }); await answer(); } });
    const running = download.run(['listening', 'voice']);
    await download.stop();
    end();
    await running;
    assert.deepEqual(log, ['install listening', 'stop listening']);
    assert.equal(download.get().problem, null);
  }
  const idle = downloads();
  await idle.download.stop();
  assert.deepEqual(idle.log, []);
});

test('a refusal says why, and one begun elsewhere is none', async () => {
  const quiet = console.error;
  console.error = () => undefined;
  try {
    const local = downloads({ listening: () => Promise.reject('Local-only mode is on, so Shodh downloads nothing.') });
    await local.download.run(['listening', 'voice']);
    assert.deepEqual([local.download.get().problem, local.log], ['localOnly', ['install listening']]);
    const failed = downloads({ voice: () => Promise.reject('no network') });
    await failed.download.run(['listening', 'voice']);
    assert.equal(failed.download.get().problem, 'failed');
    const elsewhere = downloads({ listening: () => Promise.reject('install_in_progress') });
    await elsewhere.download.run(['listening', 'voice']);
    assert.deepEqual([elsewhere.download.get().problem, elsewhere.log.length], [null, 2]);
  } finally {
    console.error = quiet;
  }
});

test('the percent is of all that was asked for, and full only when it is there', () => {
  const listening = { installed: false, presentBytes: 323, totalBytes: 646 };
  assert.equal(percentOf([]), 0);
  assert.equal(percentOf([listening]), 50);
  assert.equal(percentOf([listening, { installed: false, presentBytes: 0, totalBytes: 65 }]), 45);
  assert.equal(percentOf([{ ...listening, presentBytes: 646 }]), 99);
  assert.equal(percentOf([{ ...listening, installed: true, presentBytes: 0 }]), 100);
});
