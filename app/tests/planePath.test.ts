/**
 * The paper plane's way. Run with Node 22.6+:
 *   node --experimental-strip-types --test app/tests/planePath.test.ts
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { wayHome, wayOut } from '../src/features/agent/planePath.ts';

const [W, H] = [1280, 860];

test('it leaves the window, soon, from anywhere', () => {
  for (const [w, h] of [[W, H], [760, 700], [2560, 1400]]) {
    for (const x of [0.05, 0.3, 0.5, 0.75, 0.97]) {
      for (const y of [0.06, 0.5, 0.95]) {
        const from = { x: w * x, y: h * y };
        const way = wayOut(from, w, h);
        const last = way[way.length - 1];
        assert.ok(Math.hypot(way[0].x - from.x, way[0].y - from.y) < 8, 'it starts at the button');
        assert.ok(last.x < 0 || last.x > w || last.y < 0 || last.y > h, `${w}x${h} from ${x},${y} ends at ${last.x},${last.y}`);
        assert.ok(last.t < 6, `${last.t}`);
        assert.ok(way.every(p => Number.isFinite(p.x + p.y + p.heading + p.rock)));
      }
    }
  }
});

test('it flies to the side with more room, nose first, the two sides alike', () => {
  const left = wayOut({ x: 900, y: 700 }, W, H);
  const right = wayOut({ x: W - 900, y: 700 }, W, H);
  assert.ok(left[200].x < 900);
  assert.ok(right[200].x > W - 900);
  assert.ok(Math.abs(left[200].x - (W - right[200].x)) < 1e-6 && Math.abs(left[200].y - right[200].y) < 1e-6);
  for (const way of [left, right]) {
    for (let i = 60; i < 400; i += 20) {
      const [a, b] = [way[i], way[i + 1]];
      // The updraught carries it a little: the nose is within a quarter turn of the way.
      assert.ok((b.x - a.x) * Math.cos(a.heading) + (b.y - a.y) * Math.sin(a.heading) > 0, `at ${i}`);
    }
  }
});

test('it glides: it climbs, and comes down again', () => {
  const heights = wayOut({ x: 1200, y: 760 }, W, H).map(p => p.y);
  const top = heights.indexOf(Math.min(...heights.slice(0, heights.length)));
  assert.ok(heights[top] < 700, 'it climbs');
  const turns = heights.filter((y, i) => i > 1 && (y - heights[i - 1]) * (heights[i - 1] - heights[i - 2]) < 0).length;
  assert.ok(turns >= 1, 'it changes its mind about up and down');
});

test('it comes home in one curve, from the speed it had to where it is caught', () => {
  const from = { x: 500, y: 300 };
  const velocity = { x: -420, y: -60 };
  const to = { x: 1100, y: 780 };
  const start = wayHome(from, velocity, to, 0);
  assert.ok(Math.hypot(start.x - from.x, start.y - from.y) < 1e-6);
  assert.ok(Math.abs(start.vx - velocity.x) < 40 && Math.abs(start.vy - velocity.y) < 40);
  const end = wayHome(from, velocity, to, 1);
  assert.ok(Math.hypot(end.x - to.x, end.y - to.y) < 1e-6);
  let before = start;
  for (let part = 0.02; part <= 1; part += 0.02) {
    const at = wayHome(from, velocity, to, part);
    assert.ok(Math.hypot(at.x - before.x, at.y - before.y) < 60, `a jump at ${part}`);
    before = at;
  }
});
