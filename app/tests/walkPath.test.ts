/**
 * Shodh's way over the page. Run with Node 22.6+:
 *   node --experimental-strip-types --test app/tests/walkPath.test.ts
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { TALL, alongWay, hopHeight, leadsThrough, near, pace, sweep } from '../src/lib/walk/path.ts';
import type { Way } from '../src/lib/walk/path.ts';

const ROOMS = [{ width: 1280, height: 860 }, { width: 420, height: 600 }, { width: 2560, height: 1400 }];
const spots = ({ width, height }: { width: number; height: number }) =>
  [36, width * 0.3, width / 2, width * 0.8, width - 36].flatMap(x => [TALL, height * 0.4, height - 8].map(y => ({ x, y })));

/** Every way between the spots of a window, from rest and already going somewhere. */
function* ways() {
  for (const room of ROOMS) {
    for (const from of spots(room)) {
      for (const to of spots(room)) {
        if (from.x === to.x && from.y === to.y) continue;
        for (const open of [1, -1] as const) yield { room, from, to, moving: undefined, way: sweep(from, to, room, open) };
        for (const angle of [0, 1, 2.5, 4, 5.5]) {
          const moving = { heading: { x: Math.cos(angle), y: Math.sin(angle) }, speed: 300 };
          yield { room, from, to, moving, way: sweep(from, to, room, -1, moving) };
        }
      }
    }
  }
}

test('it starts at the spot, ends on the goal and level, and stays in the window', () => {
  let count = 0;
  for (const { room, from, to, way } of ways()) {
    count += 1;
    const { points } = way;
    const last = points[points.length - 1];
    assert.deepEqual([points[0].x, points[0].y, last.x, last.y], [from.x, from.y, to.x, to.y]);
    const before = points[points.length - 2];
    const where = `${JSON.stringify(from)} to ${JSON.stringify(to)} in ${room.width}`;
    assert.ok(Math.abs(last.y - before.y) <= Math.abs(last.x - before.x) * 0.2 + 1e-9, `level: ${where}`);
    for (const p of points) {
      assert.ok(p.x >= 36 - 1e-6 && p.x <= room.width - 36 + 1e-6 && p.y >= TALL - 1e-6 && p.y <= room.height + 1e-6, `${where}: ${p.x},${p.y}`);
    }
  }
  assert.ok(count > 3000);
});

test('already going, it goes on the way it was going', () => {
  const room = ROOMS[0];
  for (const angle of [0, 0.8, 2, 3, 4, 5]) {
    const heading = { x: Math.cos(angle), y: Math.sin(angle) };
    const { points } = sweep({ x: 640, y: 400 }, { x: 1000, y: 700 }, room, -1, { heading, speed: 300 });
    const [dx, dy] = [points[1].x - 640, points[1].y - 400];
    assert.ok((dx * heading.x + dy * heading.y) / Math.hypot(dx, dy) > 0.98, `${angle}`);
  }
});

test('a short way is walked straight there, not backwards first', () => {
  for (const dx of [5, 20, 35, 60, -5, -20, -35, -60]) {
    const { points } = sweep({ x: 600, y: 300 }, { x: 600 + dx, y: 300 }, ROOMS[0], dx < 0 ? -1 : 1);
    for (let i = 1; i < points.length; i += 1) assert.ok((points[i].x - points[i - 1].x) * dx >= -1e-9, `${dx} at ${i}`);
  }
});

/** The speeds of a whole way, sixty a second. */
function speeds(way: Way, first = 0): number[] {
  const found = [first];
  for (let s = 0; way.length - s > 0.3 && found.length < 3000;) {
    found.push(pace(way, s, found[found.length - 1], 1 / 60));
    s += found[found.length - 1] / 60;
  }
  return found;
}

test('it sets off and slows down gently, and always gets there', () => {
  for (const { way, moving, from, to } of ways()) {
    const all = speeds(way, moving?.speed);
    const where = `${JSON.stringify(from)} to ${JSON.stringify(to)}`;
    assert.ok(all.length < 900, `${where}: ${all.length} frames`);
    assert.ok(Math.max(...all) <= 330);
    for (let i = 1; i < all.length; i += 1) {
      assert.ok(all[i] - all[i - 1] <= 620 / 60 + 1e-6 && all[i - 1] - all[i] <= 1500 / 60 + 1e-6, `${where}: ${all[i - 1]} then ${all[i]}`);
    }
    assert.ok(all[all.length - 1] < 60, `${where}: it arrives slowly`);
  }
});

test('it is slow where it turns round', () => {
  const way = sweep({ x: 600, y: 300 }, { x: 200, y: 300 }, ROOMS[0], -1, { heading: { x: 1, y: 0 }, speed: 200 });
  const furthest = way.points.reduce((a, b) => (b.x > a.x ? b : a));
  assert.ok(furthest.x > 605 && furthest.x < 660, `${furthest.x}`);
  assert.ok(alongWay(way, furthest.s).fastest < 100);
});

test('from rest, no frame changes its speed or its direction by more than 25 pixels a second', () => {
  for (const { way, moving, from, to } of ways()) {
    if (moving) continue;
    let [s, speed, x, y, vx, vy] = [0, 0, from.x, from.y, 0, 0];
    while (way.length - s > 0.3) {
      speed = pace(way, s, speed, 1 / 60);
      s = Math.min(way.length, s + speed / 60);
      const at = alongWay(way, s);
      const [nx, ny] = [(at.x - x) * 60, (at.y - y) * 60];
      assert.ok(Math.hypot(nx - vx, ny - vy) < 25, `${JSON.stringify(from)} to ${JSON.stringify(to)} at ${s}: ${Math.hypot(nx - vx, ny - vy)}`);
      [x, y, vx, vy] = [at.x, at.y, nx, ny];
    }
  }
});

test('the next line or two is a hop, and none leaves the window', () => {
  assert.ok(near({ x: 500, y: 300 }, { x: 540, y: 340 }));
  assert.ok(!near({ x: 500, y: 300 }, { x: 540, y: 301 }));
  assert.ok(!near({ x: 500, y: 300 }, { x: 540, y: 500 }));
  assert.ok(!near({ x: 500, y: 300 }, { x: 640, y: 340 }));
  assert.ok(hopHeight({ x: 0, y: 300 }, { x: 0, y: 340 }) > 20);
  assert.ok(hopHeight({ x: 0, y: 50 }, { x: 0, y: 90 }) + TALL <= 50);
});

test('it says when its way leads through a box, and not when the box is aside or beside where it stands', () => {
  const to = { x: 300, y: 300 };
  const way = sweep({ x: 1200, y: 800 }, to, ROOMS[0], -1);
  const middle = way.points[Math.floor(way.points.length / 2)];
  assert.ok(leadsThrough(way, { x: middle.x - 40, y: middle.y - 60, w: 80, h: 80 }));
  assert.ok(!leadsThrough(way, { x: 20, y: 600, w: 200, h: 200 }));
  assert.ok(!leadsThrough(way, { x: to.x - 380, y: to.y - TALL, w: 340, h: 190 }));
});
