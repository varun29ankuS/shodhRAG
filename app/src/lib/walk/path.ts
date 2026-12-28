/**
 * The way Shodh walks over the page (`walker.ts` moves it): to the next line or two it hops, anywhere
 * else it goes in one sweep, round, and in level beside the thing. Pure (`app/tests/walkPath.test.ts`).
 */

/** Under its feet, window pixels. */
export interface Spot {
  x: number;
  y: number;
}

export interface Room {
  width: number;
  height: number;
}

/** 1 to the right, -1 to the left. */
export type Side = 1 | -1;

/** A point of the way: how far along it is, and how fast it may be passed so that no bend is torn round. */
interface WayPoint extends Spot {
  s: number;
  fastest: number;
}

export interface Way {
  points: readonly WayPoint[];
  length: number;
}

/** Its size standing. */
export const WIDE = 60;
export const TALL = 42;
/** Its middle stays this far from the window's sides. */
const EDGE = 36;
const PIECES = 90;
/** Pixels a second, each second: setting off, stopping, stopping when it must turn round, and in a bend. */
const START = 620;
const BRAKE = 380;
const HARD_BRAKE = 1500;
const BEND = 3200;
/** A turn on the spot is still walked, pixels a second. */
const TURN = 45;

const clamp = (v: number, low: number, high: number) => Math.max(low, Math.min(Math.max(low, high), v));

/** The next line or two: near enough to hop. */
export function near(from: Spot, to: Spot): boolean {
  const down = Math.abs(to.y - from.y);
  return down > 3 && down < 110 && Math.abs(to.x - from.x) < 90;
}

/**
 * The sweep from `from` to `to`. `open` is the side it faces standing: straight up or down it comes round
 * from the other one. Already walking, it goes on the way it was going (`moving`: a unit vector, and the speed).
 */
export function sweep(from: Spot, to: Spot, room: Room, open: Side, moving?: { heading: Spot; speed: number }): Way {
  const dx = to.x - from.x;
  const dy = to.y - from.y;
  const far = Math.hypot(dx, dy);
  const steep = Math.abs(dy) / (far || 1);
  // It may start or end nearer the side than it should walk.
  const inside = (x: number) => clamp(x, Math.min(EDGE, to.x), Math.max(room.width - EDGE, to.x));
  // Nearly straight up or down needs room to come round, a long way across does not; a few pixels need little.
  const lead = Math.min(230, 40 + far * 0.42, Math.abs(dx) * 1.2 + Math.abs(dy) * 2);
  let side: Side = dx < 0 ? -1 : 1;
  const onward = moving !== undefined && dx * moving.heading.x > 0 && Math.abs(dx) >= Math.abs(dy) * 0.35;
  if (Math.abs(dx) <= 30 && !onward) {
    side = moving && Math.abs(moving.heading.x) > 0.2 ? (moving.heading.x > 0 ? -1 : 1) : open;
    const space = (s: Side) => Math.abs(inside(to.x - s * lead) - to.x);
    const other: Side = side === 1 ? -1 : 1;
    // Right at the edge it comes from the other one: it must have some way to come in level.
    if (space(side) < Math.min(8, lead / 2) && space(other) > space(side)) side = other;
  }

  let first: Spot;
  if (moving) {
    const { heading, speed } = moving;
    const agree = far > 0 ? Math.max(0, (heading.x * dx + heading.y * dy) / far) : 0;
    // Called back it still needs room to stop; the curve goes some way towards this point, far less than all of it.
    const stopping = (8 * speed * speed) / (2 * HARD_BRAKE);
    const on = stopping + (Math.min(far * 0.36, speed * 0.7) - stopping) * agree;
    // Straight on, but not out of the window.
    const free = (at: number, way: number, low: number, high: number) => (way > 0 ? Math.max(0, high - at) / way : way < 0 ? Math.max(0, at - low) / -way : Infinity);
    const reach = Math.min(on, free(from.x, heading.x, EDGE, room.width - EDGE), free(from.y, heading.y, TALL, room.height));
    first = { x: from.x + heading.x * reach, y: from.y + heading.y * reach };
  } else {
    first = { x: inside(from.x + side * far * 0.3 * (1 - steep) - side * lead * 0.5 * steep), y: from.y + dy * 0.28 };
  }
  const last = { x: inside(to.x - side * lead), y: to.y };

  const points: WayPoint[] = [{ ...from, s: 0, fastest: Infinity }];
  for (let i = 1; i <= PIECES; i += 1) {
    const u = i / PIECES;
    const w = 1 - u;
    const at = (c: 'x' | 'y') => w ** 3 * from[c] + 3 * w * w * u * first[c] + 3 * w * u * u * last[c] + u ** 3 * to[c];
    const point = i === PIECES ? to : { x: at('x'), y: at('y') };
    const before = points[i - 1];
    points.push({ x: point.x, y: point.y, s: before.s + Math.hypot(point.x - before.x, point.y - before.y), fastest: Infinity });
  }
  for (let i = PIECES - 1; i > 0; i -= 1) {
    const [a, b, c] = [points[i - 1], points[i], points[i + 1]];
    const [px, py, qx, qy] = [b.x - a.x, b.y - a.y, c.x - b.x, c.y - b.y];
    const turned = Math.abs(Math.atan2(px * qy - py * qx, px * qx + py * qy));
    const bend = turned / Math.max(0.01, (c.s - a.s) / 2);
    b.fastest = Math.min(Math.max(TURN, Math.sqrt(BEND / Math.max(1e-6, bend))), Math.sqrt(c.fastest ** 2 + 2 * BRAKE * (c.s - b.s)));
  }
  return { points, length: points[PIECES].s };
}

/** Where it is `s` pixels along, and the most it may do there. */
export function alongWay(way: Way, s: number): Spot & { fastest: number } {
  const { points } = way;
  let [low, high] = [0, points.length - 1];
  while (high - low > 1) {
    const middle = (low + high) >> 1;
    if (points[middle].s <= s) low = middle;
    else high = middle;
  }
  const [a, b] = [points[low], points[high]];
  const u = clamp((s - a.s) / (b.s - a.s || 1), 0, 1);
  return { x: a.x + (b.x - a.x) * u, y: a.y + (b.y - a.y) * u, fastest: Math.min(b.fastest, a.fastest) };
}

/** Its speed `seconds` later, `s` pixels along: it sets off, keeps a pace that suits the length, and slows down in time. */
export function pace(way: Way, s: number, speed: number, seconds: number): number {
  const pacing = clamp(way.length * 0.75 + 50, 95, 330);
  const most = Math.min(pacing, Math.sqrt(2 * BRAKE * Math.max(0, way.length - s)) + 12, alongWay(way, s).fastest);
  return Math.max(Math.min(speed + START * seconds, most), speed - HARD_BRAKE * seconds);
}

/** Seconds: gathering itself, and in the air. */
export const CROUCH = 0.13;
export const LEAP = 0.4;

/** How high a hop goes, never out of the top of the window. */
export function hopHeight(from: Spot, to: Spot): number {
  return Math.min(20 + Math.abs(to.y - from.y) * 0.12, Math.max(0, Math.min(from.y, to.y) - TALL - 2));
}

/** Whether it would walk through `box` on its way. */
export function leadsThrough(way: Way, box: Spot & { w: number; h: number }): boolean {
  return way.points.some(({ x, y }) => x + WIDE / 2 > box.x && x - WIDE / 2 < box.x + box.w && y > box.y && y - TALL < box.y + box.h);
}
