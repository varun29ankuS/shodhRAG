/**
 * Says one text at a time: an answer (while it is written, or a finished one) or a voice's
 * sample. The engine is asked for the next sentence only when the sound is about to run out,
 * so a long answer never queues up and going quiet loses nothing. A sentence that failed ends
 * the turn; nothing is tried again by itself.
 *
 * Pure: the engine, the sound and the clock are ports (`app/tests/speech.test.ts`).
 */
import { spokenSentences } from './spokenText.ts';

export type VoiceId = 'priya' | 'aditya';

/** A sentence being made: its sound in order, null once it is over. */
export interface Utterance {
  next: () => Promise<Float32Array | null>;
  /** Stop making it. */
  stop: () => void;
}

export interface Player {
  /** Ready the sound output. False when the system gives none. */
  open: () => Promise<boolean>;
  push: (samples: Float32Array) => void;
  /** Seconds of sound not heard yet. */
  ahead: () => number;
  /** Silence now. */
  stop: () => void;
  /** Everything was heard: the output may rest. */
  rest: () => void;
}

export interface SpeechPorts {
  say: (text: string, voice: VoiceId) => Promise<Utterance>;
  player: Player;
  wait: (ms: number) => Promise<void>;
  /** Told once when a turn ends without its sound. */
  failed: (error: unknown) => void;
}

export interface SpeechState {
  /** What is said now (`speechKey`), or null. */
  key: string | null;
  /** `preparing`: nothing is heard at this moment. */
  phase: 'idle' | 'preparing' | 'speaking';
}

export interface Turn {
  key: string;
  /** The answer in Markdown, as far as it is written. */
  text: string;
  /** It will not grow. */
  finished: boolean;
  voice: VoiceId;
}

interface Running extends Turn {
  /** Sentences begun, in order. */
  said: string[];
  /** Sentences known and not begun. */
  queue: string[];
  /** The text and end the queue was read from. */
  read: { text: string; finished: boolean } | null;
  /** The sentence being made. */
  utterance: Utterance | null;
}

/** The next sentence is made when less than this is left to hear (seconds). */
const AHEAD_S = 4;
const POLL_MS = 100;
/** How often a growing answer is read again: reading a long one takes some milliseconds. */
const READ_MS = 250;

const IDLE: SpeechState = { key: null, phase: 'idle' };

export class NoSoundError extends Error {}

/**
 * The sentences of `all` still to say. Usually `all` goes on from what was said; when the
 * answer was rewritten meanwhile, what was said already is left out.
 */
export function stillToSay(all: readonly string[], said: readonly string[]): string[] {
  if (said.every((sentence, i) => all[i] === sentence)) return all.slice(said.length);
  const heard = new Set(said);
  return all.filter(sentence => !heard.has(sentence));
}

export class Speech {
  private readonly ports: SpeechPorts;
  private turn: Running | null = null;
  private held = false;
  private state: SpeechState = IDLE;
  private readonly listeners = new Set<() => void>();

  constructor(ports: SpeechPorts) {
    this.ports = ports;
  }

  readonly get = (): SpeechState => this.state;

  readonly subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener);
    return () => { this.listeners.delete(listener); };
  };

  /** Say `turn`, instead of whatever is said now. */
  begin(turn: Turn): void {
    this.quiet();
    const running: Running = { ...turn, said: [], queue: [], read: null, utterance: null };
    this.turn = running;
    this.show({ key: turn.key, phase: 'preparing' });
    void this.run(running);
  }

  /** The answer `key` has grown, or is finished. */
  update(key: string, text: string, finished: boolean): void {
    const turn = this.turn;
    if (!turn || turn.key !== key) return;
    // Rewritten: what waits to be said may be gone from it.
    if (!text.startsWith(turn.text)) {
      turn.queue = [];
      turn.read = null;
    }
    turn.text = text;
    turn.finished = finished;
  }

  /** Begin no further sentence while `on` (the assistant waits for the user's decision). */
  hold(on: boolean): void {
    this.held = on;
  }

  quiet(): void {
    const { turn } = this;
    if (!turn) return;
    this.turn = null;
    this.ports.player.stop();
    turn.utterance?.stop();
    this.show(IDLE);
  }

  private show(next: SpeechState): void {
    if (next.key === this.state.key && next.phase === this.state.phase) return;
    this.state = next;
    for (const listener of [...this.listeners]) listener();
  }

  private nextSentence(turn: Running): string | null {
    const { read } = turn;
    if (turn.queue.length === 0 && (!read || read.text !== turn.text || read.finished !== turn.finished)) {
      turn.read = { text: turn.text, finished: turn.finished };
      turn.queue = stillToSay(spokenSentences(turn.text, turn.finished), turn.said);
    }
    return turn.queue[0] ?? null;
  }

  private async run(turn: Running): Promise<void> {
    const { player, wait } = this.ports;
    const over = () => this.turn !== turn;
    try {
      if (!(await player.open())) throw new NoSoundError('No sound output');
      while (!over()) {
        const sentence = this.held ? null : this.nextSentence(turn);
        if (sentence === null) {
          const left = player.ahead();
          if (turn.finished && !this.held && left <= 0) break;
          if (left <= 0) this.show({ key: turn.key, phase: 'preparing' });
          await wait(turn.finished || this.held ? POLL_MS : READ_MS);
          continue;
        }
        if (player.ahead() > AHEAD_S) {
          await wait(POLL_MS);
          continue;
        }
        turn.queue.shift();
        turn.said.push(sentence);
        const utterance = await this.ports.say(sentence, turn.voice);
        if (over()) {
          utterance.stop();
          return;
        }
        turn.utterance = utterance;
        for (;;) {
          const sound = await utterance.next();
          if (over()) return;
          if (sound === null) break;
          player.push(sound);
          this.show({ key: turn.key, phase: 'speaking' });
        }
        turn.utterance = null;
      }
      if (over()) return;
      this.turn = null;
      player.rest();
      this.show(IDLE);
    } catch (error) {
      if (over()) return;
      this.quiet();
      this.ports.failed(error);
    }
  }
}

/** Raw samples as the webview hands them over (32-bit floats, little-endian). */
export function samplesOf(value: unknown): Float32Array {
  let bytes: Uint8Array;
  if (value instanceof ArrayBuffer) bytes = new Uint8Array(value);
  else if (ArrayBuffer.isView(value)) bytes = new Uint8Array(value.buffer, value.byteOffset, value.byteLength);
  else if (Array.isArray(value)) bytes = Uint8Array.from(value as number[]);
  else throw new Error('The sound was not understood');
  const samples = new Float32Array(Math.floor(bytes.byteLength / 4));
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  for (let i = 0; i < samples.length; i++) samples[i] = view.getFloat32(i * 4, true);
  return samples;
}
