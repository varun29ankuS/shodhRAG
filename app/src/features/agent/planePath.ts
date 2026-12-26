/**
 * Where the paper plane flies (`plane.ts` draws it). The way out is worked out, not drawn:
 * weight, lift that grows with speed, a little drag and a light updraught, so a plane thrown
 * faster than it can hold climbs, slows, drops its nose and swoops on. The way home is one
 * smooth curve. Pure (`app/tests/planePath.test.ts`).
 */

export interface Spot {
  x: number;
  y: number;
}

/** A point of the way out, every two pixels. */
export interface WayPoint extends Spot {
  /** Where the nose points: radians, clockwise from the right. */
  heading: number;
  /** Seconds since it was let go. */
  t: number;
  /** The way flown so far, in pixels. */
  flown: number;
  /** Rocking from wing to wing. */
  rock: number;
  /** Its size: it goes away from you. */
  size: number;
}

const GRAVITY = 900;
const TRIM_SPEED = 400;
const LIFT = GRAVITY / TRIM_SPEED ** 2;
const DRAG = LIFT / 11;
const UPDRAUGHT = 46;
const STEP = 0.004;
/** It never flies longer, seconds. */
const LONGEST = 6;
/** Flown on past the window's edge before it is gone. */
const GONE = 240;

/** The way from `from` out of a `width` by `height` window, to the side with more room. */
export function wayOut(from: Spot, width: number, height: number): WayPoint[] {
  // Worked out flying to the left; to the right it is the mirror image.
  const side = from.x >= width / 2 ? -1 : 1;
  let x = side < 0 ? from.x : width - from.x;
  let y = from.y;
  const scale = Math.max(0.55, Math.min(1.3, x / 960));
  const room = Math.max(0, Math.min(1, (y - 60) / (230 * scale)));
  let speed = 470 + 165 * room;
  let climb = -0.12 + 0.42 * room;
  let flown = 0;
  let kept = -2;
  let out = 0;
  const points: WayPoint[] = [];
  for (let t = 0; t < LONGEST && out < GONE; t += STEP) {
    speed += (-GRAVITY * Math.sin(climb) - DRAG * speed * speed) * STEP;
    climb += ((LIFT * speed * speed - GRAVITY * Math.cos(climb)) / speed) * STEP;
    const dx = -Math.cos(climb) * speed * scale * STEP;
    const dy = (-Math.sin(climb) * speed - UPDRAUGHT) * scale * STEP;
    x += dx;
    y += dy;
    flown += Math.hypot(dx, dy);
    while (flown - kept >= 2) {
      kept += 2;
      if (x < -40 || y < -60 || y > height + 40) out += 2;
      points.push({
        x: side < 0 ? x : width - x,
        y,
        heading: side < 0 ? Math.PI + climb : -climb,
        t,
        flown: kept,
        rock: -side * Math.sin(t * 5.2) * 0.2 * Math.min(1, t * 2),
        size: 1.08 - 0.4 * Math.min(1, t / 3),
      });
    }
  }
  return points;
}

/** How long the way home takes, seconds. */
export const HOME_SECONDS = 1.7;

/**
 * The way home at `part` (0 to 1): from `from`, at the velocity it had, to `to`. With the
 * velocity there (pixels a second).
 */
export function wayHome(from: Spot, velocity: Spot, to: Spot, part: number): Spot & { vx: number; vy: number } {
  const inward = { x: (to.x >= from.x ? 1 : -1) * 330, y: 90 };
  const at = (u: number, side: 'x' | 'y') => {
    const square = u * u;
    const cube = square * u;
    return (2 * cube - 3 * square + 1) * from[side]
      + (cube - 2 * square + u) * HOME_SECONDS * velocity[side]
      + (3 * square - 2 * cube) * to[side]
      + (cube - square) * HOME_SECONDS * inward[side];
  };
  const end = Math.min(1, part + 0.01);
  const speed = (side: 'x' | 'y') => (at(end, side) - at(end - 0.01, side)) / 0.01 / HOME_SECONDS;
  return { x: at(part, 'x'), y: at(part, 'y'), vx: speed('x'), vy: speed('y') };
}
