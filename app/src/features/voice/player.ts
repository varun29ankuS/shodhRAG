/**
 * The voice's sound, played in the page with Web Audio: pieces are scheduled one after the
 * other as they arrive, so there is no gap between them.
 */
import type { Player } from './speech';

/** Before the first piece, and after the sound ran out: room for the next one to arrive (seconds). */
const LEAD_S = 0.12;
/** Stopping fades this fast, so it does not click (seconds). */
const FADE_S = 0.02;
/** How long the system may take to give a sound output. */
const OPEN_MS = 2_000;
/** The output rests after this much silence. */
const REST_MS = 5_000;

export class SoundPlayer implements Player {
  private context: AudioContext | null = null;
  private volume: GainNode | null = null;
  /** Listens to what is played, once somebody asked for it. */
  private meter: AnalyserNode | null = null;
  /** When the last piece ends, on the context's clock. */
  private end = 0;
  private playing = false;
  private restTimer: number | null = null;
  private readonly rate: number;
  private readonly interrupted: () => void;

  /** `interrupted`: the system took the output away while something was said. */
  constructor(rate: number, interrupted: () => void) {
    this.rate = rate;
    this.interrupted = interrupted;
  }

  /** Called within the click or key that asks for sound: some systems give it only then. */
  private wake(): AudioContext {
    if (this.restTimer !== null) window.clearTimeout(this.restTimer);
    this.restTimer = null;
    if (!this.context || this.context.state === 'closed') {
      const context = new AudioContext();
      context.addEventListener('statechange', () => {
        if (this.playing && this.context === context && context.state !== 'running') this.interrupted();
      });
      this.context = context;
      this.meter = null;
    }
    if (this.context.state !== 'running') {
      this.context.resume().catch(error => console.error('The sound output did not start:', error));
    }
    return this.context;
  }

  async open(): Promise<boolean> {
    let context: AudioContext;
    try {
      context = this.wake();
    } catch (error) {
      console.error('There is no sound output:', error);
      return false;
    }
    const until = performance.now() + OPEN_MS;
    while (context.state !== 'running') {
      if (performance.now() > until) return false;
      await new Promise(done => window.setTimeout(done, 20));
    }
    return true;
  }

  push(samples: Float32Array): void {
    const { context } = this;
    if (!context || samples.length === 0) return;
    if (!this.volume) {
      this.volume = context.createGain();
      this.volume.connect(context.destination);
      if (this.meter) this.volume.connect(this.meter);
    }
    const buffer = context.createBuffer(1, samples.length, this.rate);
    buffer.getChannelData(0).set(samples);
    const piece = context.createBufferSource();
    piece.buffer = buffer;
    piece.connect(this.volume);
    piece.onended = () => piece.disconnect();
    const now = context.currentTime;
    if (this.end <= now) this.end = now + LEAD_S;
    piece.start(this.end);
    this.end += buffer.duration;
    this.playing = true;
  }

  /** Fills `into` (a power of two long) with the sound that is heard now. False when there is none. */
  heard(into: Float32Array<ArrayBuffer>): boolean {
    const { context, volume } = this;
    if (!context || !volume || !this.playing) return false;
    if (!this.meter) {
      this.meter = context.createAnalyser();
      volume.connect(this.meter);
    }
    if (this.meter.fftSize !== into.length) this.meter.fftSize = into.length;
    this.meter.getFloatTimeDomainData(into);
    return true;
  }

  ahead(): number {
    return this.context ? Math.max(0, this.end - this.context.currentTime) : 0;
  }

  stop(): void {
    const { context, volume } = this;
    if (context && volume) {
      const now = context.currentTime;
      volume.gain.setValueAtTime(1, now);
      volume.gain.linearRampToValueAtTime(0, now + FADE_S);
      // What was scheduled is let go with its volume control.
      window.setTimeout(() => volume.disconnect(), FADE_S * 1000 + 50);
    }
    this.volume = null;
    this.end = 0;
    this.rest();
  }

  rest(): void {
    this.playing = false;
    if (this.restTimer !== null) window.clearTimeout(this.restTimer);
    this.restTimer = window.setTimeout(() => {
      this.restTimer = null;
      if (this.context?.state === 'running') this.context.suspend().catch(() => undefined);
    }, REST_MS);
  }
}
