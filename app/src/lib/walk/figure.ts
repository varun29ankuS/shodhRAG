/**
 * Draws Shodh on a canvas (`walker.ts` says when, and where). Standing, it is the logo, piece for piece.
 * Walking, each leg swings from its hip, and the far legs come out from behind the near ones.
 */
import { FAR, FORE, bounce, legs, stand, standing, stepGait } from './gait.ts';
import type { Advance, Gait } from './gait.ts';
import { PARTS } from './parts.ts';
import { WIDE } from './path.ts';
import type { Side, Spot } from './path.ts';

export type Mood = 'idle' | 'think' | 'listen' | 'speak' | 'asks';

/** The logo is 780 units wide; its soles are at 771 down, and it turns and sways about 532 across. */
const SCALE = WIDE / 780;
const SOLE = 771;
const MIDDLE = 532;
/** It stands a little off its middle: the trunk reaches out over the spot's far side. */
const OFF_MIDDLE = 60;
const DEGREE = Math.PI / 180;

/** The trunk hangs from the head, its tip from the trunk. */
const TRUNK: ReadonlySet<number> = new Set([9, 31]);
const TIP: ReadonlySet<number> = new Set([17, 22, 39]);
/** The sheets the whole logo lies on; walking, they are not drawn under the raised trunk (`SHEETS`). */
const LAST_SHEET = 3;
/** Pieces of the logo that lie over the legs but do not go with them. */
const NOT_LEG: ReadonlySet<number> = new Set([3, 21, 23, 77, 97]);
const SHEETS = 'M0 0H1024V400L812 479L716 512V1024H0Z';
const ALL = 'M0 0H1024V1024H0Z';
/** The hind and the fore leg: the hip, the piece of the logo the leg is, and what of it goes on behind the body, so that no line shows between them. */
const LEGS = [
  { x: 238, y: 604, outline: 'M120 604H300L346 652L306 800H120Z', hidden: 'M150 566H290V606H150ZM290 590H308L358 644L346 652L300 604H290Z' },
  { x: 540, y: 604, outline: 'M466 626L480 604H612L660 800H500Z', hidden: 'M482 566H600V606H482ZM454 620L472 590H626V606H480L466 626Z' },
] as const;
/** The end of the trunk, where the rings of the voice leave it. */
const MOUTH = { x: 918, y: 632 };

/** Degrees: the trunk, its tip, the body. */
const POSES: Record<Mood, readonly [number, number, number]> = {
  idle: [0, 0, 0],
  think: [-6, -22, -3],
  listen: [-14, -16, -4],
  speak: [-34, -26, -3],
  asks: [-20, -24, -3],
};
/** Seconds a ring takes to leave, and the least between two. */
const RING = 0.6;
const RING_GAP = 0.2;

/** A spring of its own stiffness and damping. */
class Spring {
  value: number;
  velocity = 0;
  private readonly stiffness: number;
  private readonly damping: number;

  constructor(value: number, stiffness: number, damping: number) {
    this.value = value;
    this.stiffness = stiffness;
    this.damping = damping;
  }

  step(goal: number, seconds: number): void {
    const steps = Math.max(1, Math.ceil(seconds / 0.017));
    const dt = seconds / steps;
    for (let i = 0; i < steps; i += 1) {
      this.velocity += (-this.stiffness * (this.value - goal) - this.damping * this.velocity) * dt;
      this.value += this.velocity * dt;
    }
  }

  land(goal: number): void {
    this.value = goal;
    this.velocity = 0;
  }

  /** Within `close` of its goal, and slow. */
  rests(goal: number, close: number): boolean {
    return Math.abs(this.value - goal) < close && Math.abs(this.velocity) < close * 10;
  }
}

/** How it is in this frame. */
export interface Bearing {
  mood: Mood;
  /** How loud it speaks, 0 to 1. */
  loud: number;
  facing: Side;
  move: Advance;
  /** Pixels above the ground, in a hop. */
  air: number;
  /** Gathering itself to hop. */
  crouch: boolean;
}

interface Drawn {
  id: number;
  fill: string;
  path: Path2D;
}

/** `fill`, `by` darker (0 to 1). */
function darker(fill: string, by: number): string {
  if (by <= 0) return fill;
  const n = parseInt(fill.slice(1), 16);
  const tone = (shift: number) => Math.floor(((n >> shift) & 255) * (1 - by));
  return `rgb(${tone(16)},${tone(8)},${tone(0)})`;
}

export class Figure {
  private readonly gait: Gait = stand();
  private readonly trunk = new Spring(0, 210, 15);
  private readonly tip = new Spring(0, 170, 11);
  private readonly lean = new Spring(0, 180, 16);
  private readonly squash = new Spring(1, 420, 20);
  private readonly face: Spring;
  private readonly parts: Drawn[];
  private readonly legs: Path2D[];
  private readonly sheets: Path2D;
  /** All but the legs. */
  private readonly body: Path2D;
  private rings: { age: number; loud: number }[] = [];
  private sinceRing = 0;
  private time = 0;
  private air = 0;
  private across = 1;
  private climb = 0;

  constructor(facing: Side) {
    this.face = new Spring(facing, 210, 24);
    this.parts = PARTS.map(([id, fill, outline]) => ({ id, fill, path: new Path2D(outline) }));
    this.sheets = new Path2D(SHEETS);
    this.legs = LEGS.map(({ outline, hidden }) => new Path2D(outline + hidden));
    this.body = new Path2D(ALL + LEGS.map(({ outline }) => outline).join(''));
  }

  /** It lands from a hop. */
  stomp(): void {
    this.squash.velocity -= 5;
  }

  /** Moves everything on by `seconds`. */
  step({ mood, loud, facing, move, air, crouch }: Bearing, seconds: number): void {
    this.time += seconds;
    this.air = air;
    const follow = Math.min(1, seconds * 14);
    this.across += (move.across - this.across) * follow;
    this.climb += (move.climb - this.climb) * follow;
    stepGait(this.gait, { ...move, across: this.across, climb: this.climb }, seconds);
    const { phase, stride, duty } = this.gait;
    const [trunk, tip, lean] = POSES[mood];
    const beat = Math.sin(phase * 4 * Math.PI) * stride;
    const talk = mood === 'speak' ? Math.sin(this.time * 14) * loud * 16 - loud * 14 : 0;
    // Only where a mood keeps the frames going anyway, or on the way.
    const sway = Math.sin(this.time * 1.6) * 2.5 * (lively(mood) ? 1 : stride);
    this.trunk.step(trunk + talk + sway + beat * 7 - stride * 8, seconds);
    this.tip.step(tip + talk * 1.2 + sway * 1.6 - beat * 9, seconds);
    this.lean.step(lean + stride * (duty < 0.5 ? 3 : 1) + beat * 0.8, seconds);
    this.face.step(facing, seconds);
    this.squash.step(crouch ? 0.84 : 1, seconds);
    this.sinceRing += seconds;
    if (mood === 'speak' && loud > 0.28 && this.sinceRing > RING_GAP) {
      this.rings.push({ age: 0, loud });
      this.sinceRing = 0;
    }
    for (const ring of this.rings) ring.age += seconds;
    this.rings = this.rings.filter(ring => ring.age < RING);
    if (this.settled(mood, facing)) this.land(mood, facing);
  }

  /** Nothing more would change by itself. */
  settled(mood: Mood, facing: Side): boolean {
    const [trunk, tip, lean] = POSES[mood];
    return !lively(mood) && this.air === 0 && this.rings.length === 0 && standing(this.gait)
      && this.trunk.rests(trunk, 0.1) && this.tip.rests(tip, 0.1) && this.lean.rests(lean, 0.05)
      && this.face.rests(facing, 0.002) && this.squash.rests(1, 0.002);
  }

  /** As it stands in this mood, at once. */
  land(mood: Mood, facing: Side): void {
    const [trunk, tip, lean] = POSES[mood];
    Object.assign(this.gait, stand());
    this.trunk.land(trunk);
    this.tip.land(tip);
    this.lean.land(lean);
    this.face.land(facing);
    this.squash.land(1);
    this.rings = [];
    this.air = 0;
    this.across = 1;
    this.climb = 0;
  }

  /** Draws it standing on (`x`, `y`). */
  draw(g: CanvasRenderingContext2D, x: number, y: number, light: boolean): void {
    const { gait, air } = this;
    const up = air + bounce(gait);
    const face = this.face.value;
    const squash = this.squash.value;
    // Edge on, as it turns round, it is a little darker.
    const dim = (1 - Math.min(1, Math.abs(face))) * 0.35;
    const lean = this.lean.value * DEGREE;
    // The legs by themselves: on its way, or where the body leans over feet that stay on the ground.
    const apart = air > 0 || !standing(gait) || lean !== 0;
    // Standing it leans from the soles, and its hips go with it; on its way it leans from the hips.
    const loose = Math.max(Math.min(1, gait.stride * 3), Math.min(1, air / 6));
    const [cos, sin] = [Math.cos(lean), Math.sin(lean)];

    g.save();
    g.globalAlpha = (light ? 0.16 : 0.5) / (1 + up * 0.05);
    g.fillStyle = '#000';
    g.beginPath();
    g.ellipse(x, y + 0.5, 23 - Math.min(10, up * 0.25), 2.6, 0, 0, Math.PI * 2);
    g.fill();
    g.restore();

    g.save();
    g.translate(x, y - up);
    g.scale(SCALE * face * (2 - squash), SCALE * squash);
    g.translate(OFF_MIDDLE - MIDDLE, -SOLE);
    // Its own colour round each piece closes the seams between them.
    g.lineWidth = 2;
    const put = (part: Drawn, colour: string) => {
      g.fillStyle = colour;
      g.strokeStyle = colour;
      g.fill(part.path);
      g.stroke(part.path);
    };
    const about = (px: number, py: number, angle: number) => {
      g.translate(px, py);
      g.rotate(angle);
      g.translate(-px, -py);
    };
    const plain = (part: Drawn) => put(part, darker(part.fill, dim));
    const hangs = (part: Drawn) => TRUNK.has(part.id) || TIP.has(part.id);

    if (apart) {
      const shapes = legs(gait, up - air, air);
      const leg = (i: number) => {
        const { x: hipX, y: hipY } = LEGS[i % 2];
        const { lean: swing, length, aside } = shapes[i];
        const far = i >= FAR;
        const [fromX, tall] = [hipX - MIDDLE, SOLE - hipY];
        // How far the leaning body takes the hip. The leg gives by as much, so the sole stays.
        const across = (fromX * cos + tall * sin - fromX) * (1 - loose);
        const down = (fromX * sin - tall * cos + tall) * (1 - loose);
        g.save();
        g.translate(hipX + 12 * aside + across, hipY + down);
        g.transform(1, 0, swing - across / tall, length - down / tall, 0, 0);
        g.translate(-hipX, -hipY);
        g.clip(this.legs[i % 2]);
        for (const part of this.parts) {
          if (!hangs(part) && !NOT_LEG.has(part.id)) put(part, darker(part.fill, far ? 0.42 + dim : dim));
        }
        g.restore();
      };
      // Standing, the far ones are hidden, and would only darken the near ones' edges.
      if (air > 0 || !standing(gait)) {
        leg(FAR);
        leg(FAR + FORE);
      }
      leg(0);
      leg(FORE);
    }

    about(MIDDLE, SOLE - 170 * loose, lean);
    g.save();
    about(772, 492, this.trunk.value * DEGREE);
    // In the logo's order: the dark fold of the tip lies over the trunk.
    let mouth = { x: 0, y: 0 };
    for (const part of this.parts) {
      if (TRUNK.has(part.id)) plain(part);
      if (!TIP.has(part.id)) continue;
      g.save();
      about(803, 612, this.tip.value * DEGREE);
      plain(part);
      const { a, b, c, d, e, f } = g.getTransform();
      mouth = { x: a * MOUTH.x + c * MOUTH.y + e, y: b * MOUTH.x + d * MOUTH.y + f };
      g.restore();
    }
    g.restore();
    if (apart) g.clip(this.body, 'evenodd');
    g.save();
    g.clip(this.sheets);
    for (const part of this.parts) if (part.id <= LAST_SHEET) plain(part);
    g.restore();
    for (const part of this.parts) if (part.id > LAST_SHEET && !hangs(part)) plain(part);
    g.restore();

    this.drawRings(g, mouth, face < 0 ? -1 : 1, light);
  }

  /** Speaking: a ring leaves the trunk with each louder syllable. `mouth` is in the canvas's own pixels. */
  private drawRings(g: CanvasRenderingContext2D, mouth: Spot, side: Side, light: boolean): void {
    if (this.rings.length === 0) return;
    const now = g.getTransform();
    const at = { x: (mouth.x - now.e) / now.a, y: (mouth.y - now.f) / now.d };
    g.save();
    g.lineCap = 'round';
    g.strokeStyle = light ? '#d9541c' : '#ff8a55';
    for (const { age, loud } of this.rings) {
      const u = age / RING;
      g.globalAlpha = (1 - u) * Math.min(1, loud + 0.3);
      g.lineWidth = 2 - u;
      g.beginPath();
      if (side < 0) g.arc(at.x + 1, at.y, 4 + u * 13, Math.PI - 0.55, Math.PI + 0.95);
      else g.arc(at.x - 1, at.y, 4 + u * 13, -0.95, 0.55);
      g.stroke();
    }
    g.restore();
  }
}

/** It thinks, listens or speaks: it sways all the while. The others are poses it takes and keeps. */
export function lively(mood: Mood): boolean {
  return mood === 'think' || mood === 'listen' || mood === 'speak';
}
