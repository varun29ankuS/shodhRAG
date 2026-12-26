/**
 * Where the floating chat sits. Run with Node 22.6+:
 *   node --experimental-strip-types --test app/tests/dockPlacement.test.ts
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { ANCHORS, BUTTON_HEIGHT, CLEAR, EDGE, HOME, NEAR, TOOLBAR_RESERVE, TOP_LIMIT, boxAt, choosePlace, clearTop, distance, grown, overlaps, panelSize, passes } from '../src/lib/dockPlacement.ts';
import type { Anchor, Box } from '../src/lib/dockPlacement.ts';

const AREA = { x: 220, y: 40, w: 1000, h: 760 };
const places = (costs: Partial<Record<Anchor, number>>, blocked: readonly Anchor[] = [], touching: readonly Anchor[] = []) =>
  ANCHORS.map(anchor => ({ anchor, cost: costs[anchor] ?? 0, touches: touching.includes(anchor), blocked: blocked.includes(anchor) }));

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

test('a place that touches a control loses to an empty one, wherever it is now', () => {
  for (const current of ANCHORS) {
    for (const empty of ANCHORS) {
      const others = ANCHORS.filter(a => a !== empty);
      assert.equal(choosePlace(current, places({}, [], others)), empty, `${current}, only ${empty} is empty`);
    }
  }
  // Touched everywhere, it covers the least.
  assert.equal(choosePlace(HOME, places({ 'bottom-end': 1, 'bottom-start': 1 }, [], ANCHORS)), 'top-end');
});

test('the top corner goes below a second toolbar of the page', () => {
  // Tasks at 1280 by 860: "Due date" and "Sub-issues", then the row of "New issue", in one bar.
  const area = { x: 248, y: 44, w: 1032, h: 816 };
  const size = { w: 151, h: BUTTON_HEIGHT };
  const things: Box[] = [{ x: 1080, y: 132, w: 84, h: 28 }, { x: 1172, y: 132, w: 96, h: 28 }, { x: 456, y: 124, w: 824, h: 81 }];
  const inTheWay = (box: Box) => things.filter(thing => overlaps(thing, grown(box, CLEAR)));
  assert.ok(inTheWay(boxAt('top-end', size, area)).length > 0, 'the usual height touches them');
  const top = clearTop(size, area, false, inTheWay);
  const box = boxAt('top-end', size, area, false, top);
  assert.deepEqual(inTheWay(box), []);
  assert.equal(box.y, 205 + CLEAR);
  // Nothing in the way, or no end to it: below the view's own toolbar, as ever.
  assert.equal(clearTop(size, area, false, () => []), TOOLBAR_RESERVE);
  assert.equal(clearTop(size, area, false, b => [{ x: 0, y: b.y, w: 2000, h: 36 }]), TOOLBAR_RESERVE);
  assert.ok(top <= TOP_LIMIT);
  // It never leaves the view for it.
  const low = boxAt('top-end', { w: 380, h: 470 }, { ...area, h: 640 }, false, TOP_LIMIT);
  assert.equal(low.y + low.h, area.y + 640 - EDGE);
});

test('it never goes where the pointer or the focus is', () => {
  assert.equal(choosePlace(HOME, places({ 'bottom-end': 1 }, ['bottom-start'])), 'top-end');
  assert.equal(choosePlace(HOME, places({ 'bottom-end': 1 }, ['bottom-start', 'top-end'])), HOME);
  assert.equal(choosePlace(HOME, places({}, [...ANCHORS])), HOME);
});

test('distance and overlap', () => {
  const box = { x: 100, y: 100, w: 50, h: 40 };
  assert.equal(distance({ x: 120, y: 120 }, box), 0);
  assert.equal(distance({ x: 90, y: 120 }, box), 10);
  assert.equal(distance({ x: 153, y: 144 }, box), 5);
  assert.equal(overlaps(box, { x: 149, y: 139, w: 5, h: 5 }), true);
  assert.equal(overlaps(box, { x: 150, y: 100, w: 5, h: 5 }), false);
});

test('only a hand on the way holds a move back, not one beside a diagonal', () => {
  // Tasks at 1280 by 860: from under its toolbar to the empty corner across the page.
  const view = { x: 248, y: 44, w: 1032, h: 816 };
  const size = { w: 154, h: BUTTON_HEIGHT };
  const top = boxAt('top-end', size, view);
  const start = boxAt('bottom-start', size, view);
  assert.ok(passes({ x: 764, y: 244 }, top, start) >= NEAR, 'a pointer well off the line holds it');
  const middle = { x: (top.x + start.x) / 2 + 77, y: (top.y + start.y) / 2 + 20 };
  assert.equal(passes(middle, top, start), 0);
  // Along the bottom edge, and at either end.
  const end = boxAt('bottom-end', size, view);
  assert.equal(passes({ x: 764, y: end.y + 5 }, end, start), 0);
  assert.equal(passes({ x: 764, y: end.y - 50 }, end, start), 50);
  assert.equal(passes({ x: end.x + size.w + 30, y: end.y + 5 }, end, start), 30);
  assert.equal(passes({ x: start.x - 10, y: start.y + 5 }, end, start), 10);
});
