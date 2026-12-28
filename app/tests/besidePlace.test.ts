/**
 * Where Shodh and its bubble are at an item. Run with Node 22.6+:
 *   node --experimental-strip-types --test app/tests/besidePlace.test.ts
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { MARGIN, bodyAt, placeAtHome, placeBubble } from '../src/features/beside/place.ts';
import type { Placement } from '../src/features/beside/place.ts';
import { overlaps } from '../src/lib/dockPlacement.ts';
import type { Box } from '../src/lib/dockPlacement.ts';

const BUBBLE = { w: 344, h: 190 };
const WINDOW: Box = { x: 0, y: 0, w: 1280, h: 800 };

function inside(area: Box, box: Box): boolean {
  return box.x >= area.x + MARGIN && box.y >= area.y + MARGIN && box.x + box.w <= area.x + area.w - MARGIN && box.y + box.h <= area.y + area.h - MARGIN;
}

/** In the area, and neither the bubble nor Shodh on the item or on each other. */
function sound(item: Box, area: Box, at: Placement | null, what: string): asserts at is Placement {
  assert.ok(at, `${what}: a place`);
  const body = bodyAt(at.feet);
  assert.ok(inside(area, at.bubble), `${what}: the bubble is in the area, ${JSON.stringify(at)}`);
  assert.ok(inside(area, body), `${what}: Shodh is in the area, ${JSON.stringify(at)}`);
  assert.ok(!overlaps(at.bubble, item), `${what}: the bubble is off the item, ${JSON.stringify(at)}`);
  assert.ok(!overlaps(body, item), `${what}: Shodh is off the item, ${JSON.stringify(at)}`);
  assert.ok(!overlaps(at.bubble, body), `${what}: the bubble is off Shodh, ${JSON.stringify(at)}`);
}

const corners = (area: Box, w: number, h: number): Record<string, Box> => ({
  topLeft: { x: area.x, y: area.y, w, h },
  topRight: { x: area.x + area.w - w, y: area.y, w, h },
  bottomLeft: { x: area.x, y: area.y + area.h - h, w, h },
  bottomRight: { x: area.x + area.w - w, y: area.y + area.h - h, w, h },
});

test('in all four corners, wide and narrow windows, either way of reading, nothing is covered', () => {
  const areas: Box[] = [WINDOW, { x: 248, y: 44, w: 1032, h: 756 }, { x: 64, y: 44, w: 576, h: 556 }, { x: 0, y: 0, w: 360, h: 640 }];
  for (const area of areas) {
    for (const [w, h] of [[180, 36], [40, 40], [area.w, 36], [240, 120]]) {
      for (const [name, item] of Object.entries(corners(area, w, h))) {
        for (const rtl of [false, true]) {
          sound(item, area, placeBubble(item, BUBBLE, area, rtl), `${area.w}x${area.h} ${w}x${h} ${name}${rtl ? ' rtl' : ''}`);
        }
      }
    }
  }
});

test('a place that is given is sound wherever the item is', () => {
  const area: Box = { x: 248, y: 44, w: 700, h: 480 };
  let none = 0;
  for (let x = 200; x < 960; x += 37) {
    for (let y = 0; y < 540; y += 29) {
      for (const [w, h] of [[24, 24], [260, 60], [500, 200], [700, 36]]) {
        const item = { x, y, w, h };
        for (const rtl of [false, true]) {
          const at = placeBubble(item, BUBBLE, area, rtl);
          if (at) sound(item, area, at, JSON.stringify(item));
          else none += 1;
        }
      }
    }
  }
  assert.ok(none > 0, 'some are out of sight or leave no room');
});

test('it stands at the end of the item, the bubble under the two, and over them near the bottom', () => {
  const item = { x: 300, y: 200, w: 200, h: 60 };
  const at = placeBubble(item, BUBBLE, WINDOW, false);
  sound(item, WINDOW, at, 'middle');
  assert.equal(at.side, 'under');
  assert.ok(at.feet.x > 500 && at.feet.y === 260);
  const low = { ...item, y: 700 };
  const over = placeBubble(low, BUBBLE, WINDOW, false);
  sound(low, WINDOW, over, 'low');
  assert.equal(over.side, 'over');
});

test('right to left is the same, mirrored', () => {
  const item = { x: 300, y: 200, w: 200, h: 60 };
  const mirror = { ...item, x: WINDOW.w - 500 };
  const [ltr, rtl] = [placeBubble(item, BUBBLE, WINDOW, false), placeBubble(mirror, BUBBLE, WINDOW, true)];
  assert.ok(ltr && rtl);
  assert.equal(rtl.feet.x, WINDOW.w - ltr.feet.x);
  assert.equal(rtl.bubble.x, WINDOW.w - ltr.bubble.x - ltr.bubble.w);
  assert.deepEqual([rtl.feet.y, rtl.bubble.y, rtl.side], [ltr.feet.y, ltr.bubble.y, ltr.side]);
});

test('in a low window the bubble opens beside the item', () => {
  const area = { x: 0, y: 0, w: 1000, h: 260 };
  const item = { x: 60, y: 110, w: 200, h: 36 };
  const at = placeBubble(item, BUBBLE, area, false);
  sound(item, area, at, 'low window');
  assert.equal(at.side, 'beside');
});

test('a window narrower than the bubble narrows it', () => {
  const area = { x: 0, y: 0, w: 300, h: 700 };
  const item = { x: 20, y: 100, w: 260, h: 36 };
  const at = placeBubble(item, BUBBLE, area, false);
  sound(item, area, at, 'narrow');
  assert.equal(at.bubble.w, 300 - MARGIN * 2);
});

test('no place is said to be none: out of sight, or no room beside a thing that fills the page', () => {
  const area = { x: 248, y: 44, w: 1032, h: 756 };
  assert.equal(placeBubble({ x: 300, y: 900, w: 200, h: 36 }, BUBBLE, area, false), null, 'scrolled away');
  assert.equal(placeBubble({ x: 300, y: 0, w: 200, h: 44 }, BUBBLE, area, false), null, 'just out of sight');
  assert.equal(placeBubble({ x: 300, y: 100, w: 0, h: 0 }, BUBBLE, area, false), null, 'not drawn');
  assert.equal(placeBubble(area, BUBBLE, area, false), null, 'it fills the page');
  // Half scrolled out: the half in sight counts.
  const half = { x: 300, y: 20, w: 200, h: 60 };
  sound(half, area, placeBubble(half, BUBBLE, area, false), 'half');
});

test('it keeps off the pointer when there is another place', () => {
  const item = { x: 300, y: 200, w: 200, h: 60 };
  const first = placeBubble(item, BUBBLE, WINDOW, false);
  assert.ok(first);
  const pointer = { x: first.bubble.x + 100, y: first.bubble.y + 50, w: 16, h: 16 };
  const at = placeBubble(item, BUBBLE, WINDOW, false, [pointer]);
  sound(item, WINDOW, at, 'pointer');
  assert.ok(!overlaps(at.bubble, pointer) && !overlaps(bodyAt(at.feet), pointer));
});

test('at home the bubble opens over it, or under it at the top of the page', () => {
  for (const rtl of [false, true]) {
    const low = placeAtHome({ x: rtl ? 54 : 1226, y: 730 }, BUBBLE, WINDOW, rtl);
    assert.ok(low && inside(WINDOW, low.bubble) && !overlaps(low.bubble, bodyAt(low.feet)));
    assert.equal(low.side, 'over');
    assert.equal(low.feet.x, rtl ? 54 : 1226);
    assert.equal(placeAtHome({ x: 1000, y: 160 }, BUBBLE, WINDOW, rtl)?.side, 'under');
  }
});

test('it does not stand on a control beside its item, and its bubble may lie over one', () => {
  // A wide row under which other rows have a button at each end and in the middle.
  const item = { x: 260, y: 300, w: 900, h: 36 };
  const free = placeBubble(item, BUBBLE, WINDOW, false)!;
  const at = bodyAt(free.feet);
  const button = { x: at.x + 10, y: at.y + 10, w: 28, h: 28 };
  const moved = placeBubble(item, BUBBLE, WINDOW, false, [], [button]);
  sound(item, WINDOW, moved, 'moved');
  assert.ok(!overlaps(bodyAt(moved.feet), button));
  // Under the bubble it changes nothing.
  const under = { x: free.bubble.x + 20, y: free.bubble.y + 20, w: 28, h: 28 };
  assert.deepEqual(placeBubble(item, BUBBLE, WINDOW, false, [], [under]), free);
});

test('it stands on no control while it can stand elsewhere, and before one rather than not come', () => {
  const area = { x: 0, y: 0, w: 1000, h: 800 };
  const item = { x: 0, y: 300, w: 240, h: 36 };
  const size = { w: 344, h: 180 };
  const free = placeBubble(item, size, area, false)!;
  const there = bodyAt(free.feet);
  const other = placeBubble(item, size, area, false, [], [there])!;
  assert.equal(overlaps(bodyAt(other.feet), there), false);
  assert.deepEqual(placeBubble(item, size, area, false, [], [area]), free);
});

test('a place that will not do is passed over for the next, either way of reading, and only then is there none', () => {
  const item = { x: 632, y: 388, w: 16, h: 24 };
  for (const rtl of [false, true]) {
    const first = placeBubble(item, BUBBLE, WINDOW, rtl)!;
    const seen: Placement[] = [];
    const next = placeBubble(item, BUBBLE, WINDOW, rtl, [], [], at => seen.push(at) > 1);
    sound(item, WINDOW, next, 'next');
    // It is asked about the places as they would be used.
    assert.deepEqual(seen[0], first);
    assert.deepEqual(seen[1], next);
    assert.notDeepEqual(next, first);
    assert.equal(placeBubble(item, BUBBLE, WINDOW, rtl, [], [], () => false), null);
  }
});
