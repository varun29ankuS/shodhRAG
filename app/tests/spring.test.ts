/**
 * The spring that opens and closes the floating chat. Run with Node 22.6+:
 *   node --experimental-strip-types --test app/tests/spring.test.ts
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { atRest, springStep } from '../src/lib/spring.ts';
import type { Sprung } from '../src/lib/spring.ts';

function run(from: Sprung, goal: number, frame: number, seconds: number): Sprung[] {
  const seen = [from];
  for (let t = 0; t < seconds; t += frame) seen.push(springStep(seen[seen.length - 1], goal, frame));
  return seen;
}

test('it settles on its goal within a second, hardly passing it', () => {
  const way = run({ value: 0, velocity: 0 }, 400, 1 / 60, 1);
  assert.ok(atRest(way[way.length - 1], 400));
  const most = Math.max(...way.map(s => s.value));
  assert.ok(most < 400 * 1.04, `${most}`);
  // Most of the way in a quarter of a second.
  assert.ok(way[15].value > 360, `${way[15].value}`);
});

test('a change of mind goes on from where it is, at the speed it has', () => {
  const half = run({ value: 0, velocity: 0 }, 400, 1 / 60, 0.1);
  const at = half[half.length - 1];
  assert.ok(at.velocity > 0 && at.value > 50 && at.value < 350);
  const next = springStep(at, 0, 1 / 60);
  // No jump: it still moves on for a moment, slower, and then comes back.
  assert.ok(next.value > at.value && next.velocity < at.velocity);
  assert.ok(atRest(run(at, 0, 1 / 60, 1).at(-1)!, 0));
});

test('a slow screen gets the same move', () => {
  const smooth = run({ value: 0, velocity: 0 }, 400, 1 / 120, 0.2).at(-1)!;
  const slow = run({ value: 0, velocity: 0 }, 400, 0.04, 0.2 - 0.001).at(-1)!;
  assert.ok(Math.abs(smooth.value - slow.value) < 25, `${smooth.value} and ${slow.value}`);
  assert.ok(atRest(run({ value: 0, velocity: 0 }, 400, 0.04, 1.2).at(-1)!, 400));
});
