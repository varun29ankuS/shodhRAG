/**
 * The microphone's sound made ready for the listening model: another sample rate, and how
 * loud it is.
 *
 * Pure: `app/tests/listenSound.test.ts`.
 */

/** Zero crossings of the filter on each side: more is a sharper edge. */
const CROSSINGS = 16;
/** Where the filter ends, of the highest frequency the slower rate can carry. */
const EDGE = 0.9;

const gcd = (a: number, b: number): number => (b === 0 ? a : gcd(b, a % b));

/**
 * Changes the sample rate of sound that comes in blocks of any length; the blocks join without
 * a seam. What the new rate cannot carry is filtered out first, or it would come back as noise.
 */
export class Resampler {
  /** One output is `step / phases` inputs after the one before. */
  private readonly step: number;
  private readonly phases: number;
  /** Inputs the filter reaches on each side. */
  private readonly reach: number;
  /** The filter at each place between two inputs that an output can have. */
  private readonly filters: readonly Float32Array[];
  /** Inputs still needed; the first is `reach - 1` before the next output's. */
  private rest: Float32Array;
  private phase = 0;

  constructor(from: number, to: number) {
    const divisor = gcd(Math.round(from), Math.round(to));
    this.step = Math.round(from) / divisor;
    this.phases = Math.round(to) / divisor;
    const cutoff = this.step === this.phases ? 1 : Math.min(1, to / from) * EDGE;
    this.reach = this.step === this.phases ? 1 : Math.ceil(CROSSINGS / cutoff);
    this.filters = Array.from({ length: this.phases }, (_, phase) => this.filterAt(phase / this.phases, cutoff));
    this.rest = new Float32Array(this.reach - 1);
  }

  private filterAt(offset: number, cutoff: number): Float32Array {
    const { reach } = this;
    const weights = Float64Array.from({ length: 2 * reach }, (_, i) => {
      const t = i - reach + 1 - offset;
      const x = Math.PI * cutoff * t;
      const window = 0.5 + 0.5 * Math.cos((Math.PI * t) / reach);
      return (x === 0 ? 1 : Math.sin(x) / x) * window;
    });
    // Silence stays silence, and a steady level stays that level.
    const sum = weights.reduce((a, b) => a + b, 0);
    return Float32Array.from(weights, w => w / sum);
  }

  push(input: Float32Array): Float32Array {
    const { step, phases, reach, filters } = this;
    const sound = new Float32Array(this.rest.length + input.length);
    sound.set(this.rest);
    sound.set(input, this.rest.length);
    const output: number[] = [];
    let at = 0;
    while (at + 2 * reach <= sound.length) {
      const filter = filters[this.phase];
      let sum = 0;
      for (let i = 0; i < filter.length; i++) sum += filter[i] * sound[at + i];
      output.push(sum);
      this.phase += step;
      at += Math.floor(this.phase / phases);
      this.phase %= phases;
    }
    this.rest = sound.slice(at);
    return Float32Array.from(output);
  }

  /** The end of the sound, which waited for what comes after it. */
  end(): Float32Array {
    return this.push(new Float32Array(this.reach));
  }
}

/** A quiet room, and a voice close to the microphone, in decibels. */
const QUIET_DB = -52;
const LOUD_DB = -14;

/** How loud `sound` is to the ear, from 0 to 1. */
export function loudness(sound: Float32Array): number {
  if (sound.length === 0) return 0;
  let sum = 0;
  for (const sample of sound) sum += sample * sample;
  const decibels = 10 * Math.log10(sum / sound.length + 1e-12);
  return Math.min(1, Math.max(0, (decibels - QUIET_DB) / (LOUD_DB - QUIET_DB)));
}
