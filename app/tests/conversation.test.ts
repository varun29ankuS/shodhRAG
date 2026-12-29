/**
 * Conversations (features/listen/conversation): the microphone, the engine, the voice and the
 * box are the test's own, and time is the sound itself. The engine here follows the rules of
 * `listen_commands.rs` and `ending.rs`: a pause of a second ends a take, eight silent seconds
 * are nothing, and sixty are the longest. Run with Node 22.6+:
 *   node --experimental-strip-types --test app/tests/conversation.test.ts
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { Conversation, ENDS_AFTER_S, SENDS_AFTER_S } from '../src/features/listen/conversation.ts';
import type { ConversationPorts, TalkBox } from '../src/features/listen/conversation.ts';
import type { Doing } from '../src/features/listen/conversing.ts';
import { MicrophoneError } from '../src/features/listen/take.ts';
import type { MicrophoneEvents, Trouble } from '../src/features/listen/take.ts';
import type { SpeechState } from '../src/features/voice/speech.ts';

const RATE = 1_000;
const BLOCK_S = 0.04;
const turn = () => new Promise<void>(done => setImmediate(done));
/** In the sound: silence, a noise without words, and from 10 on the number of a word. */
const NOISE = 1;
const WORDS = ['One', 'two', 'three', 'four', 'five', 'six'];

function setup(options: { text?: string; startFails?: unknown; openFails?: unknown } = {}) {
  let ids = 0;
  let engine: { id: number; sound: number[]; ended: boolean; finishing: boolean } | null = null;
  const log: string[] = [];
  const takes: number[][] = [];
  const spoken = (sound: number[]) => sound.some(s => s > 0);
  const doings: (Doing | null)[] = [];
  let events: MicrophoneEvents | null = null;
  let light = false;
  let opened = 0;
  let failFeed: unknown = null;
  /** Seconds of sound that pass while words are written. */
  let slow: Promise<void> | null = null;
  let speech: SpeechState = { key: null, phase: 'idle' };
  const voiceListeners = new Set<() => void>();
  const voice = (next: SpeechState) => { speech = next; for (const l of [...voiceListeners]) l(); };
  let held = false;
  const box: TalkBox = { text: options.text ?? '', settled: true, blocked: false, starting: false, asks: false, busy: false };
  const sent: string[] = [];
  const over: (Trouble | 'silence' | null)[] = [];
  let takesMessage = true;

  const ports: ConversationPorts = {
    start: async goesOn => {
      await turn();
      if (options.startFails) throw options.startFails;
      if (!goesOn) voice({ key: null, phase: 'idle' });
      ids += 1;
      log.push(`start ${goesOn}`);
      engine = { id: ids, sound: [], ended: false, finishing: false };
      return { id: ids, sampleRate: RATE, longestSeconds: 60, mostBytes: 8_000 };
    },
    feed: async (id, at, samples) => {
      await turn();
      if (failFeed) throw failFeed;
      if (!engine || engine.id !== id || engine.finishing) throw 'listening_take_over';
      assert.equal(at, engine.sound.length, 'in order');
      for (const sample of samples.subarray(0, 60 * RATE - engine.sound.length)) {
        engine.sound.push(sample);
        engine.ended ||= spoken(engine.sound) && !spoken(engine.sound.slice(-RATE));
      }
      const { sound } = engine;
      const state = engine.ended ? 'ended' : sound.length >= 60 * RATE ? 'full' : spoken(sound) ? 'talking' : sound.length >= 8 * RATE ? 'nothing' : 'waiting';
      return { state, samples: sound.length };
    },
    finish: async id => {
      assert.ok(engine && engine.id === id && !engine.finishing);
      const mine = engine;
      mine.finishing = true;
      takes.push(mine.sound);
      if (slow) await slow;
      if (engine !== mine) return { outcome: 'cancelled' };
      engine = null;
      const words = [...new Set(mine.sound.filter(s => s >= 10))].map(s => WORDS[s - 10]);
      return words.length > 0 ? { outcome: 'words', words: words.join(' ') } : { outcome: 'nothing' };
    },
    drop: id => { log.push(`drop ${id}`); if (engine?.id === id) engine = null; },
    open: async (_rate, given, closed) => {
      opened += 1;
      if (options.openFails) throw options.openFails;
      events = given;
      light = true;
      closed.addEventListener('abort', () => { light = false; });
      return { end: async () => undefined };
    },
    voice: {
      get: () => speech,
      subscribe: l => { voiceListeners.add(l); return () => { voiceListeners.delete(l); }; },
      quiet: () => { log.push('quiet'); voice({ key: null, phase: 'idle' }); },
      hold: on => { held = on; },
    },
    show: doing => { if (doings.at(-1) !== doing) doings.push(doing); },
  };
  const talk = new Conversation(ports, {
    read: () => ({ ...box }),
    write: text => { box.text = text; },
    send: () => {
      if (!takesMessage) return;
      sent.push(box.text);
      box.text = '';
      box.busy = true;
    },
    over: why => { over.push(why); },
  });
  const hear = async (value: number, seconds: number) => {
    for (let left = Math.round(seconds / BLOCK_S); left > 0; left -= 1) {
      events?.sound(new Float32Array(BLOCK_S * RATE).fill(value), value > 0 ? 0.5 : 0);
      for (let i = 0; i < 12; i += 1) await turn();
    }
  };
  return {
    talk, box, sent, over, log, takes, doings, hear,
    say: (word: number, seconds = 0.6) => hear(10 + word, seconds),
    silence: (seconds: number) => hear(0, seconds),
    begin: async () => { void talk.begin(); for (let i = 0; i < 4; i += 1) await turn(); await hear(0, 0.2); },
    doing: () => doings.at(-1),
    light: () => light,
    opened: () => opened,
    held: () => held,
    events: () => events,
    voice,
    set: (change: Partial<TalkBox>) => { Object.assign(box, change); talk.look(); },
    refuse: () => { takesMessage = false; },
    failWith: (error: unknown) => { failFeed = error; },
    /** The writing takes until the returned function is called. */
    writes: () => { let done = () => undefined as void; slow = new Promise(d => { done = () => { slow = null; d(); }; }); return () => done(); },
    lose: () => { engine = null; },
    /** Shodh answers: words, then its voice. */
    answer: async (seconds = 1) => {
      box.busy = true;
      talk.look();
      voice({ key: 'r', phase: 'speaking' });
      await hear(13, seconds);
      box.busy = false;
      talk.look();
      voice({ key: null, phase: 'idle' });
    },
  };
}

test('said, silent for two seconds, sent without a press; answered aloud; and it listens again', async () => {
  const at = setup();
  void at.talk.begin();
  assert.equal(at.doing(), undefined);
  await turn();
  await turn();
  await at.silence(0.2);
  assert.equal(at.doing(), 'listening');
  await at.say(0);
  assert.ok(at.held(), 'Shodh says nothing into it');
  await at.silence(1.2);
  assert.equal(at.box.text, 'One', 'the words are seen before they go');
  assert.deepEqual(at.sent, []);
  await at.silence(SENDS_AFTER_S - 1.2 - 0.3);
  assert.deepEqual(at.sent, [], 'two seconds are not over');
  await at.silence(0.6);
  assert.deepEqual(at.sent, ['One']);
  assert.equal(at.doing(), 'thinking');
  assert.ok(!at.held());
  await at.answer();
  assert.equal(at.doing(), 'listening');
  await at.silence(0.5);
  await at.say(1);
  await at.silence(2.4);
  assert.deepEqual(at.sent, ['One', 'two']);
  assert.equal(at.opened(), 1, 'the microphone was opened once');
  assert.ok(at.light());
  assert.deepEqual(at.log.filter(l => l === 'start false').length, 1, 'only the first take makes Shodh quiet');
});

test('more words after a pause join the message', async () => {
  const at = setup();
  await at.begin();
  await at.say(0);
  await at.silence(1.5);
  assert.equal(at.box.text, 'One');
  await at.say(1);
  await at.silence(1.3);
  assert.deepEqual(at.sent, []);
  assert.equal(at.box.text, 'One two');
  await at.say(2, 3);
  await at.silence(2.4);
  assert.deepEqual(at.sent, ['One two three']);
});

test('what is said while words are written is not lost, and keeps them from going', async () => {
  const at = setup();
  await at.begin();
  const written = at.writes();
  await at.say(0);
  await at.silence(1.1);
  // Longer than the silence that sends: it was no silence.
  await at.say(1, 0.4);
  await at.say(2, 0.4);
  await at.silence(0.5);
  await at.say(3, 0.4);
  assert.equal(at.box.text, '');
  written();
  await at.silence(0.4);
  assert.equal(at.box.text, 'One');
  assert.deepEqual(at.sent, []);
  await at.silence(2);
  assert.deepEqual(at.sent, ['One two three four']);
  const all = at.takes.flat().filter(s => s >= 10);
  assert.ok(Math.abs(all.length - 1.8 * RATE) <= RATE * 0.05, `${all.length} samples of words`);
});

test('silence that passed while words were written counts', async () => {
  const at = setup();
  await at.begin();
  const written = at.writes();
  await at.say(0);
  await at.silence(2.3);
  assert.deepEqual(at.sent, []);
  written();
  await at.silence(0.2);
  assert.deepEqual(at.sent, ['One']);
});

test('a noise only delays the words that are about to go', async () => {
  const at = setup();
  await at.begin();
  await at.say(0);
  await at.silence(1.4);
  await at.hear(NOISE, 0.2);
  await at.silence(1.1);
  assert.deepEqual(at.sent, []);
  await at.silence(1.2);
  assert.deepEqual(at.sent, ['One']);
  const alone = setup();
  await alone.begin();
  await alone.hear(NOISE, 0.4);
  await alone.silence(4);
  assert.deepEqual(alone.sent, []);
  assert.equal(alone.box.text, '');
  assert.deepEqual(alone.over, []);
  assert.equal(alone.doing(), 'listening');
});

test('words go into an answer that is being written, once it takes them', async () => {
  const at = setup();
  await at.begin();
  await at.say(0);
  await at.silence(2.4);
  at.set({ busy: true, starting: true });
  await at.say(1);
  await at.silence(4);
  assert.deepEqual(at.sent, ['One'], 'it has not begun');
  assert.equal(at.box.text, 'two');
  at.set({ starting: false });
  await at.silence(0.2);
  assert.deepEqual(at.sent, ['One', 'two']);
});

test('what is heard while Shodh speaks, and just after, is dropped', async () => {
  const at = setup();
  await at.begin();
  at.voice({ key: 'r', phase: 'speaking' });
  await at.say(0, 3);
  assert.equal(at.doing(), 'speaking');
  at.voice({ key: 'r', phase: 'preparing' });
  await at.say(0, 0.3);
  assert.equal(at.doing(), 'thinking', 'between two sentences');
  await at.silence(0.3);
  await at.say(1);
  await at.silence(2.4);
  assert.deepEqual(at.sent, ['two']);
  assert.equal(at.takes.flat().filter(s => s === 10).length, 0, 'nothing of it reached the engine');
});

test('stopped by a press, it listens at once', async () => {
  const at = setup();
  await at.begin();
  at.talk.interrupt();
  assert.equal(at.log.filter(l => l === 'quiet').length, 1, 'nothing to stop');
  at.voice({ key: 'r', phase: 'speaking' });
  await at.silence(1);
  at.talk.interrupt();
  assert.equal(at.doing(), 'listening');
  await at.silence(0.2);
  await at.say(0, 0.3);
  await at.silence(2.4);
  assert.deepEqual(at.sent, ['One']);
});

test('a spoken yes answers nothing: it stays in the box', async () => {
  const at = setup();
  await at.begin();
  at.set({ busy: true, asks: true });
  await at.silence(0.2);
  assert.equal(at.doing(), 'waits');
  await at.say(0);
  assert.equal(at.doing(), 'listening');
  await at.silence(5);
  assert.deepEqual(at.sent, []);
  assert.equal(at.box.text, 'One');
  assert.equal(at.doing(), 'waits');
  // Answered with a click, what was said meanwhile still waits for the user.
  at.set({ asks: false });
  await at.silence(5);
  await at.say(1);
  await at.silence(5);
  assert.deepEqual(at.sent, []);
  assert.equal(at.box.text, 'One two');
  // Sent or taken out by the user, the talk goes on.
  at.set({ text: '' });
  await at.say(2);
  await at.silence(2.4);
  assert.deepEqual(at.sent, ['three']);
});

test('a question that comes while the user talks, or before their words go, keeps them too', async () => {
  for (const when of ['talking', 'writing', 'before they go'] as const) {
    const at = setup();
    await at.begin();
    const written = when === 'writing' ? at.writes() : null;
    await at.say(0);
    if (when !== 'talking') await at.silence(1.3);
    at.set({ busy: true, asks: true });
    if (when === 'talking') await at.say(0);
    // Gone again before the words are there.
    at.set({ asks: false });
    written?.();
    await at.silence(5);
    assert.deepEqual(at.sent, [], when);
    assert.equal(at.box.text, 'One', when);
    assert.equal(at.doing(), 'waits', when);
  }
});

test('where nothing can be sent the words wait for the user', async () => {
  const at = setup();
  await at.begin();
  at.set({ blocked: true });
  await at.say(0);
  await at.silence(3);
  assert.deepEqual(at.sent, []);
  assert.equal(at.box.text, 'One');
  assert.equal(at.doing(), 'waits');
  const refused = setup();
  refused.refuse();
  await refused.begin();
  await refused.say(0);
  await refused.silence(5);
  assert.equal(refused.box.text, 'One');
  assert.equal(refused.doing(), 'waits');
  await refused.say(1);
  await refused.silence(3);
  assert.equal(refused.box.text, 'One two', 'a message that was not taken is not sent twice');
});

test('typed words are never sent by themselves, nor words the user worked on', async () => {
  const typed = setup({ text: 'Dear Asha,' });
  await typed.begin();
  await typed.say(0);
  await typed.silence(5);
  assert.deepEqual(typed.sent, []);
  assert.equal(typed.box.text, 'Dear Asha, One');
  const ways = {
    typing: (at: ReturnType<typeof setup>) => at.set({ text: 'One!' }),
    'an arrow': (at: ReturnType<typeof setup>) => at.talk.edit(),
  };
  for (const [way, act] of Object.entries(ways)) {
    const at = setup();
    await at.begin();
    await at.say(0);
    await at.silence(1.4);
    act(at);
    await at.silence(5);
    assert.deepEqual(at.sent, [], way);
    assert.ok(at.light(), way);
  }
});

test('words not on screen yet are not taken for the user’s own', async () => {
  const at = setup();
  await at.begin();
  at.box.settled = false;
  await at.say(0);
  await at.silence(3);
  assert.deepEqual(at.sent, []);
  at.set({ settled: true });
  await at.silence(0.2);
  assert.deepEqual(at.sent, ['One']);
});

test('silence is nothing to tell; a word across two silent takes is whole; after two minutes it ends', async () => {
  const at = setup();
  await at.begin();
  await at.silence(7.7);
  await at.say(0, 0.4);
  await at.silence(2.4);
  assert.deepEqual(at.sent, ['One']);
  assert.ok(at.takes[0].filter(s => s === 10).length >= 0.4 * RATE - 1, 'its beginning was fed again');
  // A long answer is no silence.
  await at.silence(ENDS_AFTER_S + 10);
  assert.deepEqual(at.over, []);
  at.set({ busy: false });
  await at.silence(ENDS_AFTER_S - 5);
  assert.deepEqual(at.over, []);
  assert.equal(at.doing(), 'listening');
  await at.silence(6);
  assert.deepEqual(at.over, ['silence']);
  assert.ok(!at.light());
  assert.equal(at.doing(), null);
});

test('words left in the box do not end it while an answer is still written', async () => {
  const at = setup();
  await at.begin();
  await at.say(0, 1);
  await at.silence(2.4);
  assert.deepEqual(at.sent, ['One']);
  at.set({ busy: true });
  await at.say(1, 1);
  await at.silence(1.2);
  at.talk.edit();
  assert.equal(at.doing(), 'waits');
  await at.silence(ENDS_AFTER_S + 10);
  assert.deepEqual(at.over, []);
  at.set({ busy: false });
  await at.silence(ENDS_AFTER_S + 1);
  assert.deepEqual(at.over, ['silence']);
});

test('a take that is full goes on in the next one', async () => {
  const at = setup();
  await at.begin();
  await at.say(0, 40);
  await at.say(1, 30);
  assert.equal(at.box.text, 'One two');
  assert.deepEqual(at.sent, []);
  await at.say(2, 5);
  await at.silence(2.4);
  assert.equal(at.sent.length, 1);
  assert.equal(at.sent[0], 'One two two three');
  assert.ok(Math.abs(at.takes.flat().filter(s => s >= 10).length - 75 * RATE) <= 0.1 * RATE, 'no sound was lost');
});

test('ended, the microphone is dark, the voice quiet, and nothing goes any more', async () => {
  const moments = {
    listening: async () => undefined,
    talking: (at: ReturnType<typeof setup>) => at.say(0),
    writing: async (at: ReturnType<typeof setup>) => { at.writes(); await at.say(0); await at.silence(1.2); },
    'about to go': async (at: ReturnType<typeof setup>) => { await at.say(0); await at.silence(1.4); },
    speaking: async (at: ReturnType<typeof setup>) => { at.voice({ key: 'r', phase: 'speaking' }); await at.silence(0.2); },
  };
  for (const [moment, reach] of Object.entries(moments)) {
    const at = setup();
    await at.begin();
    await reach(at);
    at.talk.end();
    assert.ok(!at.light(), moment);
    assert.equal(at.doing(), null, moment);
    assert.ok(!at.held(), moment);
    assert.equal(at.log.at(-1), 'quiet', moment);
    assert.ok(at.log.some(l => l.startsWith('drop')), moment);
    await at.silence(5);
    at.talk.end();
    assert.deepEqual(at.sent, [], moment);
    assert.deepEqual(at.over, [null], `${moment}: told once`);
  }
  // Before the microphone is open.
  const early = setup();
  void early.talk.begin();
  early.talk.end();
  for (let i = 0; i < 5; i += 1) await turn();
  assert.equal(early.opened(), 0);
  assert.deepEqual(early.log.filter(l => l.startsWith('drop')), ['drop 1'], 'the take that came late is dropped');
});

test('an error ends it and says what dictation says', async () => {
  const cases: [string, Parameters<typeof setup>[0], ((at: ReturnType<typeof setup>) => void) | null, Trouble | null][] = [
    ['not installed', { startFails: 'listening_not_installed' }, null, { kind: 'notInstalled' }],
    ['no memory', { startFails: 'Not enough free memory to listen.' }, null, { kind: 'failed', why: 'Not enough free memory to listen.' }],
    ['in the background', { startFails: 'listening_in_background' }, null, null],
    ['denied', { openFails: new MicrophoneError('denied') }, null, { kind: 'denied' }],
    ['pulled out', {}, at => at.events()?.lost(), { kind: 'noMicrophone' }],
    ['the engine', {}, at => at.failWith('Listening stopped. Try again.'), { kind: 'failed', why: 'Listening stopped. Try again.' }],
    ['the window gone', {}, at => at.lose(), null],
  ];
  const { error } = console;
  console.error = () => undefined;
  try {
    for (const [name, options, then, trouble] of cases) {
      const at = setup(options);
      await at.begin();
      then?.(at);
      await at.silence(0.5);
      assert.deepEqual(at.over, [trouble], name);
      assert.ok(!at.light(), name);
      assert.equal(at.doing(), null, name);
    }
  } finally {
    console.error = error;
  }
});
