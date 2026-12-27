/**
 * Shodh's feet. Run with Node 22.6+:
 *   node --experimental-strip-types --test app/tests/walkGait.test.ts
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { alongWay, pace, sweep } from '../src/lib/walk/path.ts';
import { LEG, bounce, legs, running, stand, standing, stepGait } from '../src/lib/walk/gait.ts';

const RAD = Math.PI / 180;

/** Walks on at `speed`, up at `degrees`; gives the soles as drawn in every frame. */
function soles(degrees: number, speed: number, frames: number, seconds = 1 / 60) {
  const gait = stand();
  const [across, climb] = [Math.cos(degrees * RAD), -Math.sin(degrees * RAD)];
  let [x, y] = [0, 0];
  const taken = Array.from({ length: frames }, () => {
    const way = speed * seconds;
    x += way * across;
    y += way * climb;
    stepGait(gait, { forward: way * across, down: way * climb, speed, across, climb }, seconds);
    const up = bounce(gait);
    return legs(gait, up, 0).map((leg, i) => ({ x: x + leg.lean * LEG, y: y - up + leg.length * LEG, down: gait.feet[i].down }));
  });
  return { gait, taken };
}

test('a foot on the ground stays put, on the flat, 60 degrees up and 50 down, at any pace', () => {
  for (const degrees of [0, 60, -50]) {
    for (const speed of [30, 95, 200, 330]) {
      for (const seconds of [1 / 60, 1 / 144, 0.034]) {
        const { taken } = soles(degrees, speed, 400, seconds);
        let held = 0;
        for (let i = 1; i < taken.length; i += 1) {
          taken[i].forEach((foot, k) => {
            const before = taken[i - 1][k];
            if (!foot.down || !before.down) return;
            // Down in both frames, and not taken up and put down in between.
            held += 1;
            const slip = Math.hypot(foot.x - before.x, foot.y - before.y);
            assert.ok(slip < 0.01, `${degrees} degrees at ${speed}: foot ${k} slips ${slip} in frame ${i}`);
          });
        }
        if (seconds < 0.03) assert.ok(held > 200, `${held} looked at`);
      }
    }
  }
});

test('walking, two feet or more are down; running, they go in pairs with a moment in the air', () => {
  const walk = soles(0, 95, 400);
  assert.equal(running(walk.gait), 0);
  assert.ok(walk.taken.slice(60).every(feet => feet.filter(foot => foot.down).length >= 2));
  const run = soles(0, 330, 400);
  assert.ok(running(run.gait) > 0.9);
  assert.ok(run.taken.slice(60).some(feet => feet.every(foot => !foot.down)));
});

test('nor on a real way, as it sets off, bends and slows down', () => {
  const [from, to] = [{ x: 1200, y: 780 }, { x: 300, y: 160 }];
  const way = sweep(from, to, { width: 1280, height: 860 }, -1);
  const gait = stand();
  let [s, speed, x, y] = [0, 0, from.x, from.y];
  let before = gait.feet.map(() => ({ x: 0, y: 0, down: false }));
  let held = 0;
  while (way.length - s > 0.3) {
    speed = pace(way, s, speed, 1 / 60);
    s = Math.min(way.length, s + speed / 60);
    const at = alongWay(way, s);
    const [forward, down] = [x - at.x, at.y - y];
    const made = Math.hypot(forward, down);
    stepGait(gait, { forward, down, speed, across: forward / made, climb: down / made }, 1 / 60);
    [x, y] = [at.x, at.y];
    const up = bounce(gait);
    const now = legs(gait, up, 0).map((leg, i) => ({ x: x - leg.lean * LEG, y: y - up + leg.length * LEG, down: gait.feet[i].down }));
    now.forEach((foot, i) => {
      if (!foot.down || !before[i].down) return;
      held += 1;
      assert.ok(Math.hypot(foot.x - before[i].x, foot.y - before[i].y) < 0.01, `foot ${i} at ${s}`);
    });
    before = now;
  }
  assert.ok(held > 100);
});

test('no foot jumps: not while it sets off, not while it stops', () => {
  const gait = stand();
  let before = gait.feet.map(foot => ({ ...foot }));
  // At the most steps a second a swing takes five frames: this much of its height in the first of them.
  const quickest = Math.sin(Math.PI / 5) + 0.02;
  const look = (way: number) => {
    gait.feet.forEach((foot, i) => {
      assert.ok(Math.abs(foot.ahead - before[i].ahead) < 6 + way && Math.abs(foot.lifted - before[i].lifted) < quickest, `${foot.ahead}, ${foot.lifted} after ${before[i].ahead}, ${before[i].lifted}`);
      assert.ok(Math.abs(foot.ahead) < LEG, 'never stretched beyond a step');
    });
    before = gait.feet.map(foot => ({ ...foot }));
  };
  for (let speed = 10; speed < 200; speed += 10) {
    stepGait(gait, { forward: speed / 60, down: 0, speed, across: 1, climb: 0 }, 1 / 60);
    look(speed / 60);
  }
  for (let speed = 200; speed > 20; speed -= 6) {
    stepGait(gait, { forward: speed / 60, down: 0, speed, across: 1, climb: 0 }, 1 / 60);
    look(speed / 60);
  }
  let frames = 0;
  for (; !standing(gait) && frames < 100; frames += 1) {
    stepGait(gait, { forward: 0, down: 0, speed: 0, across: 1, climb: 0 }, 1 / 60);
    look(0);
  }
  assert.ok(frames < 60, `it stands after ${frames} frames`);
  assert.equal(bounce(gait), 0);
  assert.deepEqual(legs(gait, 0, 0), [0, 1, 2, 3].map(() => ({ lean: 0, length: 1, aside: 0 })));
});
