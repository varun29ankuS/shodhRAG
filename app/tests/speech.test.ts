/**
 * What is said and when (features/voice/speech), with a clock, an engine and a player of the
 * test's own. Run with Node 22.6+:
 *   node --experimental-strip-types --test app/tests/speech.test.ts
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { Speech, samplesOf, stillToSay } from '../src/features/voice/speech.ts';
import type { Turn } from '../src/features/voice/speech.ts';

/** Each sentence is two pieces of a second; time passes only in `wait`. */
function setup(options: { sound?: boolean; fails?: string } = {}) {
  let now = 0;
  let end = 0;
  const said: string[] = [];
  const saidAt: number[] = [];
  const stopped: string[] = [];
  const failures: unknown[] = [];
  let silences = 0;
  const waits: { at: number; done: () => void }[] = [];
  const speech = new Speech({
    say: async text => {
      if (options.fails === text) throw new Error('engine');
      said.push(text);
      saidAt.push(now);
      let left = 2;
      return {
        next: async () => (left-- > 0 ? new Float32Array(24_000) : null),
        stop: () => { stopped.push(text); },
      };
    },
    player: {
      open: async () => options.sound !== false,
      push: () => { end = Math.max(end, now) + 1; },
      ahead: () => Math.max(0, end - now),
      stop: () => { silences += 1; end = 0; },
      rest: () => undefined,
    },
    wait: ms => new Promise(done => { waits.push({ at: now + ms / 1000, done }); }),
    failed: error => { failures.push(error); },
  });
  const settle = async () => { for (let i = 0; i < 60; i += 1) await Promise.resolve(); };
  /** Let `seconds` pass, waking what waits in order. */
  const pass = async (seconds: number) => {
    const until = now + seconds;
    await settle();
    for (;;) {
      waits.sort((a, b) => a.at - b.at);
      if (waits.length === 0 || waits[0].at > until) break;
      const next = waits.shift();
      if (!next) break;
      now = Math.max(now, next.at);
      next.done();
      await settle();
    }
    now = until;
  };
  return { speech, said, saidAt, stopped, failures, pass, silences: () => silences };
}

const turn = (over: Partial<Turn> = {}): Turn => ({ key: 'a', text: 'One is here. Two is here.', finished: true, voice: 'priya', ...over });

test('a finished answer is said sentence by sentence, then it is quiet', async () => {
  const t = setup();
  t.speech.begin(turn());
  assert.deepEqual(t.speech.get(), { key: 'a', phase: 'preparing' });
  await t.pass(0.1);
  assert.deepEqual(t.speech.get(), { key: 'a', phase: 'speaking' });
  assert.deepEqual(t.said, ['One is here.', 'Two is here.']);
  await t.pass(5);
  assert.deepEqual(t.speech.get(), { key: null, phase: 'idle' });
  assert.deepEqual(t.failures, []);
});

test('a long answer is made only a little ahead of what is heard', async () => {
  const t = setup();
  const text = Array.from({ length: 9 }, (_, i) => `Sentence ${'abcdefghi'[i]} is here.`).join(' ');
  t.speech.begin(turn({ text }));
  await t.pass(0.1);
  assert.equal(t.said.length, 3, 'four seconds and one sentence more');
  await t.pass(30);
  assert.equal(t.said.length, 9);
  t.saidAt.forEach((at, i) => { if (i > 2) assert.ok(at >= (i - 2) * 2 - 0.2, `sentence ${i} at ${at}`); });
});

test('the first sentence is said while the rest is written', async () => {
  const t = setup();
  t.speech.begin(turn({ text: 'One is here. Tw', finished: false }));
  await t.pass(0.5);
  assert.deepEqual(t.said, ['One is here.']);
  await t.pass(5);
  assert.deepEqual(t.speech.get(), { key: 'a', phase: 'preparing' }, 'silent, but not over');
  t.speech.update('a', 'One is here. Two is here.', true);
  await t.pass(0.5);
  assert.deepEqual(t.said, ['One is here.', 'Two is here.']);
  assert.equal(t.speech.get().phase, 'speaking');
});

test('a rewritten answer is not said twice', async () => {
  const t = setup();
  t.speech.begin(turn({ text: 'One is here. More comes', finished: false }));
  await t.pass(0.5);
  t.speech.update('a', 'Zero is new. One is here. Two is here.', true);
  await t.pass(10);
  assert.deepEqual(t.said, ['One is here.', 'Zero is new.', 'Two is here.']);
  assert.deepEqual(stillToSay(['a', 'a', 'b'], ['a']), ['a', 'b'], 'a sentence that comes twice is said twice');
});

test('quiet stops the sound and the sentence being made at once, and nothing more is said', async () => {
  const t = setup();
  t.speech.begin(turn({ text: 'One is here. Two is here. Three is here. Four is here.' }));
  await t.pass(0.1);
  const before = t.said.length;
  t.speech.quiet();
  assert.deepEqual(t.speech.get(), { key: null, phase: 'idle' });
  assert.equal(t.silences(), 1);
  await t.pass(20);
  assert.equal(t.said.length, before);
  t.speech.quiet();
  assert.equal(t.silences(), 1, 'nothing to stop');
});

test('quiet while the engine is asked stops what it then begins', async () => {
  const t = setup();
  t.speech.begin(turn());
  // `open` has answered, the first sentence is on its way.
  while (t.said.length === 0) await Promise.resolve();
  t.speech.quiet();
  await t.pass(5);
  assert.deepEqual(t.said, ['One is here.']);
  assert.deepEqual(t.stopped, ['One is here.']);
});

test('one voice at a time: another answer takes over', async () => {
  const t = setup();
  t.speech.begin(turn());
  await t.pass(0.1);
  t.speech.begin(turn({ key: 'b', text: 'Other words.' }));
  await t.pass(0.1);
  assert.deepEqual(t.speech.get(), { key: 'b', phase: 'speaking' });
  assert.equal(t.said.at(-1), 'Other words.');
  t.speech.update('a', 'One is here. Two is here. Late words.', true);
  await t.pass(10);
  assert.ok(!t.said.includes('Late words.'));
});

test('nothing new is said while the assistant waits for a decision', async () => {
  const t = setup();
  t.speech.hold(true);
  t.speech.begin(turn());
  await t.pass(5);
  assert.deepEqual(t.said, []);
  assert.equal(t.speech.get().key, 'a');
  t.speech.hold(false);
  await t.pass(10);
  assert.deepEqual(t.said, ['One is here.', 'Two is here.']);
});

test('lines are said until the answer has words; one that waits is replaced, and none is said over it', async () => {
  const t = setup();
  const line = (text: string, asks = false) => t.speech.line('a', { text, asks });
  assert.ok(t.speech.free('a'));
  t.speech.begin(turn({ text: '', finished: false }));
  line('Looking on the web.');
  assert.ok(!t.speech.free('a'), 'one waits');
  await t.pass(0.3);
  assert.deepEqual(t.said, ['Looking on the web.']);
  assert.ok(!t.speech.free('a'), 'it is being heard');
  line('Checking your tasks.');
  line('Reading files.');
  await t.pass(1);
  assert.equal(t.said.length, 1, 'no line is made while another is heard');
  await t.pass(1.4);
  assert.deepEqual(t.said, ['Looking on the web.', 'Reading files.'], 'the outdated one is dropped');
  line('Working on it.');
  t.speech.update('a', 'One is here. Tw', false);
  await t.pass(5);
  assert.deepEqual(t.said.slice(2), ['One is here.'], 'the answer came first, and the line is gone');
  t.speech.update('a', 'One is here. Two is here.', true);
  line('Too late.');
  await t.pass(5);
  assert.deepEqual(t.said.slice(2), ['One is here.', 'Two is here.'], 'no line changes what is still to say');
  assert.deepEqual(t.speech.get(), { key: null, phase: 'idle' });
});

test('a line of another answer is not said, and quiet drops the one that waits', async () => {
  const t = setup();
  t.speech.begin(turn({ text: '', finished: false }));
  t.speech.line('b', { text: 'Not this one.', asks: true });
  t.speech.line('a', { text: 'Reading files.', asks: false });
  t.speech.quiet();
  t.speech.line('a', { text: 'Reading files.', asks: false });
  await t.pass(5);
  assert.deepEqual(t.said, []);
});

test('while a decision is waited for, only the line that says so is said', async () => {
  const t = setup();
  t.speech.begin(turn({ text: 'One is here. Two', finished: false }));
  t.speech.hold(true);
  t.speech.line('a', { text: 'Reading files.', asks: false });
  await t.pass(1);
  assert.deepEqual(t.said, []);
  assert.ok(!t.speech.free('a'));
  t.speech.hold(true, 'microphone');
  t.speech.line('a', { text: 'I need your OK for this.', asks: true });
  await t.pass(1);
  assert.deepEqual(t.said, [], 'the user talks');
  t.speech.hold(false, 'microphone');
  await t.pass(5);
  assert.deepEqual(t.said, ['I need your OK for this.']);
  t.speech.hold(false);
  await t.pass(5);
  assert.deepEqual(t.said, ['I need your OK for this.', 'One is here.']);
});

test('a sentence that is made while the user begins to talk is not heard, and said later', async () => {
  const t = setup();
  t.speech.begin(turn());
  t.speech.hold(true, 'microphone');
  await t.pass(5);
  assert.deepEqual(t.said, []);
  t.speech.hold(false, 'microphone');
  const late = setup();
  late.speech.begin(turn());
  // Asked of the engine, and its sound is not there yet.
  while (late.said.length === 0) await Promise.resolve();
  late.speech.hold(true, 'microphone');
  await late.pass(3);
  assert.deepEqual(late.stopped, ['One is here.']);
  assert.equal(late.speech.get().phase, 'preparing');
  late.speech.hold(false, 'microphone');
  await late.pass(6);
  assert.deepEqual(late.said, ['One is here.', 'One is here.', 'Two is here.']);
});

test('without a sound output, or when the engine fails, it says so once and stops', async () => {
  const silent = setup({ sound: false });
  silent.speech.begin(turn());
  await silent.pass(5);
  assert.equal(silent.failures.length, 1);
  assert.deepEqual(silent.said, []);
  const broken = setup({ fails: 'Two is here.' });
  broken.speech.begin(turn());
  await broken.pass(5);
  assert.equal(broken.failures.length, 1);
  assert.deepEqual(broken.speech.get(), { key: null, phase: 'idle' });
});

test('sound is read however the webview hands it over', () => {
  const bytes = new Uint8Array(new Float32Array([0.5, -1]).buffer);
  const shifted = new Uint8Array(9);
  shifted.set(bytes, 1);
  for (const given of [bytes.buffer, bytes, shifted.subarray(1), [...bytes]]) assert.deepEqual([...samplesOf(given)], [0.5, -1]);
  assert.equal(samplesOf(new ArrayBuffer(0)).length, 0);
  assert.throws(() => samplesOf('text'));
});
