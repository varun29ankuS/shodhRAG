/**
 * Shodh on its feet: it walks over the page to what it talks about, and stands there (`figure.ts` draws it,
 * `path.ts` is its way, `gait.ts` its feet). Nothing runs once it stands: no frame is asked for at rest,
 * while the window is hidden, or under reduced motion. Loaded on demand (`import('./walker')`).
 *
 * The frame is `WIDE` by `TALL` pixels, fixed at the window's top left corner; its place is written here.
 * The canvas in it is larger, for the leaps, the shadow and the voice, and takes no clicks.
 */
import { Figure, lively } from './figure.ts';
import type { Mood } from './figure.ts';
import { CROUCH, LEAP, TALL, WIDE, alongWay, hopHeight, leadsThrough, near, pace, sweep } from './path.ts';
import type { Side, Spot, Way } from './path.ts';

export { TALL, WIDE };
export type { Mood, Spot };
export type Manner = 'walk' | 'appear';

export interface Walker {
  /** Goes there. `done` hears once whether it arrived; a newer `go` ends the older with false. */
  go(to: Spot, manner: Manner, done: (arrived: boolean) => void): void;
  /** The page moved, and its spot with it: standing it stays on it, walking its way bends there. */
  keep(to: Spot): void;
  /** `level`, 0 to 1, is how loud it speaks now; without it, it keeps a rhythm of its own. */
  mood(mood: Mood, level?: () => number): void;
  /** Whether going to `to` now, on foot, would lead it through `box`. A hop is over at once and does not count. */
  wouldCross(to: Spot, box: Spot & { w: number; h: number }): boolean;
  readonly moving: boolean;
  dispose(): void;
}

/** The canvas, pixels each way, and the spot under the feet on it. */
const CANVAS = 160;
const FEET = { x: 80, y: 140 };
const FALL = 2400;
/** Close enough to put on the goal unseen, pixels. */
const THERE = 0.3;

/** On the way: a sweep, or a hop. */
type Trip =
  | { kind: 'sweep'; way: Way; s: number }
  | { kind: 'hop'; clock: number; high: number; part: number };

interface Errand {
  trip: Trip;
  done: (arrived: boolean) => void;
}

export function createWalker(frame: HTMLElement, canvas: HTMLCanvasElement, at: Spot): Walker {
  const root = document.documentElement;
  const calm = window.matchMedia('(prefers-reduced-motion: reduce)');
  const g = canvas.getContext('2d');
  // Standing it looks at what it stands beside, which ends where it is: to the left, right-to-left to the right.
  const home = (): Side => (getComputedStyle(root).direction === 'rtl' ? 1 : -1);

  const spot: Spot = { x: at.x, y: at.y };
  let goal: Spot = { x: at.x, y: at.y };
  let open = home();
  let facing: Side = open;
  let errand: Errand | null = null;
  let speed = 0;
  let heading: Spot = { x: facing, y: 0 };
  let air = 0;
  let falling = 0;
  let mood: Mood = 'idle';
  let level: (() => number) | undefined;
  let loud = 0;
  let clock = 0;
  let frameId: number | null = null;
  let last = 0;
  let drawnAt = 0;
  let disposed = false;
  const figure = new Figure(facing);

  canvas.style.position = 'absolute';
  canvas.style.left = `${WIDE / 2 - FEET.x}px`;
  canvas.style.top = `${TALL - FEET.y}px`;
  canvas.style.width = `${CANVAS}px`;
  canvas.style.height = `${CANVAS}px`;
  canvas.style.maxWidth = 'none';
  canvas.style.pointerEvents = 'none';

  const ratio = () => window.devicePixelRatio || 1;
  const still = () => calm.matches || document.hidden;

  const paint = () => {
    const scale = ratio();
    drawnAt = scale;
    // The frame goes by whole pixels of the screen and the drawing by the rest, so it is never blurred.
    const x = Math.round((spot.x - WIDE / 2) * scale) / scale;
    const y = Math.round((spot.y - TALL) * scale) / scale;
    frame.style.transform = `translate(${x}px, ${y}px)`;
    if (!g) return;
    const size = Math.round(CANVAS * scale);
    if (canvas.width !== size || canvas.height !== size) {
      canvas.width = size;
      canvas.height = size;
    }
    g.setTransform(scale, 0, 0, scale, 0, 0);
    g.clearRect(0, 0, CANVAS, CANVAS);
    figure.draw(g, FEET.x + spot.x - WIDE / 2 - x, FEET.y + spot.y - TALL - y, !root.classList.contains('dark'));
  };

  const pause = () => {
    if (frameId !== null) cancelAnimationFrame(frameId);
    frameId = null;
    frame.style.willChange = '';
  };

  const wake = () => {
    if (frameId !== null) return;
    frame.style.willChange = 'transform';
    last = performance.now();
    frameId = requestAnimationFrame(tick);
  };

  /** Stands on the goal, in its mood, with nothing left to move by itself. */
  const settle = () => {
    pause();
    spot.x = goal.x;
    spot.y = goal.y;
    speed = 0;
    air = 0;
    falling = 0;
    open = home();
    facing = open;
    loud = 0;
    figure.land(mood, facing);
    paint();
    if (lively(mood) && !still()) wake();
  };

  /** It is there: it stops being on an errand before it says so, as the answer may be the next one. */
  const arrive = () => {
    const over = errand;
    errand = null;
    over?.done(true);
  };

  const walkOn = (trip: Trip & { kind: 'sweep' }, seconds: number): boolean => {
    speed = pace(trip.way, trip.s, speed, seconds);
    trip.s = Math.min(trip.way.length, trip.s + speed * seconds);
    const there = trip.way.length - trip.s < THERE;
    const next = there ? goal : alongWay(trip.way, trip.s);
    const [dx, dy] = [next.x - spot.x, next.y - spot.y];
    const way = Math.hypot(dx, dy);
    if (way > 0.01) heading = { x: dx / way, y: dy / way };
    if (Math.abs(heading.x) > 0.22) facing = heading.x > 0 ? 1 : -1;
    spot.x = next.x;
    spot.y = next.y;
    return there;
  };

  const hopOn = (trip: Trip & { kind: 'hop' }, seconds: number): boolean => {
    trip.clock += seconds;
    speed = 0;
    if (Math.abs(goal.x - spot.x) > 6) facing = goal.x > spot.x ? 1 : -1;
    if (trip.clock < CROUCH) return false;
    const part = Math.min(1, (trip.clock - CROUCH) / LEAP);
    // What is left of the way in what is left of the time: it lands on the goal wherever that is by then.
    const share = part === 1 ? 1 : (part - trip.part) / (1 - trip.part);
    spot.x += (goal.x - spot.x) * share;
    spot.y += (goal.y - spot.y) * share;
    trip.part = part;
    air = trip.high * 4 * part * (1 - part);
    return part === 1;
  };

  const tick = (time: number): void => {
    frameId = null;
    const seconds = Math.min(0.034, Math.max(0, time - last) / 1000);
    last = time;
    clock += seconds;
    const before = { ...spot };
    let there = false;
    let crouch = false;
    let pacing = 0;
    const trip = errand?.trip;
    if (trip?.kind === 'hop') {
      there = hopOn(trip, seconds);
      crouch = trip.clock < CROUCH;
    } else {
      // Called away in the middle of a hop, it comes down on the way.
      falling = air > 0 ? falling + FALL * seconds : 0;
      air = Math.max(0, air - falling * seconds);
      if (trip) {
        there = walkOn(trip, seconds);
        pacing = speed;
      }
    }
    if (there) {
      if (trip?.kind === 'hop') {
        air = 0;
        figure.stomp();
      }
      spot.x = goal.x;
      spot.y = goal.y;
      speed = 0;
    }
    const wanted = mood !== 'speak' ? 0 : level ? Math.max(0, Math.min(1, level())) : 0.35 + 0.35 * Math.sin(clock * 11.8) * Math.sin(clock * 3.2);
    loud += (wanted - loud) * (1 - Math.exp(-21 * seconds));
    figure.step({
      mood,
      loud,
      facing,
      air,
      crouch,
      move: { forward: (spot.x - before.x) * facing, down: spot.y - before.y, speed: pacing, across: heading.x * facing, climb: heading.y },
    }, seconds);
    if (there) {
      facing = open;
      heading = { x: facing, y: 0 };
    }
    paint();
    if ((errand && !there) || air > 0 || !figure.settled(mood, facing)) frameId = requestAnimationFrame(tick);
    else pause();
    if (there) arrive();
  };

  /** From where it is, the way it goes, to `to`. */
  const tripTo = (to: Spot, moving: { heading: Spot; speed: number } | undefined): Trip =>
    moving === undefined && near(spot, to)
      ? { kind: 'hop', clock: 0, high: hopHeight(spot, to), part: 0 }
      : { kind: 'sweep', way: sweep(spot, to, { width: window.innerWidth, height: window.innerHeight }, home(), moving), s: 0 };
  const underWay = () => (speed > 40 ? { heading, speed } : undefined);

  const go: Walker['go'] = (to, manner, done) => {
    if (disposed) {
      done(false);
      return;
    }
    const older = errand;
    const moving = underWay();
    goal = { x: to.x, y: to.y };
    open = home();
    const mine: Errand = { done, trip: tripTo(goal, moving) };
    errand = mine;
    if (!moving) speed = 0;
    older?.done(false);
    // The older one's answer may have sent it elsewhere already, or put it away.
    if (errand !== mine) return;
    if (manner === 'appear' || still()) {
      settle();
      arrive();
    } else wake();
  };

  const keep: Walker['keep'] = to => {
    if (disposed || (to.x === goal.x && to.y === goal.y)) return;
    goal = { x: to.x, y: to.y };
    if (!errand) {
      spot.x = goal.x;
      spot.y = goal.y;
      paint();
    } else if (errand.trip.kind === 'sweep') {
      // From where it is, the way it goes: so nothing jumps however often the page moves.
      const moving = speed > 0 ? { heading, speed } : undefined;
      errand.trip = { kind: 'sweep', way: sweep(spot, goal, { width: window.innerWidth, height: window.innerHeight }, open, moving), s: 0 };
    }
  };

  /** Hidden, or motion switched off, on the way: it is there. */
  const cutShort = () => {
    if (!still()) {
      if (lively(mood)) wake();
      return;
    }
    settle();
    if (errand) arrive();
  };

  /** Zoomed, or on another screen: drawn again for it, once. */
  let sharpness: MediaQueryList | null = null;
  const onRatio = () => {
    sharpness?.removeEventListener('change', onRatio);
    sharpness = window.matchMedia(`(resolution: ${ratio()}dppx)`);
    sharpness.addEventListener('change', onRatio);
    if (frameId === null && ratio() !== drawnAt) paint();
  };
  /** The shadow is the theme's, and it faces the way the page reads. */
  const looks = new MutationObserver(() => {
    if (frameId !== null) return;
    if (home() !== open) settle();
    else paint();
  });

  document.addEventListener('visibilitychange', cutShort);
  calm.addEventListener('change', cutShort);
  looks.observe(root, { attributes: true, attributeFilter: ['class', 'dir'] });
  figure.land(mood, facing);
  paint();
  onRatio();

  return {
    go,
    keep,
    mood(next, nextLevel) {
      if (disposed) return;
      level = nextLevel;
      if (next === mood) return;
      mood = next;
      if (!still()) wake();
      else if (!errand) settle();
    },
    wouldCross(to, box) {
      if (disposed || still()) return false;
      const trip = tripTo(to, underWay());
      return trip.kind === 'sweep' && leadsThrough(trip.way, box);
    },
    get moving() {
      return errand !== null;
    },
    dispose() {
      if (disposed) return;
      disposed = true;
      pause();
      document.removeEventListener('visibilitychange', cutShort);
      calm.removeEventListener('change', cutShort);
      sharpness?.removeEventListener('change', onRatio);
      looks.disconnect();
      const over = errand;
      errand = null;
      over?.done(false);
    },
  };
}
