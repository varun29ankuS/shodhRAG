import { test } from 'node:test';
import assert from 'node:assert/strict';
import { DrawPace, MAX_REST_MS, drawAtPace } from '../src/features/ask/drawPace.ts';

/** A screen whose drawings take `cost` ms; frames run every 16 ms, or when it is free. */
function screen(cost: number) {
  let clock = 0;
  let id = 0;
  let queue: (() => void)[] = [];
  const live: { frame: number | null } = { frame: null };
  const pace = new DrawPace();
  const drawnAt: number[] = [];
  let busy = 0;
  const request = (run: () => void) => { queue.push(run); id += 1; return id; };
  const step = () => {
    clock += Math.max(16, busy);
    busy = 0;
    const due = queue;
    queue = [];
    for (const run of due) run();
  };
  return {
    drawnAt,
    /** Text arrives on every frame for `ms`. */
    stream(ms: number) {
      while (clock < ms) {
        if (live.frame === null) drawAtPace(live, pace, () => { drawnAt.push(clock); busy = cost; }, request, () => clock);
        step();
      }
    },
  };
}

test('a short answer is drawn on every frame', () => {
  const s = screen(5);
  s.stream(1000);
  assert.ok(s.drawnAt.length >= 55, `${s.drawnAt.length} drawings`);
});

test('a long answer leaves half the time to the reader, and still arrives several times a second', () => {
  const s = screen(100);
  s.stream(2000);
  assert.ok(s.drawnAt.length * 100 <= 1100, `${s.drawnAt.length} drawings`);
  assert.ok(s.drawnAt.length >= 7, `${s.drawnAt.length} drawings`);
});

test('a frame held back while the window was hidden costs one short rest', () => {
  const pace = new DrawPace();
  pace.drew(0, 60_000);
  assert.equal(pace.due(60_000), false);
  assert.equal(pace.due(60_000 + MAX_REST_MS), true);
});
