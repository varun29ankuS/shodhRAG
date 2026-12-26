/**
 * The paper plane: the button that sent an email folds itself into one and flies out of the
 * window; if the email was not sent it banks round and comes home. Loaded only once an email
 * waits to be sent (`MailSky`). It draws on a canvas of its own over the window, which takes
 * no clicks and is gone when the plane is.
 */
import { HOME_SECONDS, wayHome, wayOut } from './planePath';
import type { Spot, WayPoint } from './planePath';
import type { Outcome } from './mailOutcome';

export interface Flight {
  /** The backend said how it went. It may say so at any time, or never. */
  settle: (phase: Outcome['phase']) => void;
  stop: () => void;
}

interface Launch {
  /** The pressed button, in the window. */
  from: { x: number; y: number; w: number; h: number };
  light: boolean;
  /** Where it is caught when it comes home: read as it flies, as that may move. */
  home: () => Spot | null;
}

type Vec = readonly [number, number, number];
type Colour = readonly [number, number, number];

/** Seconds: folding, drawing back like an arm, and the least it flies before it turns. */
const FOLDING = 0.56;
const PULLING = 0.2;
const TURNS_AFTER = 1;
/** Half its length, and how far you look down on it (radians). */
const SIZE = 33;
const LOOK = 0.84;
/** The ribbon behind it, pixels. */
const TAIL = 150;

const mix = (a: number, b: number, t: number) => a + (b - a) * t;
const ease = (t: number) => (t <= 0 ? 0 : t >= 1 ? 1 : t * t * (3 - 2 * t));
const dot = (a: Vec, b: Vec) => a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
const minus = (a: Vec, b: Vec): Vec => [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
const cross = (a: Vec, b: Vec): Vec => [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
const unit = (v: Vec): Vec => {
  const n = Math.hypot(v[0], v[1], v[2]) || 1;
  return [v[0] / n, v[1] / n, v[2] / n];
};
const rgb = (c: readonly number[]) => `rgb(${c.map(v => Math.round(v)).join(',')})`;

/**
 * One sheet in three dimensions: x to the nose, y up, z out along a wing. Four stages: flat,
 * corners in, folded shut, wings out. For each side: the middle fold (front, back), the wing
 * fold (front, back), the outer edge (front, back).
 */
const FOLD: readonly (readonly Vec[])[] = [
  [[1, 0, 0], [-1, 0, 0], [1, 0, 0.2], [-1, 0, 0.2], [1, 0, 0.58], [-1, 0, 0.58]],
  [[1, 0, 0], [-1, 0, 0], [0.92, 0, 0.08], [-1, 0, 0.2], [0.4, 0, 0.58], [-1, 0, 0.58]],
  [[1.04, -0.06, 0], [-1, -0.32, 0], [1.02, 0, 0.01], [-1, 0, 0.04], [0.15, 0.2, 0.05], [-1, 0.42, 0.1]],
  [[1.1, 0, 0], [-0.86, -0.4, 0], [1.1, 0, 0], [-1, 0.03, 0.06], [0.02, 0.09, 0.4], [-1.02, 0.15, 0.8]],
];
/** Each half's two faces, by their corners in `FOLD`: the body, then the wing. */
const FACES = [{ body: true, corners: [0, 2, 3, 1] }, { body: false, corners: [2, 4, 5, 3] }] as const;
const SUN = unit([-0.62, 0.62, 0.48]);
/** It starts as the button (`--c-accent`) and turns to paper: white outside, Shodh's red inside. */
const BUTTON: Colour = [201, 77, 28];
const RED: readonly [Colour, Colour] = [[142, 24, 14], [255, 108, 66]];
const WHITE: Colour = [255, 253, 250];
const SHADE = { light: [196, 190, 186] as Colour, dark: [150, 145, 146] as Colour };

interface Sheet {
  x: number;
  y: number;
  /** Where the nose points: x right, y up, z to you. */
  nose: Vec;
  /** How far you look down on it, and its bank (radians). */
  tilt: number;
  roll: number;
  /** Half its length and half its width. */
  length: number;
  width: number;
  /** 0 flat, 1 a plane. */
  folded: number;
}

interface Face {
  points: Vec[];
  body: boolean;
  back: boolean;
  lit: number;
  depth: number;
}

function drawSheet(g: CanvasRenderingContext2D, sheet: Sheet, light: boolean, ratio: number): void {
  const { x, y, tilt, roll, length, width, folded } = sheet;
  const nose = unit(sheet.nose);
  const eye: Vec = [0, Math.cos(tilt), Math.sin(tilt)];
  const along = dot(eye, nose);
  const level = unit([eye[0] - along * nose[0], eye[1] - along * nose[1], eye[2] - along * nose[2]]);
  const across = cross(nose, level);
  const [cos, sin] = [Math.cos(roll), Math.sin(roll)];
  const up: Vec = [level[0] * cos + across[0] * sin, level[1] * cos + across[1] * sin, level[2] * cos + across[2] * sin];
  const side = cross(nose, up);
  const stage = Math.min(2.999, folded * 3);
  const now = Math.floor(stage);
  const t = ease(stage - now);
  const paper = ease(folded * 1.5);

  const faces: Face[] = [];
  for (const wing of [1, -1]) {
    const corners = FOLD[now].map((p, i): Vec => {
      const q = FOLD[now + 1][i];
      const a = mix(p[0], q[0], t) * length;
      const b = mix(p[1], q[1], t) * length;
      const c = mix(p[2], q[2], t) * width * wing;
      const at = (n: 0 | 1 | 2) => nose[n] * a + up[n] * b + side[n] * c;
      const near = 1 + (at(2) / length) * 0.1;
      return [at(0) * near, at(1) * near, at(2)];
    });
    for (const { body, corners: order } of FACES) {
      const points = order.map(i => corners[i]);
      const flat = cross(minus(points[1], points[3]), minus(points[2], points[0]));
      if (Math.hypot(flat[0], flat[1], flat[2]) < 1e-6) continue;
      const normal = unit(flat);
      faces.push({
        points,
        body,
        // Which face of the sheet you see: the written one is white, the back is red.
        back: dot(normal, up) * normal[2] < 0,
        lit: Math.max(0, Math.min(1, 0.36 + 0.74 * (normal[2] < 0 ? -1 : 1) * dot(normal, SUN))),
        depth: (points[0][2] + points[1][2] + points[2][2] + points[3][2]) / 4 - (body ? 0.02 * length : 0),
      });
    }
  }
  faces.sort((a, b) => a.depth - b.depth);

  const trace = (points: readonly Vec[]) => {
    points.forEach((v, i) => (i === 0 ? g.moveTo(x + v[0], y - v[1]) : g.lineTo(x + v[0], y - v[1])));
    g.closePath();
  };
  g.save();
  g.shadowColor = light ? 'rgba(60,35,20,.34)' : 'rgba(0,0,0,.55)';
  g.shadowBlur = length * 0.42 * ratio;
  g.shadowOffsetY = length * 0.34 * ratio;
  g.fillStyle = rgb(WHITE);
  g.beginPath();
  for (const face of faces) trace(face.points);
  g.fill();
  g.restore();
  g.lineJoin = 'round';
  for (const { points, body, back, lit } of faces) {
    const [low, high] = (body && folded > 0.5) || back ? RED : [light ? SHADE.light : SHADE.dark, WHITE];
    const tone = (amount: number) => rgb(low.map((v, i) => mix(BUTTON[i], mix(v, high[i], Math.max(0, Math.min(1, amount))), paper)));
    // Paper is never one flat colour: it darkens into the crease and catches light at the edge.
    const shade = g.createLinearGradient(x + points[3][0], y - points[3][1], x + points[2][0], y - points[2][1]);
    shade.addColorStop(0, tone(lit * 1.05 - 0.2));
    shade.addColorStop(0.3, tone(lit * 1.05));
    shade.addColorStop(1, tone(lit * 1.05 + 0.1));
    g.fillStyle = shade;
    g.strokeStyle = shade;
    g.lineWidth = 0.5;
    g.beginPath();
    trace(points);
    g.fill();
    g.stroke();
    if (!body && folded > 0.98) {
      g.strokeStyle = light ? 'rgba(90,60,45,.38)' : 'rgba(255,255,255,.55)';
      g.lineWidth = 0.7;
      g.beginPath();
      g.moveTo(x + points[0][0], y - points[0][1]);
      g.lineTo(x + points[1][0], y - points[1][1]);
      g.lineTo(x + points[2][0], y - points[2][1]);
      g.stroke();
    }
  }
}

/** Where it turned round, and how it was flying there. */
interface Turn {
  at: number;
  from: Spot;
  velocity: Spot;
  size: number;
  heading: number;
}

export function launch({ from, light, home }: Launch): Flight {
  const width = window.innerWidth;
  const height = window.innerHeight;
  const ratio = Math.min(2, window.devicePixelRatio || 1);
  const button = { x: from.x + from.w / 2, y: from.y + from.h / 2 };
  const way = (() => {
    const back = button.x >= width / 2 ? -1 : 1;
    return wayOut({ x: button.x + back * 20, y: Math.max(40, button.y - 78) }, width, height);
  })();
  const start = way[0];
  const last = way[way.length - 1];
  /** 1 flying to the right, -1 to the left. */
  const side = Math.cos(start.heading) >= 0 ? 1 : -1;
  const level = side > 0 ? 0 : Math.PI;

  const canvas = document.createElement('canvas');
  canvas.width = Math.round(width * ratio);
  canvas.height = Math.round(height * ratio);
  canvas.style.cssText = `position:fixed;top:0;left:0;width:${width}px;height:${height}px;pointer-events:none;z-index:60`;
  canvas.setAttribute('aria-hidden', 'true');
  const g = canvas.getContext('2d');

  let frame: number | null = null;
  let before = 0;
  /** Seconds since the press. */
  let clock = 0;
  let index = 0;
  let failed = false;
  let over = false;
  let turn: Turn | null = null;
  const ribbon: { x: number; y: number; size: number; t: number }[] = [];

  const end = () => {
    if (frame !== null) cancelAnimationFrame(frame);
    frame = null;
    canvas.remove();
    document.removeEventListener('visibilitychange', onHidden);
  };
  const stop = () => {
    over = true;
    end();
  };
  const onHidden = () => {
    if (document.hidden) stop();
  };
  const begin = (leg: 'out' | 'home') => {
    canvas.dataset.paperPlane = leg;
    document.body.append(canvas);
    document.addEventListener('visibilitychange', onHidden);
    before = performance.now();
    frame = requestAnimationFrame(tick);
  };

  const line = (a: Spot, b: Spot, strength: number, size: number) => {
    if (!g) return;
    g.globalAlpha = strength * strength * 0.5;
    g.lineWidth = 0.4 + 1.3 * strength * size;
    g.beginPath();
    g.moveTo(a.x, a.y);
    g.lineTo(b.x, b.y);
    g.stroke();
  };

  const fold = (g: CanvasRenderingContext2D) => {
    const folded = Math.min(1, clock / FOLDING);
    const small = ease(folded * 1.25);
    const pulled = ease((clock - FOLDING) / PULLING);
    const risen = ease(folded * 1.1);
    const heading = level + (start.heading - level) * pulled;
    drawSheet(g, {
      x: mix(button.x, start.x, risen) - side * pulled * 24,
      y: mix(button.y, start.y, risen) - pulled * 5,
      nose: [Math.cos(heading), -Math.sin(heading), 0.22 * pulled],
      tilt: mix(Math.PI / 2, LOOK, risen),
      roll: 0,
      length: mix(from.w / 2, SIZE, small),
      width: mix(from.h / 1.16, SIZE, small),
      folded,
    }, light, ratio);
  };

  const flyOut = (g: CanvasRenderingContext2D, t: number) => {
    while (index < way.length - 1 && way[index].t < t) index += 1;
    const at = way[index];
    for (let i = Math.max(1, index - TAIL / 2); i < index - 12; i += 3) {
      line(way[i - 1], way[i + 2], (1 - ((index - i) * 2) / TAIL) * Math.min(1, way[i - 1].flown / 40), at.size);
    }
    g.globalAlpha = 1;
    const pull = Math.exp(-t * 16);
    drawSheet(g, {
      x: at.x - side * pull * 24,
      y: at.y - pull * 5,
      nose: [Math.cos(at.heading), -Math.sin(at.heading), 0.22],
      tilt: LOOK,
      roll: at.rock * 1.5,
      length: SIZE * at.size,
      width: SIZE * at.size,
      folded: 1,
    }, light, ratio);
  };

  /** From where it is, or, long gone, from the edge it left by. */
  const turnRound = (t: number, gone: boolean): Turn => {
    while (index < way.length - 1 && way[index].t < t) index += 1;
    const at: WayPoint = gone ? last : way[index];
    const earlier = way[Math.max(0, way.indexOf(at) - 8)];
    const seconds = Math.max(0.004, at.t - earlier.t);
    if (!gone) for (let i = Math.max(0, index - 75); i < index; i += 4) ribbon.push({ x: way[i].x, y: way[i].y, size: way[i].size, t: t - (at.t - way[i].t) });
    return {
      at: t,
      from: { x: at.x, y: at.y },
      velocity: gone ? { x: -side * 300, y: 0 } : { x: (at.x - earlier.x) / seconds, y: (at.y - earlier.y) / seconds },
      size: at.size,
      heading: gone ? Math.PI - level : at.heading,
    };
  };

  const flyHome = (g: CanvasRenderingContext2D, t: number, turned: Turn) => {
    const part = Math.min(1, (t - turned.at) / HOME_SECONDS);
    const at = wayHome(turned.from, turned.velocity, home() ?? button, part);
    const caught = ease((part - 0.86) / 0.14);
    const size = (mix(turned.size, 0.95, part) + 0.32 * Math.sin(Math.PI * part)) * (1 - 0.65 * caught);
    ribbon.push({ x: at.x, y: at.y, size, t });
    for (let i = 1; i < ribbon.length; i += 1) {
      const strength = 1 - (t - ribbon[i].t) / 0.5;
      if (strength > 0) line(ribbon[i - 1], ribbon[i], strength * (1 - caught), size);
    }
    // It keeps its speed: what the turn takes from its way across brings it round towards you.
    const speed = Math.min(1, Math.hypot(at.vx, at.vy) / 430);
    const towards = Math.sqrt(Math.max(0.05, 1 - speed * speed));
    const turning = ease(part * 5);
    g.globalAlpha = 1 - caught * 0.9;
    drawSheet(g, {
      x: at.x,
      y: at.y,
      nose: [mix(Math.cos(turned.heading), at.vx / 430, turning), mix(-Math.sin(turned.heading), -at.vy / 430, turning), mix(0.22, towards * 0.8, turning)],
      tilt: LOOK,
      roll: -side * 0.62 * Math.sin(Math.PI * Math.min(1, part * 1.5)),
      length: SIZE * size,
      width: SIZE * size,
      folded: 1,
    }, light, ratio);
    g.globalAlpha = 1;
    return part >= 1;
  };

  const tick = (time: number): void => {
    frame = null;
    if (!g) {
      stop();
      return;
    }
    clock += Math.min(0.05, Math.max(0, time - before) / 1000);
    before = time;
    g.setTransform(ratio, 0, 0, ratio, 0, 0);
    g.clearRect(0, 0, width, height);
    g.lineCap = 'butt';
    g.strokeStyle = light ? '#d9541c' : '#ff9a6b';
    const t = clock - FOLDING - PULLING;
    if (t < 0) {
      fold(g);
    } else if (failed && (turn !== null || t >= TURNS_AFTER)) {
      if (turn === null) {
        turn = turnRound(t, false);
        canvas.dataset.paperPlane = 'home';
      }
      if (flyHome(g, t, turn)) {
        stop();
        return;
      }
    } else if (t <= last.t) {
      flyOut(g, t);
    } else {
      // Out of the window. If it fails yet, it comes back in.
      end();
      return;
    }
    frame = requestAnimationFrame(tick);
  };

  begin('out');
  return {
    settle: phase => {
      if (over) return;
      if (phase !== 'notSent') {
        if (frame === null) over = true;
        return;
      }
      failed = true;
      if (frame !== null || turn !== null) return;
      turn = turnRound(clock - FOLDING - PULLING, true);
      begin('home');
    },
    stop,
  };
}
