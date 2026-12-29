/**
 * Says one text at a time: an answer (while it is written, or a finished one) or a voice's
 * sample. The engine is asked for the next sentence only when the sound is about to run out,
 * so a long answer never queues up and going quiet loses nothing. A sentence that failed ends
 * the turn; nothing is tried again by itself.
 *
 * While an answer has no words yet, short lines about the work are said in its turn (`line`):
 * one at a time, and the answer's own words always come first.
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
  /** A line that waits to be said. */
  line: Line | null;
  /** A sentence or a line was asked of the engine and is not whole yet. */
  making: boolean;
}

/** What is said while the answer has no words yet. */
export interface Line {
  text: string;
  /** It tells the user that something waits for them: said also while the answer is held. */
  asks: boolean;
}

/** Why no further sentence begins: the assistant waits for a decision, or the user talks. */
export type Hold = 'asks' | 'microphone';

/** The next sentence is made when less than this is left to hear (seconds). */
const AHEAD_S = 4;
const POLL_MS = 100;
/** How often a growing answer is read again: reading a long one takes some milliseconds. */
const READ_MS = 250;
/** A line is made when no more than this is left to hear, so that it is still true (seconds). */
const LINE_AHEAD_S = 0.2;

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
  private readonly holds = new Set<Hold>();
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
    const running: Running = { ...turn, said: [], queue: [], read: null, utterance: null, line: null, making: false };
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

  /** Say `line` in the turn of the answer `key`, in place of one that still waits. */
  line(key: string, line: Line): void {
    const { turn } = this;
    if (turn?.key === key && !turn.finished) turn.line = line;
  }

  /** Whether a line for the answer `key` would be said at once; one that `asks`, at the next moment. */
  free(key: string, asks = false): boolean {
    if (this.holds.has('microphone')) return false;
    const { turn } = this;
    if (!turn) return true;
    if (turn.key !== key || turn.finished || turn.line !== null) return false;
    return asks || (!turn.making && turn.queue.length === 0 && this.ports.player.ahead() <= LINE_AHEAD_S);
  }

  /**
   * Begin no further sentence while `on`. For the microphone, one that is made and not heard
   * yet waits too: it is made again when the user has finished.
   */
  hold(on: boolean, why: Hold = 'asks'): void {
    if (on) this.holds.add(why);
    else this.holds.delete(why);
  }

  readonly quiet = (): void => {
    const { turn } = this;
    if (!turn) return;
    this.turn = null;
    this.ports.player.stop();
    turn.utterance?.stop();
    this.show(IDLE);
  };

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

  /** What is said next: a line that asks for the user, the answer, and else a line. */
  private next(turn: Running): { text: string; line: boolean } | null {
    if (this.holds.has('microphone')) return null;
    const { line } = turn;
    if (line?.asks) {
      turn.line = null;
      return { text: line.text, line: true };
    }
    if (this.holds.size > 0) return null;
    const sentence = this.nextSentence(turn);
    if (sentence !== null || turn.finished) turn.line = null;
    if (sentence !== null) return { text: sentence, line: false };
    if (!line || turn.finished || this.ports.player.ahead() > LINE_AHEAD_S) return null;
    turn.line = null;
    return { text: line.text, line: true };
  }

  private async run(turn: Running): Promise<void> {
    const { player, wait } = this.ports;
    const over = () => this.turn !== turn;
    try {
      if (!(await player.open())) throw new NoSoundError('No sound output');
      while (!over()) {
        const next = this.next(turn);
        const held = this.holds.size > 0;
        if (next === null) {
          const left = player.ahead();
          if (turn.finished && !held && left <= 0) break;
          if (left <= 0) this.show({ key: turn.key, phase: 'preparing' });
          await wait(turn.finished || held ? POLL_MS : READ_MS);
          continue;
        }
        if (!next.line) {
          if (player.ahead() > AHEAD_S) {
            await wait(POLL_MS);
            continue;
          }
          turn.queue.shift();
          turn.said.push(next.text);
        }
        turn.making = true;
        const utterance = await this.ports.say(next.text, turn.voice);
        if (over()) {
          utterance.stop();
          return;
        }
        turn.utterance = utterance;
        for (let heard = false; ; heard = true) {
          const sound = await utterance.next();
          if (over()) return;
          if (sound === null) break;
          if (!heard && this.holds.has('microphone')) {
            utterance.stop();
            // A line is outdated by then; a sentence is said later.
            if (!next.line) {
              turn.said.pop();
              turn.queue = [];
              turn.read = null;
            }
            break;
          }
          player.push(sound);
          this.show({ key: turn.key, phase: 'speaking' });
        }
        turn.utterance = null;
        turn.making = false;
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
