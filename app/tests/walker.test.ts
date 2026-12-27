/**
 * Shodh walking, frame by frame, as it is drawn. Run with Node 22.6+:
 *   node --experimental-strip-types --test app/tests/walker.test.ts
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { existsSync, readFileSync, readdirSync } from 'node:fs';
import { createWalker } from '../src/lib/walk/walker.ts';
import type { Spot } from '../src/lib/walk/walker.ts';
import { PARTS } from '../src/lib/walk/parts.ts';
import { stage, through } from './walkStage.ts';

const HERE = { x: 1226, y: 790 };
const THERE = { x: 420, y: 210 };
type Stage = ReturnType<typeof stage>;

/** Where it stands: the point of its body that is over the spot, on the page. */
function feet(s: Stage): Spot {
  const sheet = s.pieces.filter(piece => piece.outline === PARTS[0][2]).pop();
  assert.ok(sheet);
  return through(sheet.at, 472, 771);
}

const close = (a: Spot, b: Spot, by = 1e-6) => assert.ok(Math.hypot(a.x - b.x, a.y - b.y) <= by, `${a.x},${a.y} is not ${b.x},${b.y}`);

/** Standing: every part of the logo once, all placed alike, its own size, over the spot. */
function stands(s: Stage, at: Spot, facing: 1 | -1) {
  assert.deepEqual(s.pieces.map(piece => piece.outline).sort(), PARTS.map(part => part[2]).sort());
  for (const piece of s.pieces) {
    assert.equal(piece.colour, PARTS.find(part => part[2] === piece.outline)?.[1]);
    [(60 / 780) * facing, 0, 0, 60 / 780].forEach((v, i) => assert.ok(Math.abs(piece.at[i] - v) < 1e-9));
  }
  close(feet(s), at);
}

test('standing, it is the logo, and no frame is asked for', () => {
  for (const [options, facing] of [[{}, -1], [{ rtl: true }, 1], [{ ratio: 1.5 }, -1], [{ calm: true }, -1]] as const) {
    const s = stage(options);
    const walker = createWalker(s.frame, s.canvas, { x: 700.4, y: 333.3 });
    stands(s, { x: 700.4, y: 333.3 }, facing);
    assert.equal(s.requests, 0);
    assert.equal(walker.moving, false);
  }
});

test('it walks there, says so once, settles, and stops asking for frames', () => {
  for (const to of [THERE, { x: 1226, y: 200 }, { x: 60, y: 780 }, { x: 1190, y: 740 }, { x: 1200, y: 790 }]) {
    for (const ratio of [1, 1.25, 2]) {
      const s = stage({ ratio });
      const walker = createWalker(s.frame, s.canvas, HERE);
      const said: boolean[] = [];
      walker.go(to, 'walk', arrived => said.push(arrived));
      assert.equal(walker.moving, true);
      assert.deepEqual(said, []);
      assert.ok(s.run() > 10);
      assert.deepEqual(said, [true]);
      assert.equal(walker.moving, false);
      assert.equal(s.waiting, false);
      stands(s, to, -1);
    }
  }
});

test('the feet drawn on the page hold still while they are down', () => {
  const s = stage();
  const walker = createWalker(s.frame, s.canvas, HERE);
  walker.go(THERE, 'walk', () => undefined);
  // The soles of the four legs as drawn, in the order far hind, far fore, near hind, near fore.
  const soles = () => {
    const found: Spot[] = [];
    let last: unknown = null;
    for (const piece of s.pieces) {
      const leg = piece.clips.length === 1 ? /^M(120 604|466 626)/.exec(piece.clips[0]) : null;
      if (leg && piece.at !== last && piece.outline === PARTS[0][2]) found.push(through(piece.at, leg[1] === '120 604' ? 238 : 540, 771));
      last = piece.at;
    }
    return found;
  };
  let before = soles();
  let [still, looked] = [0, 0];
  while (walker.moving && s.tick()) {
    const now = soles();
    if (before.length === 4 && now.length === 4) {
      looked += 1;
      now.forEach((sole, i) => { if (Math.hypot(sole.x - before[i].x, sole.y - before[i].y) < 0.01) still += 1; });
    }
    before = now;
  }
  assert.ok(looked > 100);
  // At a run a foot is down for a fifth of its step, at a walk for more than half.
  assert.ok(still / (looked * 4) > 0.12, `${still} of ${looked * 4}`);
});

test('nothing jumps: in no frame does it go further than its pace', () => {
  const s = stage();
  const walker = createWalker(s.frame, s.canvas, HERE);
  walker.go(THERE, 'walk', () => undefined);
  let before = feet(s);
  let frames = 0;
  while (s.tick()) {
    frames += 1;
    // The page scrolls, jumps, and the window changes twice in a row.
    if (frames > 20 && frames < 50) walker.keep({ x: 420, y: 210 + frames * 5 });
    if (frames === 70) { walker.keep({ x: 900, y: 700 }); s.resize(1100, 800); }
    if (frames === 71) walker.keep({ x: 300, y: 500 });
    if (frames === 100) walker.go({ x: 1000, y: 120 }, 'walk', () => undefined);
    const now = feet(s);
    // Its pace, with the bounce and the lean of its body.
    assert.ok(Math.hypot(now.x - before.x, now.y - before.y) < 330 / 60 + 6, `frame ${frames}: ${before.x},${before.y} to ${now.x},${now.y}`);
    before = now;
  }
  stands(s, { x: 1000, y: 120 }, -1);
});

test('the goal moves on the way: it ends there, still with true', () => {
  for (const from of [HERE, { x: 450, y: 260 }]) {
    for (const at of [1, 5, 15, 25]) {
      const s = stage();
      const walker = createWalker(s.frame, s.canvas, from);
      const said: boolean[] = [];
      walker.go(THERE, 'walk', arrived => said.push(arrived));
      for (let i = 0; i < at; i += 1) s.tick();
      assert.equal(walker.moving, true);
      walker.keep({ x: 431.5, y: 333 });
      walker.keep({ x: 440.5, y: 222 });
      s.run();
      assert.deepEqual(said, [true]);
      stands(s, { x: 440.5, y: 222 }, -1);
    }
  }
});

test('standing, it stays on its spot as the page moves, without a frame', () => {
  const s = stage();
  const walker = createWalker(s.frame, s.canvas, HERE);
  walker.keep({ x: 1000, y: 500 });
  stands(s, { x: 1000, y: 500 }, -1);
  assert.equal(s.requests, 0);
});

test('a newer go ends the older with false, even one that answers with another', () => {
  const s = stage();
  const walker = createWalker(s.frame, s.canvas, HERE);
  const said: string[] = [];
  walker.go(THERE, 'walk', arrived => said.push(`a ${arrived}`));
  for (let i = 0; i < 30; i += 1) s.tick();
  walker.go({ x: 1000, y: 700 }, 'walk', arrived => {
    said.push(`b ${arrived}`);
    if (!arrived) walker.go({ x: 700, y: 400 }, 'walk', last => said.push(`d ${last}`));
  });
  assert.deepEqual(said, ['a false']);
  for (let i = 0; i < 10; i += 1) s.tick();
  walker.go(HERE, 'appear', arrived => said.push(`c ${arrived}`));
  assert.deepEqual(said, ['a false', 'b false', 'c false']);
  s.run();
  assert.deepEqual(said, ['a false', 'b false', 'c false', 'd true']);
  stands(s, { x: 700, y: 400 }, -1);
});

test('called away in the middle of a hop it comes down on the way', () => {
  const s = stage();
  const walker = createWalker(s.frame, s.canvas, { x: 600, y: 400 });
  walker.go({ x: 620, y: 450 }, 'walk', () => undefined);
  for (let i = 0; i < 20; i += 1) s.tick();
  const before = feet(s);
  walker.go(THERE, 'walk', () => undefined);
  s.tick();
  const now = feet(s);
  assert.ok(Math.hypot(now.x - before.x, now.y - before.y) < 6);
  s.run();
  stands(s, THERE, -1);
});

test('to appear, or with reduced motion, it is there at once', () => {
  for (const calm of [false, true]) {
    const s = stage({ calm });
    const walker = createWalker(s.frame, s.canvas, HERE);
    const said: boolean[] = [];
    walker.go(THERE, calm ? 'walk' : 'appear', arrived => said.push(arrived));
    assert.deepEqual(said, [true]);
    assert.equal(walker.moving, false);
    assert.equal(s.requests, 0);
    stands(s, THERE, -1);
  }
});

test('hidden, or motion switched off, on the way: it is there, and asks for no more', () => {
  for (const cut of [(s: Stage) => s.hide(true), (s: Stage) => s.calm(true)]) {
    const s = stage();
    const walker = createWalker(s.frame, s.canvas, HERE);
    const said: boolean[] = [];
    walker.go(THERE, 'walk', arrived => said.push(arrived));
    for (let i = 0; i < 20; i += 1) s.tick();
    cut(s);
    assert.deepEqual(said, [true]);
    assert.equal(s.waiting, false);
    stands(s, THERE, -1);
    const asked = s.requests;
    walker.mood('speak');
    walker.go(HERE, 'walk', arrived => said.push(arrived));
    walker.keep({ x: 900, y: 600 });
    assert.equal(s.requests, asked);
    assert.deepEqual(said, [true, true]);
    // Seen again, it goes on speaking.
    s.hide(false);
    s.calm(false);
    assert.equal(s.waiting, true);
  }
});

test('a mood moves while it lasts, or is taken and kept', () => {
  const s = stage();
  const walker = createWalker(s.frame, s.canvas, HERE);
  for (const mood of ['think', 'listen', 'speak'] as const) {
    walker.mood(mood, () => 0.7);
    assert.equal(s.run(300), 300, mood);
    assert.notDeepEqual(s.pieces.map(piece => piece.at[0]), PARTS.map(() => -60 / 780));
    walker.mood('idle');
    assert.ok(s.run() < 200, `after ${mood}`);
    stands(s, HERE, -1);
  }
  walker.mood('asks');
  assert.ok(s.run() < 200);
  assert.ok(s.pieces.some(piece => Math.abs(piece.at[1]) > 0.005), 'its trunk is up');
  const asked = s.requests;
  walker.mood('asks');
  assert.equal(s.requests, asked);
});

test('a new theme, zoom or reading direction is one drawing, not a frame', () => {
  const s = stage();
  createWalker(s.frame, s.canvas, HERE);
  s.zoom(2);
  assert.equal(s.canvas.width, 320);
  stands(s, HERE, -1);
  s.theme('light');
  stands(s, HERE, -1);
  s.direction('rtl');
  stands(s, HERE, 1);
  assert.equal(s.requests, 0);
});

test('disposed, it asks for nothing, hears nothing, and ends its way with false', () => {
  const s = stage();
  const walker = createWalker(s.frame, s.canvas, HERE);
  const said: boolean[] = [];
  walker.go(THERE, 'walk', arrived => said.push(arrived));
  s.tick();
  walker.dispose();
  walker.dispose();
  assert.deepEqual(said, [false]);
  assert.equal(s.waiting, false);
  assert.equal(s.listening, 0);
  const asked = s.requests;
  walker.mood('speak');
  walker.keep({ x: 1, y: 1 });
  walker.go(THERE, 'walk', arrived => said.push(arrived));
  assert.deepEqual(said, [false, false]);
  assert.equal(s.requests, asked);
});

test('it is loaded on its own: nothing but its own files, and only on demand', () => {
  const folder = new URL('../src/lib/walk/', import.meta.url);
  for (const name of readdirSync(folder)) {
    for (const [, from] of readFileSync(new URL(name, folder), 'utf8').matchAll(/from '([^']+)'/g)) {
      assert.match(from, /^\.\/\w+\.ts$/, `${name} takes ${from}`);
      assert.ok(existsSync(new URL(from, folder)));
    }
  }
  const src = new URL('../src/', import.meta.url);
  for (const file of readdirSync(src, { recursive: true, encoding: 'utf8' })) {
    if (!/\.tsx?$/.test(file) || /lib[\\/]walk[\\/]/.test(file)) continue;
    const text = readFileSync(new URL(file.replace(/\\/g, '/'), src), 'utf8');
    for (const [line] of text.matchAll(/^(?:import|export)\b[^;]*?from\s+'[^']*lib\/walk\/[^']*'/gm)) {
      assert.match(line, /^import type\b/, `${file} loads the walk at start-up`);
    }
  }
});
