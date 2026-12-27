/**
 * Takes: the microphone, the engine and the words (features/listen/take), with ports of the
 * test's own. Run with Node 22.6+:
 *   node --experimental-strip-types --test app/tests/listenTake.test.ts
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { ENDS_BY_ITSELF, MicrophoneError, SENDS_AFTER_MS, Takes } from '../src/features/listen/take.ts';
import type { Begun, Feeding, MicrophoneEvents, Outcome, Trouble } from '../src/features/listen/take.ts';

const BEGUN: Begun = { id: 1, sampleRate: 16_000, longestSeconds: 60, mostBytes: 128_000 };
const turn = () => new Promise<void>(done => setImmediate(done));

interface Options {
  start?: () => Promise<Begun>;
  feed?: (at: number, length: number) => Promise<Feeding> | Feeding;
  finish?: () => Promise<Outcome>;
  open?: () => Promise<void>;
  goes?: boolean;
  /** What the microphone still hands over when it is closed. */
  tail?: number;
}

function setup(options: Options = {}) {
  const log: string[] = [];
  const troubles: Trouble[] = [];
  const said: string[] = [];
  const fed: { id: number; at: number; samples: Float32Array }[] = [];
  const levels: number[] = [];
  let ids = 0;
  let sent = 0;
  let later: { ms: number; run: () => void } | null = null;
  /** Each microphone there was, and whether its light is on. */
  const microphones: { on: boolean; events: MicrophoneEvents }[] = [];
  const takes = new Takes({
    start: async () => {
      const begun = await (options.start?.() ?? Promise.resolve(BEGUN));
      ids += 1;
      return { ...begun, id: ids };
    },
    feed: async (id, at, samples) => {
      fed.push({ id, at, samples });
      return options.feed?.(at, samples.length) ?? { state: 'talking', samples: at + samples.length };
    },
    finish: async id => {
      log.push(`finish ${id}`);
      return options.finish?.() ?? { outcome: 'words', words: 'Book the hall' };
    },
    drop: id => { log.push(`drop ${id}`); },
    open: async (_rate, events, over) => {
      const microphone = { on: true, events };
      microphones.push(microphone);
      over.addEventListener('abort', () => { microphone.on = false; });
      await options.open?.();
      if (over.aborted) throw new Error('aborted');
      return {
        end: async () => {
          if (options.tail) events.sound(new Float32Array(options.tail).fill(9), 0);
          microphone.on = false;
        },
      };
    },
    quiet: () => { log.push('quiet'); },
    after: (ms, run) => {
      const mine = { ms, run };
      later = mine;
      return () => { if (later === mine) later = null; };
    },
  });
  takes.onLevel(level => levels.push(level));
  const listener = {
    words: (words: string) => { said.push(words); return options.goes ?? true; },
    send: () => { sent += 1; },
    trouble: (trouble: Trouble) => { troubles.push(trouble); },
  };
  const at = {
    takes, listener, log, troubles, said, fed, levels, microphones,
    phase: () => takes.get().phase,
    sent: () => sent,
    waits: () => later?.ms ?? null,
    pass: () => { const due = later; later = null; due?.run(); },
    hear: async (samples = 1_600, level = 0.5) => { microphones.at(-1)?.events.sound(new Float32Array(samples).fill(1), level); await turn(); },
    begin: async () => { takes.begin(listener); await turn(); },
    dark: () => microphones.every(m => !m.on),
  };
  return at;
}

test('a take: opened, heard, ended, its words shown and then sent', async () => {
  const at = setup({ tail: 700 });
  at.takes.begin(at.listener);
  assert.equal(at.phase(), 'opening');
  assert.deepEqual(at.log, ['quiet'], 'the voice is quiet before anything else');
  await turn();
  assert.equal(at.phase(), 'opening', 'it says that it listens before it hears');
  await at.hear(1_600, 0.7);
  assert.equal(at.phase(), 'listening');
  await at.hear(640);
  assert.equal(at.fed.length, 1, 'too little to send on');
  await at.hear(1_000);
  at.takes.finish();
  assert.equal(at.phase(), 'hearing');
  await turn();
  assert.deepEqual(at.fed.map(f => [f.at, f.samples.length]), [[0, 1_600], [1_600, 1_640], [3_240, 700]]);
  assert.equal(at.fed[2].samples[0], 9, 'the last sound came last');
  assert.deepEqual(at.log, ['quiet', 'finish 1']);
  assert.ok(at.dark());
  assert.deepEqual(at.said, ['Book the hall']);
  assert.equal(at.phase(), 'sending');
  assert.equal(at.sent(), 0);
  assert.equal(at.waits(), SENDS_AFTER_MS);
  at.pass();
  assert.equal(at.sent(), 1);
  assert.equal(at.phase(), 'idle');
  assert.deepEqual(at.levels, [0.7, 0.5, 0.5, 0]);
  assert.deepEqual(at.troubles, []);
});

test('words can be kept from going, and stay in the box', async () => {
  for (const goes of [true, false]) {
    const at = setup({ goes });
    await at.begin();
    await at.hear();
    at.takes.finish();
    await turn();
    if (goes) at.takes.cancel();
    assert.equal(at.phase(), 'idle');
    at.pass();
    assert.equal(at.sent(), 0);
    assert.deepEqual(at.said, ['Book the hall']);
    assert.ok(!at.log.some(line => line.startsWith('drop')), 'the engine let go of it already');
  }
});

test('one piece at a time, in order, and none too large', async () => {
  let going = 0;
  const waiting: (() => void)[] = [];
  const at = setup({
    feed: async (from, length) => {
      going += 1;
      assert.equal(going, 1, 'two at once');
      await new Promise<void>(done => waiting.push(done));
      going -= 1;
      return { state: 'talking', samples: from + length };
    },
  });
  await at.begin();
  for (let i = 0; i < 50; i++) await at.hear(1_600);
  for (let i = 0; i < 6; i++) {
    waiting.shift()?.();
    await turn();
  }
  let next = 0;
  for (const { at: from, samples } of at.fed) {
    assert.equal(from, next);
    assert.ok(samples.byteLength <= BEGUN.mostBytes);
    next += samples.length;
  }
  assert.equal(next, 80_000);
});

test('a pause does not end it; a full take ends also after one, and its words wait for a press', async () => {
  assert.equal(ENDS_BY_ITSELF, false);
  // The engine goes on saying "ended" once the user has paused, also when it takes no more.
  const most = BEGUN.sampleRate * BEGUN.longestSeconds;
  const at = setup({ feed: (from, length) => ({ state: 'ended', samples: Math.min(most, from + length) }) });
  await at.begin();
  for (let i = 0; i < 59; i++) await at.hear(16_000);
  assert.equal(at.phase(), 'listening');
  await at.hear(20_000);
  await turn();
  assert.equal(at.phase(), 'idle');
  assert.deepEqual(at.said, ['Book the hall']);
  assert.equal(at.sent(), 0);
  assert.ok(at.dark());
  await at.hear(16_000);
  assert.equal(at.fed.at(-1)?.at, 59 * 16_000, 'nothing is sent after it is full');
});

test('full by the engine’s own word ends it too', async () => {
  const at = setup({ feed: (from, length) => ({ state: 'full', samples: from + length }) });
  await at.begin();
  await at.hear();
  await turn();
  assert.equal(at.phase(), 'idle');
  assert.deepEqual(at.said, ['Book the hall']);
  assert.equal(at.sent(), 0);
});

test('nothing said: closed, dropped and told once', async () => {
  const at = setup({ feed: (from, length) => ({ state: 'nothing', samples: from + length }) });
  await at.begin();
  await at.hear();
  assert.equal(at.phase(), 'idle');
  assert.ok(at.dark());
  assert.deepEqual(at.troubles, [{ kind: 'nothing' }]);
  assert.deepEqual(at.log, ['quiet', 'drop 1']);

  const silent = setup({ finish: async () => ({ outcome: 'nothing' }) });
  await silent.begin();
  await silent.hear();
  silent.takes.finish();
  await turn();
  assert.deepEqual([silent.phase(), silent.troubles, silent.said], ['idle', [{ kind: 'nothing' }], []]);
});

test('wherever it is cancelled, the microphone is closed and nothing comes of it', async () => {
  // While the engine begins.
  let begin: (begun: Begun) => void = () => undefined;
  const early = setup({ start: () => new Promise(done => { begin = done; }) });
  await early.begin();
  early.takes.cancel();
  begin(BEGUN);
  await turn();
  assert.equal(early.microphones.length, 0, 'it was opened after all');
  assert.deepEqual(early.log, ['quiet', 'drop 1']);

  // While the system asks the user.
  let allow: () => void = () => undefined;
  const asked = setup({ open: () => new Promise(done => { allow = done; }) });
  await asked.begin();
  asked.takes.cancel();
  assert.ok(asked.dark());
  allow();
  await turn();
  assert.deepEqual([asked.phase(), asked.troubles], ['idle', []]);

  // While it listens.
  const heard = setup();
  await heard.begin();
  await heard.hear();
  heard.takes.cancel();
  assert.ok(heard.dark());
  await heard.hear();
  assert.deepEqual([heard.phase(), heard.fed.length, heard.log.at(-1)], ['idle', 1, 'drop 1']);

  // While the words are made.
  let words: (outcome: Outcome) => void = () => undefined;
  const late = setup({ finish: () => new Promise(done => { words = done; }) });
  await late.begin();
  await late.hear();
  late.takes.finish();
  await turn();
  late.takes.cancel();
  words({ outcome: 'words', words: 'Too late' });
  await turn();
  assert.deepEqual([late.phase(), late.said, late.log.at(-1), late.dark()], ['idle', [], 'drop 1', true]);
});

test('let go before anything was heard, there is nothing to say', async () => {
  const at = setup();
  await at.begin();
  at.takes.finish();
  assert.equal(at.phase(), 'idle');
  assert.ok(at.dark());
  assert.deepEqual(at.troubles, []);
});

test('another take ends the one before', async () => {
  const at = setup();
  await at.begin();
  await at.hear();
  const other = { ...at.listener };
  at.takes.begin(other);
  await turn();
  assert.deepEqual(at.microphones.map(m => m.on), [false, true]);
  assert.equal(at.takes.get().listener, other);
  assert.deepEqual(at.log, ['quiet', 'drop 1', 'quiet']);
});

test('what goes wrong is told in plain kinds, and closes the microphone', async () => {
  const refused = async (error: unknown) => {
    const at = setup({ start: () => Promise.reject(error) });
    await at.begin();
    assert.equal(at.phase(), 'idle');
    return at.troubles;
  };
  const quiet = console.error;
  console.error = () => undefined;
  try {
    assert.deepEqual(await refused('listening_not_installed'), [{ kind: 'notInstalled' }]);
    assert.deepEqual(await refused('listening_in_background'), []);
    assert.deepEqual(await refused('listening_take_over'), []);
    assert.deepEqual(await refused('Not enough free memory to listen. Close an app and try again.'), [{ kind: 'failed', why: 'Not enough free memory to listen. Close an app and try again.' }]);
    assert.deepEqual(await refused('listening_out_of_order'), [{ kind: 'failed', why: null }]);
    assert.deepEqual(await refused(new TypeError('x is not a function.')), [{ kind: 'failed', why: null }]);

    for (const kind of ['denied', 'noMicrophone'] as const) {
      const at = setup({ open: () => Promise.reject(new MicrophoneError(kind)) });
      await at.begin();
      assert.deepEqual([at.phase(), at.troubles, at.log.at(-1), at.dark()], ['idle', [{ kind }], 'drop 1', true]);
    }
    const lost = setup();
    await lost.begin();
    await lost.hear();
    lost.microphones[0].events.lost();
    assert.deepEqual([lost.phase(), lost.troubles, lost.dark()], ['idle', [{ kind: 'noMicrophone' }], true]);

    const broken = setup({ feed: () => Promise.reject('listening_out_of_order') });
    await broken.begin();
    await broken.hear();
    assert.deepEqual([broken.phase(), broken.troubles, broken.dark()], ['idle', [{ kind: 'failed', why: null }], true]);
  } finally {
    console.error = quiet;
  }
});
