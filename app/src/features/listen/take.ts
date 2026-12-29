/**
 * One take at a time: the microphone is opened, its sound goes to the listening model as it
 * comes, and once it ends the words are handed to whoever asked. If the user ended it, they are
 * sent by themselves after a moment in which the user can stop it; cut off at the longest take,
 * they wait for a press.
 *
 * Whatever ends a take, its microphone is closed: `Take.over` is the microphone's only life.
 *
 * Pure: the microphone, the engine and the clock are ports (`app/tests/listenTake.test.ts`).
 */

/** `opening`: nothing is heard yet. `hearing`: the sound is being turned into words. `sending`: the words are in the box, and go in a moment. */
export type Phase = 'idle' | 'opening' | 'listening' | 'hearing' | 'sending';
export const PHASES: readonly Phase[] = ['idle', 'opening', 'listening', 'hearing', 'sending'];

/**
 * Whether a pause ends the take. Off, by measurement: people pause in the middle of what they
 * say. Of 211 recordings of Indian English, a pause of 1 s cut 64 to 72 before more words, and
 * one of 2 s still 12 to 18. The user ends it.
 */
export const ENDS_BY_ITSELF: boolean = false;

/** The user's moment to stop the words from going. */
export const SENDS_AFTER_MS = 1800;
/** Sound is sent on in pieces of at least this (seconds), except the last. */
const PIECE_S = 0.1;

/** Rust's `Listening`. */
export interface Begun {
  id: number;
  sampleRate: number;
  longestSeconds: number;
  /** In one piece (32-bit samples). */
  mostBytes: number;
}

/** Rust's `Feeding`. */
export interface Feeding {
  state: 'waiting' | 'talking' | 'ended' | 'nothing' | 'full';
  /** Where the next sound belongs. */
  samples: number;
}

/** Rust's `Outcome`. */
export type Outcome = { outcome: 'words'; words: string } | { outcome: 'nothing' } | { outcome: 'cancelled' };

export interface Microphone {
  /** Closes it once the last sound was handed over. */
  end: () => Promise<void>;
}

export interface MicrophoneEvents {
  /** The next sound at the asked rate, and how loud it is. */
  sound: (samples: Float32Array, level: number) => void;
  /** The system took it away. */
  lost: () => void;
}

export type Trouble =
  /** Nothing was said. */
  | { kind: 'nothing' }
  | { kind: 'notInstalled' }
  /** The user, or the system, does not allow the microphone. */
  | { kind: 'denied' }
  | { kind: 'noMicrophone' }
  /** `why`: a sentence for the user, if there is one. */
  | { kind: 'failed'; why: string | null };

export class MicrophoneError extends Error {
  readonly kind: 'denied' | 'noMicrophone' | 'failed';
  readonly why: unknown;

  constructor(kind: 'denied' | 'noMicrophone' | 'failed', why?: unknown) {
    super(`microphone: ${kind}`);
    this.kind = kind;
    this.why = why;
  }
}

/** Who the user talks to: a message box. */
export interface Listener {
  /** The words: into the box. True: they may go by themselves, as they do if the user ended the take. */
  words: (words: string) => boolean;
  send: () => void;
  trouble: (trouble: Trouble) => void;
}

export interface TakePorts {
  start: () => Promise<Begun>;
  feed: (id: number, at: number, samples: Float32Array) => Promise<Feeding>;
  finish: (id: number) => Promise<Outcome>;
  /** Drop the take and its sound. */
  drop: (id: number) => void;
  /** Open until `over` is aborted or `end` was called, also while it is still being opened. */
  open: (sampleRate: number, events: MicrophoneEvents, over: AbortSignal) => Promise<Microphone>;
  /** The microphone would hear Shodh, not the user. */
  quiet: () => void;
  /** Calls `run` later; returns what stops that. */
  after: (ms: number, run: () => void) => () => void;
}

/** Rust's `NOT_INSTALLED`, `IN_BACKGROUND` and `TAKE_OVER`. */
const NOT_INSTALLED = 'listening_not_installed';
/** The window went away, or another take began: nobody waits to hear of it. */
const UNSAID: readonly string[] = ['listening_in_background', 'listening_take_over'];
/** The engine's other codes are not for the user; its sentences are. */
const SENTENCE = /^[A-Z].*[.!]$/s;

/** What to tell the user of an error, or null when nobody waits to hear of it. */
export function troubleOf(error: unknown): Trouble | null {
  if (error instanceof MicrophoneError) return error.kind === 'failed' ? { kind: 'failed', why: null } : { kind: error.kind };
  const said = String(error);
  if (said === NOT_INSTALLED) return { kind: 'notInstalled' };
  if (UNSAID.includes(said)) return null;
  return { kind: 'failed', why: typeof error === 'string' && SENTENCE.test(error) ? error : null };
}

interface Take {
  readonly listener: Listener;
  readonly over: AbortController;
  begun: Begun | null;
  microphone: Promise<Microphone> | null;
  /** Sound not sent yet. */
  waiting: Float32Array[];
  /** Samples the engine has. */
  at: number;
  /** The engine takes no more. */
  full: boolean;
  /** The sending under way. */
  feeding: Promise<void> | null;
  /** Stops the words from going. */
  stay: (() => void) | null;
}

export interface TakeState {
  phase: Phase;
  listener: Listener | null;
}

const IDLE: TakeState = { phase: 'idle', listener: null };

export class Takes {
  private readonly ports: TakePorts;
  private take: Take | null = null;
  private state: TakeState = IDLE;
  private readonly listeners = new Set<() => void>();
  private readonly levels = new Set<(level: number) => void>();

  constructor(ports: TakePorts) {
    this.ports = ports;
  }

  readonly get = (): TakeState => this.state;

  readonly subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener);
    return () => { this.listeners.delete(listener); };
  };

  /** Hears how loud it is, from 0 to 1, some 25 times a second while it listens. */
  readonly onLevel = (hear: (level: number) => void): (() => void) => {
    this.levels.add(hear);
    return () => { this.levels.delete(hear); };
  };

  /** Listen for `listener`; the take before is dropped. */
  begin(listener: Listener): void {
    this.cancel();
    const take: Take = {
      listener, over: new AbortController(), begun: null, microphone: null, waiting: [], at: 0, full: false, feeding: null, stay: null,
    };
    this.take = take;
    this.show('opening', take);
    this.ports.quiet();
    void this.open(take);
  }

  /** The user has said it all. Before anything was heard, there is nothing to say. */
  finish(): void {
    const { take } = this;
    if (!take) return;
    if (this.state.phase === 'opening') this.cancel();
    else if (this.state.phase === 'listening') void this.hear(take, true);
  }

  /** Drop the take. Words that are in the box already stay there and are not sent. */
  cancel(): void {
    const { take } = this;
    if (!take) return;
    this.take = null;
    this.close(take);
    if (take.begun && this.state.phase !== 'sending') this.ports.drop(take.begun.id);
    this.show('idle', null);
  }

  private close(take: Take): void {
    take.over.abort();
    take.stay?.();
    take.waiting = [];
  }

  private show(phase: Phase, take: Take | null): void {
    if (phase === this.state.phase && this.state.listener === (take?.listener ?? null)) return;
    this.state = take ? { phase, listener: take.listener } : IDLE;
    for (const listener of [...this.listeners]) listener();
  }

  private fail(take: Take, error: unknown): void {
    if (this.take !== take) return;
    const trouble = troubleOf(error);
    if (trouble?.kind === 'failed') console.error('Listening failed:', error instanceof MicrophoneError ? error.why ?? error : error);
    this.cancel();
    if (trouble) take.listener.trouble(trouble);
  }

  private async open(take: Take): Promise<void> {
    const over = () => this.take !== take;
    try {
      const begun = await this.ports.start();
      if (over()) {
        this.ports.drop(begun.id);
        return;
      }
      take.begun = begun;
      take.microphone = this.ports.open(begun.sampleRate, {
        sound: (samples, level) => {
          if (over() || take.full) return;
          if (samples.length > 0) take.waiting.push(samples);
          if (this.state.phase === 'opening') this.show('listening', take);
          if (this.state.phase !== 'listening') return;
          for (const hear of [...this.levels]) hear(level);
          void this.feed(take);
        },
        lost: () => {
          if (this.state.phase === 'opening' || this.state.phase === 'listening') this.fail(take, new MicrophoneError('noMicrophone'));
        },
      }, take.over.signal);
      await take.microphone;
    } catch (error) {
      this.fail(take, error);
    }
  }

  /** The next piece to send, if there is enough. */
  private piece(take: Take, begun: Begun, all: boolean): Float32Array | null {
    const there = take.waiting.reduce((sum, block) => sum + block.length, 0);
    if (there === 0 || (!all && there < PIECE_S * begun.sampleRate)) return null;
    const piece = new Float32Array(Math.min(there, Math.floor(begun.mostBytes / Float32Array.BYTES_PER_ELEMENT)));
    let length = 0;
    while (length < piece.length) {
      const [block] = take.waiting;
      const part = block.subarray(0, piece.length - length);
      piece.set(part, length);
      length += part.length;
      if (part.length === block.length) take.waiting.shift();
      else take.waiting[0] = block.subarray(part.length);
    }
    return piece;
  }

  /** Sends what waits, one piece after the other. Never fails: a take that cannot go on is over. */
  private feed(take: Take): Promise<void> {
    take.feeding ??= this.send(take).finally(() => {
      take.feeding = null;
    });
    return take.feeding;
  }

  private async send(take: Take): Promise<void> {
    const { begun } = take;
    if (!begun) return;
    try {
      while (this.take === take && !take.full) {
        const piece = this.piece(take, begun, this.state.phase === 'hearing');
        if (!piece) return;
        const { state, samples } = await this.ports.feed(begun.id, take.at, piece);
        if (this.take !== take) return;
        // What did not fit is not kept: the next sound belongs where the engine says.
        take.at = samples;
        // The engine says 'ended' rather than 'full' after a pause.
        if (state === 'full' || samples >= begun.longestSeconds * begun.sampleRate) {
          take.full = true;
          take.waiting = [];
        }
        if (this.state.phase !== 'listening') continue;
        if (take.full) void this.hear(take, false);
        else if (ENDS_BY_ITSELF && state === 'ended') void this.hear(take, true);
        else if (state === 'nothing') {
          this.cancel();
          take.listener.trouble({ kind: 'nothing' });
        }
      }
    } catch (error) {
      this.fail(take, error);
    }
  }

  /** `said`: the user has said it all, and was not cut off. */
  private async hear(take: Take, said: boolean): Promise<void> {
    const { begun, microphone } = take;
    if (!begun || !microphone) return;
    const over = () => this.take !== take;
    this.show('hearing', take);
    for (const hear of [...this.levels]) hear(0);
    try {
      await (await microphone).end();
      while (!over() && (take.feeding || (take.waiting.length > 0 && !take.full))) await this.feed(take);
      if (over()) return;
      const heard = await this.ports.finish(begun.id);
      if (over()) return;
      if (heard.outcome !== 'words') {
        this.settle(take);
        if (heard.outcome === 'nothing') take.listener.trouble({ kind: 'nothing' });
        return;
      }
      // Shown first: the box is told that these are not the user's keys.
      this.show('sending', take);
      const goes = take.listener.words(heard.words);
      if (over()) return;
      if (!goes || !said) {
        this.settle(take);
        return;
      }
      take.stay = this.ports.after(SENDS_AFTER_MS, () => {
        if (over()) return;
        this.settle(take);
        take.listener.send();
      });
    } catch (error) {
      this.fail(take, error);
    }
  }

  /** The take came to its end by itself: the engine has let go of it. */
  private settle(take: Take): void {
    this.take = null;
    this.close(take);
    this.show('idle', null);
  }
}
