/**
 * A conversation without a press: the microphone stays open, what the user says goes to the
 * chat after a pause, Shodh answers aloud, and then it listens again.
 *
 * The sound goes to the engine in one take after the other. A pause of a second ends a take
 * and has it written; the words wait in the box until about two seconds were silent, by the
 * sound itself. What the user says meanwhile is kept, becomes the next take, and joins the
 * same message. While Shodh speaks nothing is fed, so that it never hears itself; the take
 * stays open, as that is what tells the backend to close the microphone with the window.
 *
 * Words are a message and never more: where a yes is asked for they stay in the box.
 *
 * Pure: the microphone, the engine, the voice and the box are ports
 * (`app/tests/conversation.test.ts`).
 */
import type { SpeechState } from '../voice/speech';
import { goByThemselves, joined } from './box.ts';
import type { Talk } from './conversing';
import type { Doing } from './doing';
import { MicrophoneError, troubleOf } from './take.ts';
import type { Begun, Feeding, Microphone, MicrophoneEvents, Outcome, Trouble } from './take.ts';

/** The pause that ends a take (Rust's `END_PAUSE`), in seconds. */
export const PAUSE_S = 1;
/** Silence after which the words go. People pause this long less often than for one second. */
export const SENDS_AFTER_S = 2;
/** With nobody speaking and nothing to do, it ends. */
export const ENDS_AFTER_S = 120;
/** What Shodh said still sounds in the room, and in a wireless speaker. */
export const TAIL_S = 0.4;
/** The same when the user made it quiet: they talk at once. */
export const SHORT_TAIL_S = 0.15;
/** Sound is sent on in pieces of at least and at most this: small, so that a pause is seen where it is. */
const PIECE_S = 0.1;
const MOST_S = 0.2;
/** Kept of a silent take for the next one: a word may just be beginning. */
const RECENT_S = 0.5;
/** The box empties, and the answer begins, well within this. */
const SENT_WITHIN_S = 2;

export interface TalkBox {
  text: string;
  /** What was written into it last is there. */
  settled: boolean;
  /** Nothing can be sent now. */
  blocked: boolean;
  /** An answer begins and takes no words yet. */
  starting: boolean;
  /** Something waits for the user's yes. */
  asks: boolean;
  /** An answer is being written. */
  busy: boolean;
}

/** The message box it is held in. */
export interface Partner {
  read: () => TalkBox;
  /** `text`: all that is in the box now; `words`: what was just said. */
  write: (text: string, words: string) => void;
  send: () => void;
  /** It is over. `silence`: nobody spoke for a long time; null: nothing to tell. */
  over: (why: Trouble | 'silence' | null) => void;
}

export interface ConversationPorts {
  start: (goesOn: boolean) => Promise<Begun>;
  feed: (id: number, at: number, samples: Float32Array) => Promise<Feeding>;
  finish: (id: number) => Promise<Outcome>;
  drop: (id: number) => void;
  open: (sampleRate: number, events: MicrophoneEvents, over: AbortSignal) => Promise<Microphone>;
  voice: {
    get: () => SpeechState;
    subscribe: (listener: () => void) => () => void;
    quiet: () => void;
    /** The user talks: say nothing new. */
    hold: (on: boolean) => void;
  };
  show: (doing: Doing | null) => void;
}

const lengthOf = (blocks: readonly Float32Array[]) => blocks.reduce((sum, block) => sum + block.length, 0);
const blank = (text: string) => text.trim() === '';

export class Conversation implements Talk {
  private readonly ports: ConversationPorts;
  private readonly partner: Partner;
  private readonly closing = new AbortController();
  private readonly levels = new Set<(level: number) => void>();
  private unsubscribe: () => void = () => undefined;
  private begun: Begun | null = null;
  /** The take that is fed. None while its words are written and the next one begins. */
  private take: { id: number; at: number; talking: boolean } | null = null;
  /** Sound that no take has yet, and the last of a silent take. */
  private waiting: Float32Array[] = [];
  private recent: Float32Array[] = [];
  private working = false;
  private writing = false;
  /** The microphone gives sound. */
  private hears = false;
  private speaking = false;
  /** Samples still to drop after Shodh spoke. */
  private deaf = 0;
  /** Samples of silence after the last words, and since anybody did anything. */
  private silent = 0;
  private idle = 0;
  /** What the box holds while it is all spoken and about to go. */
  private pending: string | null = null;
  /** Something waited for a yes at some moment of this message, also if it is over by now. */
  private asked = false;
  /** There are words in the box that take the user's press. */
  private kept = false;
  /** What was just sent, until the box is empty; and the samples since. */
  private sent: string | null = null;
  private awaiting = false;
  private since = 0;

  constructor(ports: ConversationPorts, partner: Partner) {
    this.ports = ports;
    this.partner = partner;
  }

  readonly onLevel = (hear: (level: number) => void): (() => void) => {
    this.levels.add(hear);
    return () => { this.levels.delete(hear); };
  };

  async begin(): Promise<void> {
    const { voice } = this.ports;
    voice.quiet();
    this.unsubscribe = voice.subscribe(() => this.voiceChanged());
    try {
      await this.next(false);
      if (this.over || !this.begun) return;
      await this.ports.open(this.begun.sampleRate, {
        sound: (samples, level) => this.sound(samples, level),
        lost: () => this.fail(new MicrophoneError('noMicrophone')),
      }, this.closing.signal);
    } catch (error) {
      this.fail(error);
    }
  }

  readonly end = (): void => this.finish(null);

  readonly interrupt = (): void => {
    if (this.over || !this.speaking) return;
    this.ports.voice.quiet();
    this.deaf = this.samples(SHORT_TAIL_S);
  };

  /** The user works on the words that are about to go: they stay. */
  readonly edit = (): void => {
    if (this.pending !== null) this.keep();
  };

  /** The box, or what goes on in the chat, has changed. */
  readonly look = (): void => {
    if (this.over) return;
    const box = this.partner.read();
    if (box.asks && (this.take?.talking || this.writing || this.pending !== null)) this.asked = true;
    if (box.busy) this.awaiting = false;
    if (box.settled) {
      if (blank(box.text)) {
        // Sent, or taken out, by the user.
        this.pending = null;
        this.kept = false;
      } else if (this.pending !== null && (box.text !== this.pending || box.asks)) this.keep();
    }
    this.refresh();
  };

  private get over(): boolean {
    return this.closing.signal.aborted;
  }

  private samples(seconds: number): number {
    return seconds * (this.begun?.sampleRate ?? 0);
  }

  private finish(why: Trouble | 'silence' | null): void {
    if (this.over) return;
    this.closing.abort();
    this.unsubscribe();
    this.waiting = [];
    this.recent = [];
    if (this.begun) this.ports.drop(this.begun.id);
    this.ports.voice.hold(false);
    this.ports.voice.quiet();
    this.ports.show(null);
    this.partner.over(why);
  }

  private fail(error: unknown): void {
    if (this.over) return;
    const trouble = troubleOf(error);
    if (trouble?.kind === 'failed') console.error('The conversation failed:', error instanceof MicrophoneError ? error.why ?? error : error);
    this.finish(trouble);
  }

  private voiceChanged(): void {
    const speaking = this.ports.voice.get().phase === 'speaking';
    if (this.speaking && !speaking) this.deaf = this.samples(TAIL_S);
    this.speaking = speaking;
    this.refresh();
  }

  private sound(samples: Float32Array, level: number): void {
    if (this.over) return;
    this.hears = true;
    if (this.speaking || this.deaf > 0) {
      this.idle = 0;
      if (!this.speaking) this.deaf -= samples.length;
      this.refresh();
      return;
    }
    if (samples.length > 0) this.waiting.push(samples);
    for (const hear of [...this.levels]) hear(level);
    this.follow(samples.length);
    this.refresh();
    // Also with words left in the box: an answer that is still written is not cut off.
    const { busy, asks } = this.partner.read();
    if ((busy && !asks) || this.doing() === 'thinking' || this.userTalks()) this.idle = 0;
    else this.idle += samples.length;
    if (this.idle >= this.samples(ENDS_AFTER_S)) this.finish('silence');
    else void this.work();
  }

  /** What became of the message that was sent. */
  private follow(passed: number): void {
    if (this.sent === null && !this.awaiting) return;
    this.since += passed;
    const box = this.partner.read();
    if (this.sent !== null && box.settled && box.text !== this.sent) this.sent = null;
    if (this.since < this.samples(SENT_WITHIN_S)) return;
    // It was not taken: it waits for the user as if they had typed it.
    if (this.sent !== null) this.kept = true;
    this.sent = null;
    this.awaiting = false;
  }

  /** The next take. The first makes Shodh quiet; later ones let it speak. */
  private async next(goesOn: boolean): Promise<void> {
    const begun = await this.ports.start(goesOn);
    if (this.over) {
      this.ports.drop(begun.id);
      return;
    }
    this.begun = begun;
    this.take = { id: begun.id, at: 0, talking: false };
  }

  /** Feeds what waits, one piece after the other, through as many takes as it needs. */
  private async work(): Promise<void> {
    if (this.working) return;
    this.working = true;
    try {
      while (!this.over) {
        if (!this.take) await this.next(true);
        const piece = this.piece();
        if (!piece) break;
        await this.feed(piece);
      }
    } catch (error) {
      this.fail(error);
    } finally {
      this.working = false;
    }
  }

  private piece(): Float32Array | null {
    const { begun } = this;
    const there = lengthOf(this.waiting);
    if (!begun || this.over || there < this.samples(PIECE_S)) return null;
    const piece = new Float32Array(Math.min(there, Math.floor(this.samples(MOST_S)), Math.floor(begun.mostBytes / Float32Array.BYTES_PER_ELEMENT)));
    let length = 0;
    while (length < piece.length) {
      const [block] = this.waiting;
      const part = block.subarray(0, piece.length - length);
      piece.set(part, length);
      length += part.length;
      if (part.length === block.length) this.waiting.shift();
      else this.waiting[0] = block.subarray(part.length);
    }
    return piece;
  }

  private async feed(piece: Float32Array): Promise<void> {
    const { take, begun } = this;
    if (!take || !begun) return;
    const { state, samples } = await this.ports.feed(take.id, take.at, piece);
    if (this.over) return;
    const taken = samples - take.at;
    take.at = samples;
    // What did not fit is the beginning of the next take.
    if (taken < piece.length) this.waiting.unshift(piece.slice(taken));
    if (state === 'ended' || state === 'full' || samples >= begun.longestSeconds * begun.sampleRate) {
      await this.hear(take.id, state === 'ended');
      return;
    }
    if (state === 'talking') {
      if (!take.talking) {
        take.talking = true;
        if (this.pending === null) this.asked = this.partner.read().asks;
      }
    } else {
      this.silent += taken;
      this.recent.push(piece.subarray(0, taken));
      while (lengthOf(this.recent.slice(1)) >= this.samples(RECENT_S)) this.recent.shift();
      this.send();
      if (state === 'nothing') {
        this.waiting.unshift(...this.recent);
        this.recent = [];
        this.take = null;
      }
    }
    this.refresh();
  }

  /** Has the take's words written. `ended`: after a pause, and not cut off. */
  private async hear(id: number, ended: boolean): Promise<void> {
    this.take = null;
    this.recent = [];
    this.writing = true;
    this.refresh();
    const heard = await this.ports.finish(id);
    if (this.over) return;
    this.writing = false;
    this.silent = ended ? this.samples(PAUSE_S) : 0;
    // The backend has let go of it: the window went away.
    if (heard.outcome === 'cancelled') this.finish(null);
    else if (heard.outcome === 'words' && !blank(heard.words)) this.add(heard.words);
    this.refresh();
  }

  private add(words: string): void {
    const { text: before, asks } = this.partner.read();
    // Behind its own words they are still all spoken.
    const goes = goByThemselves({ before: before === this.pending ? '' : before, blocked: false, asks: asks || this.asked });
    const text = joined(before, words);
    this.pending = text;
    this.partner.write(text, words);
    if (!goes) this.keep();
  }

  private send(): void {
    if (this.pending === null || this.silent < this.samples(SENDS_AFTER_S)) return;
    const { text, settled, starting, blocked, asks } = this.partner.read();
    // With the next sound, then.
    if (!settled || starting) return;
    if (text !== this.pending || !goByThemselves({ before: '', blocked, asks: asks || this.asked })) {
      this.keep();
      return;
    }
    this.sent = this.pending;
    this.pending = null;
    this.awaiting = true;
    this.since = 0;
    this.partner.send();
  }

  private keep(): void {
    this.pending = null;
    this.kept = true;
    this.refresh();
  }

  /** The user talks, or what they said is on its way. */
  private userTalks(): boolean {
    return (this.take?.talking ?? false) || this.writing || this.pending !== null;
  }

  private doing(): Doing {
    if (!this.hears) return 'opening';
    if (this.speaking) return 'speaking';
    if (this.userTalks()) return 'listening';
    const { asks, busy } = this.partner.read();
    if (asks || this.kept) return 'waits';
    return busy || this.awaiting || this.ports.voice.get().key !== null ? 'thinking' : 'listening';
  }

  private refresh(): void {
    if (this.over) return;
    this.ports.voice.hold(this.userTalks());
    this.ports.show(this.doing());
  }
}
