/**
 * The welcome's greeting and the tour's stops (`features/welcome/tour.ts`). Run with Node 22.6+:
 *   node --experimental-strip-types --test app/tests/welcome.test.ts
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { VIEW_TABS } from '../src/lib/viewTabs.ts';
import { ABOVE_BOX_PX, BELOW_PX, cardPlace, EDGE_PX, greet, greetingAt, stopAt, TOUR_STOPS } from '../src/features/welcome/tour.ts';

test('the tour opens each view once, and ends in Ask', () => {
  const views = TOUR_STOPS.map(s => s.view);
  assert.equal(new Set(views).size, views.length);
  assert.ok(views.every(v => VIEW_TABS.includes(v)));
  // Down the sidebar, then Ask.
  assert.deepEqual(views, [...VIEW_TABS.filter(v => v !== 'ask' && views.includes(v)), 'ask']);
  for (const stop of TOUR_STOPS) assert.ok(stop.text().length < 80, stop.text());
});

test('the tour follows the user to another stop, and ends when they go elsewhere', () => {
  assert.equal(stopAt('tasks'), 2);
  assert.equal(stopAt('settings'), null);
});

test('the greeting fits the hour', () => {
  assert.deepEqual([4, 5, 11, 12, 16, 17, 23, 0].map(greetingAt), [
    'Good evening', 'Good morning', 'Good morning', 'Good afternoon', 'Good afternoon', 'Good evening', 'Good evening', 'Good evening',
  ]);
});

test('a name is greeted when it is known', () => {
  assert.equal(greet('Good morning', 'Asha'), 'Good morning, Asha');
  assert.equal(greet('Good morning', '  '), 'Good morning');
});

test('the card is low in the middle of the page, above the box to write in, and never leaves the window', () => {
  const page = { left: 248, width: 1000 };
  const card = { width: 300, height: 140 };
  assert.deepEqual(cardPlace(page, card, 800, null), { x: 598, y: 800 - BELOW_PX - 140 });
  assert.deepEqual(cardPlace(page, card, 800, 640), { x: 598, y: 640 - ABOVE_BOX_PX - 140 });
  assert.deepEqual(cardPlace({ left: 60, width: 280 }, card, 180, null), { x: 60 + EDGE_PX, y: EDGE_PX });
});
