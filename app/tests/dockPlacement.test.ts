/**
 * Where the floating chat sits. Run with Node 22.6+:
 *   node --experimental-strip-types --test app/tests/dockPlacement.test.ts
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { ANCHORS, BUTTON_HEIGHT, EDGE, HOME, TOOLBAR_RESERVE, around, boxAt, choosePlace, distance, overlaps, panelSize } from '../src/lib/dockPlacement.ts';
import type { Anchor } from '../src/lib/dockPlacement.ts';

const AREA = { x: 220, y: 40, w: 1000, h: 760 };
const places = (costs: Partial<Record<Anchor, number>>, blocked: readonly Anchor[] = []) =>
  ANCHORS.map(anchor => ({ anchor, cost: costs[anchor] ?? 0, blocked: blocked.includes(anchor) }));

test('every place is inside the view, below its toolbar', () => {
  for (const area of [AREA, { x: 60, y: 40, w: 340, h: 300 }]) {
    for (const size of [{ w: 120, h: BUTTON_HEIGHT }, panelSize(area, 380, 470)]) {
      for (const rtl of [false, true]) {
        for (const anchor of ANCHORS) {
          const box = boxAt(anchor, size, area, rtl);
          assert.ok(box.x >= area.x + EDGE && box.x + box.w <= area.x + area.w - EDGE, `${anchor} ${JSON.stringify(box)}`);
          assert.ok(box.y >= area.y + TOOLBAR_RESERVE && box.y + box.h <= area.y + area.h - EDGE, `${anchor} ${JSON.stringify(box)}`);
        }
      }
    }
  }
});

test('the end is the right, or the left where text runs that way', () => {
  const size = { w: 100, h: BUTTON_HEIGHT };
  assert.equal(boxAt('bottom-end', size, AREA).x, 220 + 1000 - EDGE - 100);
  assert.equal(boxAt('bottom-end', size, AREA, true).x, 220 + EDGE);
  assert.equal(boxAt('bottom-start', size, AREA).x, 220 + EDGE);
});

test('it stays unless another corner is clearly better', () => {
  assert.equal(HOME, 'bottom-end');
  assert.equal(choosePlace(HOME, places({})), HOME);
  assert.equal(choosePlace(HOME, places({ 'bottom-end': 0.3 })), HOME, 'a little covered is not worth a move');
  assert.equal(choosePlace(HOME, places({ 'bottom-end': 1 })), 'bottom-start');
  assert.equal(choosePlace(HOME, places({ 'bottom-end': 1, 'bottom-start': 1 })), 'top-end');
  assert.equal(choosePlace(HOME, places({ 'bottom-end': 1, 'bottom-start': 1, 'top-end': 1 })), HOME);
  // Nor does it go straight back: no place is taken and left by turns.
  assert.equal(choosePlace('bottom-start', places({})), 'bottom-start');
  assert.equal(choosePlace('bottom-start', places({ 'bottom-start': 0.6 })), HOME);
});

test('it never goes where the pointer or the focus is', () => {
  assert.equal(choosePlace(HOME, places({ 'bottom-end': 1 }, ['bottom-start'])), 'top-end');
  assert.equal(choosePlace(HOME, places({ 'bottom-end': 1 }, ['bottom-start', 'top-end'])), HOME);
  assert.equal(choosePlace(HOME, places({}, [...ANCHORS])), HOME);
});

test('distance, the way between two boxes, and overlap', () => {
  const box = { x: 100, y: 100, w: 50, h: 40 };
  assert.equal(distance({ x: 120, y: 120 }, box), 0);
  assert.equal(distance({ x: 90, y: 120 }, box), 10);
  assert.equal(distance({ x: 153, y: 144 }, box), 5);
  assert.deepEqual(around(box, { x: 0, y: 120, w: 10, h: 100 }), { x: 0, y: 100, w: 150, h: 120 });
  assert.equal(overlaps(box, { x: 149, y: 139, w: 5, h: 5 }), true);
  assert.equal(overlaps(box, { x: 150, y: 100, w: 5, h: 5 }), false);
});
