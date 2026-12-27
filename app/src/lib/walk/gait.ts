/**
 * Where Shodh's four feet are (`figure.ts` draws them). A foot on the ground stays exactly where it was
 * put while the body goes on over it; then it swings forward. The stride follows the way made, never the
 * clock. Faster, the steps get longer, then the feet are on the ground for less of each step, until there
 * is a moment with none: it runs. Pure (`app/tests/walkGait.test.ts`).
 */

/** From hip to sole, pixels. */
export const LEG = (771 - 604) * (60 / 780);
/** The widest step (radians either way), and the most steps a leg makes in a second. */
const WIDEST = (31 * Math.PI) / 180;
const QUICKEST = 4.6;
/** At a walk a foot is down for this part of its step. */
const DOWN = 0.62;
/** Seconds: a foot brought back under the body once it stands, and between one and the next. */
const TIDY = 0.16;
const TIDY_GAP = 0.05;
/** A foot is lifted early once it is this many pixels further back than a step leaves it. */
const LATE = 0.8;

export interface Foot {
  /** On the ground. */
  down: boolean;
  /** From under the hip: pixels forward and pixels down the window. */
  ahead: number;
  below: number;
  /** Lifted: 0 on the ground, 1 at the top of its swing. */
  lifted: number;
  /** A far foot, 0 hidden behind the near one, 1 beside it. Like all else of a foot it changes only in the air. */
  aside: number;
  /** Where it was when it was lifted, or when Shodh stopped, and its place in the step then. */
  from: { ahead: number; below: number; lifted: number; aside: number; at: number };
  /** Its place in the step last time, 0 to 1. */
  at: number;
}

/** Near hind, near fore, far hind, far fore. */
export const HIND = 0;
export const FORE = 1;
export const FAR = 2;

export interface Gait {
  /** Its place in the stride, 0 to 1. */
  phase: number;
  /** 0 standing, 1 full steps. */
  stride: number;
  /** The part of a step a foot is down. */
  duty: number;
  feet: Foot[];
  /** Seconds since it stopped. */
  stood: number;
}

/** What the body did in this frame. */
export interface Advance {
  /** Pixels the way it faces (less than nothing: backwards), and pixels down the window. */
  forward: number;
  down: number;
  /** Pixels a second, 0 when it stands. */
  speed: number;
  /** The way it goes: how much of it is across, and how much down. */
  across: number;
  climb: number;
}

const ease = (t: number) => t * t * (3 - 2 * t);
const under = (): Foot => ({ down: true, ahead: 0, below: 0, lifted: 0, aside: 0, from: { ahead: 0, below: 0, lifted: 0, aside: 0, at: 0 }, at: 0 });

const whereNow = ({ ahead, below, lifted, aside }: Foot, at: number): Foot['from'] => ({ ahead, below, lifted, aside, at });

export function stand(): Gait {
  return { phase: 0, stride: 0, duty: DOWN, feet: [under(), under(), under(), under()], stood: 0 };
}

export function standing(gait: Gait): boolean {
  return gait.stride === 0 && gait.feet.every(foot => foot.down && foot.ahead === 0 && foot.below === 0 && foot.aside === 0);
}

/** 0 at a walk, 1 at a full run, where the legs move in pairs. */
export function running(gait: Gait): number {
  return gait.duty < 0.5 ? Math.min(1, (0.5 - gait.duty) / 0.2) : 0;
}

/** How far the body is above the ground, pixels. */
export function bounce({ phase, stride, duty }: Gait): number {
  if (duty >= 0.5) return stride * 1.1 * Math.abs(Math.sin(phase * 2 * Math.PI));
  const at = phase % 0.5;
  if (at < duty) return 0;
  const u = (at - duty) / (0.5 - duty);
  return stride * 5.5 * ((0.5 - duty) / 0.3) * 4 * u * (1 - u);
}

/** Half a step on the ground, pixels. */
const half = (stride: number) => LEG * Math.tan(WIDEST * Math.max(0.3, stride));

export function stepGait(gait: Gait, move: Advance, seconds: number): void {
  const going = Math.min(1, move.speed / 70);
  gait.stride += (going - gait.stride) * Math.min(1, seconds * (going > gait.stride ? 16 : 11));
  if (move.speed === 0) {
    tidy(gait, seconds);
    return;
  }
  if (gait.stood > 0) {
    gait.stood = 0;
    // On its way under the body: it swings on into the first step instead.
    for (const foot of gait.feet) if (!foot.down) foot.from = whereNow(foot, foot.at);
  }
  const step = half(gait.stride);
  gait.duty = Math.max(0.2, Math.min(DOWN, (QUICKEST * 2 * step) / move.speed));
  const moved = (Math.hypot(move.forward, move.down) * gait.duty) / (2 * step);
  gait.phase = (gait.phase + moved) % 1;
  const pairs = 0.25 * running(gait);
  const places = [0, 0.25 + pairs, 0.5, 0.75 + pairs];
  gait.feet.forEach((foot, i) => {
    const at = (gait.phase + places[i]) % 1;
    const landed = at - foot.at < -0.5;
    foot.at = at;
    if (foot.down) {
      // Past the end of its time on the ground it swings from where it was at that moment.
      const after = at >= gait.duty && !landed ? Math.min(1, (at - gait.duty) / (moved || 1)) : 0;
      foot.ahead -= move.forward * (1 - after);
      foot.below -= move.down * (1 - after);
      const behind = -(foot.ahead * move.across + foot.below * move.climb);
      if (at < gait.duty && behind <= step + LATE) return;
      foot.down = false;
      foot.from = whereNow(foot, after > 0 ? gait.duty : at);
    }
    if (landed) {
      const place = step * (1 - (2 * at) / gait.duty);
      Object.assign(foot, { down: true, lifted: 0, aside: i >= FAR ? 1 : 0, ahead: place * move.across, below: place * move.climb });
      return;
    }
    const part = Math.max(0, Math.min(1, (at - foot.from.at) / Math.max(0.01, 1 - foot.from.at)));
    const swung = ease(part);
    foot.ahead = foot.from.ahead + (step * move.across - foot.from.ahead) * swung;
    foot.below = foot.from.below + (step * move.climb - foot.from.below) * swung;
    if (i >= FAR) foot.aside = foot.from.aside + (1 - foot.from.aside) * swung;
    foot.lifted = Math.max(gait.stride * Math.sin(Math.PI * part), foot.from.lifted * (1 - part));
  });
}

/** It stopped: one after the other the feet step back under it. */
function tidy(gait: Gait, seconds: number): void {
  if (gait.stood === 0) {
    for (const foot of gait.feet) foot.from = whereNow(foot, foot.at);
  }
  gait.stood += seconds;
  if (gait.stride < 0.01) gait.stride = 0;
  let turn = 0;
  for (const foot of gait.feet) {
    const { ahead, below, lifted, aside } = foot.from;
    if (ahead === 0 && below === 0 && lifted === 0 && aside === 0) continue;
    // One in the air already comes down at once.
    const wait = lifted > 0 ? 0 : turn * TIDY_GAP;
    if (lifted === 0) turn += 1;
    const part = Math.max(0, Math.min(1, (gait.stood - wait) / TIDY));
    if (part === 0) continue;
    if (part === 1) {
      Object.assign(foot, under(), { at: foot.at });
      continue;
    }
    foot.down = false;
    foot.ahead = ahead * (1 - ease(part));
    foot.below = below * (1 - ease(part));
    foot.aside = aside * (1 - ease(part));
    foot.lifted = lifted * (1 - part) + 0.4 * (1 - lifted) * Math.sin(Math.PI * part);
  }
}

/** A leg as drawn from its hip: for each pixel a point is below the hip, how far it goes forward, and how far down. */
export interface LegShape {
  lean: number;
  length: number;
  /** See `Foot`. */
  aside: number;
}

/**
 * The four legs, with the body `up` pixels above the ground. A foot that is down reaches the ground however
 * high the body is. In a hop (`air`, pixels) the fore legs go forward and the hind legs back.
 */
export function legs(gait: Gait, up: number, air: number): LegShape[] {
  const spread = Math.min(1, air / 5);
  return gait.feet.map((foot, i) => {
    const short = 1 - 0.3 * foot.lifted;
    const lean = (foot.ahead / LEG) * short;
    const length = Math.max(0.2, short * (1 + foot.below / LEG) + ((1 - foot.lifted) * up) / LEG);
    return {
      lean: lean + ((i % 2 === FORE ? 0.5 : -0.5) - lean) * spread,
      length: length + (0.9 - length) * spread,
      aside: i >= FAR ? Math.max(foot.aside, spread) : 0,
    };
  });
}
