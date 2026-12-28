/**
 * Where Shodh stands at an item, and where its bubble opens: beside the item, or under or
 * over it, and the bubble clear of both. All of it is inside the area and nothing of it is on
 * the item; when that cannot be, there is no place, and it is said from home.
 *
 * Boxes are in window px. Pure: `app/tests/besidePlace.test.ts`.
 */
import { BODY, grown, overlaps } from '../../lib/dockPlacement.ts';
import type { Box, Point } from '../../lib/dockPlacement.ts';

export { BODY };
/** Kept clear to the edges of the area. */
export const MARGIN = 8;
/** Between Shodh, its bubble and the item. */
const GAP = 10;
/** Between two spots tried along a wide item. */
const STEP = 40;

export interface Size {
  w: number;
  h: number;
}

export interface Placement {
  /** The spot under its feet. */
  feet: Point;
  /** As wide as asked for, or as the area allows. */
  bubble: Box;
  /** Where the bubble is, seen from Shodh. */
  side: 'under' | 'over' | 'beside';
}

/** The box Shodh takes standing at `feet`. */
export function bodyAt(feet: Point): Box {
  return { x: feet.x - BODY.w / 2, y: feet.y - BODY.h, w: BODY.w, h: BODY.h };
}

const right = (box: Box) => box.x + box.w;
const bottom = (box: Box) => box.y + box.h;
const clamp = (value: number, least: number, most: number) => Math.max(least, Math.min(value, most));

function union(a: Box, b: Box): Box {
  const [x, y] = [Math.min(a.x, b.x), Math.min(a.y, b.y)];
  return { x, y, w: Math.max(right(a), right(b)) - x, h: Math.max(bottom(a), bottom(b)) - y };
}

function contains(outer: Box, inner: Box): boolean {
  return inner.x >= outer.x && inner.y >= outer.y && right(inner) <= right(outer) && bottom(inner) <= bottom(outer);
}

/** `box` seen in a mirror in the middle of `area`: right-to-left is left-to-right mirrored. */
function mirrored(box: Box, area: Box): Box {
  return { ...box, x: area.x * 2 + area.w - box.x - box.w };
}

/** The spots at `item`, the best first: at its end, under it, over it, at its start. */
function spots(item: Box, room: Box): Point[] {
  const level = clamp(Math.max(bottom(item), item.y + BODY.h), room.y + BODY.h, bottom(room));
  const along = clamp(right(item) - BODY.w / 2, room.x + BODY.w / 2, right(room) - BODY.w / 2);
  return [
    { x: right(item) + GAP + BODY.w / 2, y: level },
    { x: along, y: bottom(item) + GAP + BODY.h },
    { x: along, y: item.y - GAP },
    { x: item.x - GAP - BODY.w / 2, y: level },
  ];
}

/** More spots under and over a wide item, for when controls are at the best ones. */
function furtherSpots(item: Box, room: Box): Point[] {
  const [first, last] = [clamp(item.x, room.x, right(room)) + BODY.w / 2, clamp(right(item), room.x, right(room)) - BODY.w / 2];
  const out: Point[] = [];
  for (let x = last - STEP; x >= first; x -= STEP) out.push({ x, y: bottom(item) + GAP + BODY.h }, { x, y: item.y - GAP });
  return out;
}

/** The places of a bubble of `size` clear of `both`, its end in line with Shodh's. */
function bubbles(size: Size, both: Box, body: Box, room: Box): { bubble: Box; side: Placement['side'] }[] {
  const x = clamp(right(body) - size.w, room.x, right(room) - size.w);
  const y = clamp(body.y, room.y, bottom(room) - size.h);
  return [
    { side: 'under', bubble: { ...size, x, y: bottom(both) + GAP } },
    { side: 'over', bubble: { ...size, x, y: both.y - GAP - size.h } },
    { side: 'beside', bubble: { ...size, x: right(both) + GAP, y } },
    { side: 'beside', bubble: { ...size, x: both.x - GAP - size.w, y } },
  ];
}

function place(feet: readonly Point[], item: Box | null, bubble: Size, room: Box, avoid: Avoid): Placement | null {
  const size = { w: Math.min(bubble.w, room.w), h: bubble.h };
  const free = (box: Box) => contains(room, box) && !(item && overlaps(box, item)) && !avoid.both.some(other => overlaps(box, other));
  let beside: Placement | null = null;
  for (const spot of feet) {
    const body = bodyAt(spot);
    if (!free(body) || avoid.feet.some(other => overlaps(body, other))) continue;
    for (const { side, bubble: box } of bubbles(size, item ? union(item, body) : body, body, room)) {
      if (!free(box) || !avoid.clear({ feet: spot, bubble: box, side })) continue;
      if (side !== 'beside') return { feet: spot, bubble: box, side };
      beside ??= { feet: spot, bubble: box, side };
    }
  }
  return beside;
}

/** What neither may be on, and what only Shodh itself may not stand on. */
interface Avoid {
  both: readonly Box[];
  feet: readonly Box[];
  /** Whether a place will do otherwise. */
  clear: (place: Placement) => boolean;
}

function placed(feet: (item: Box | null, room: Box) => Point[], item: Box | null, bubble: Size, area: Box, rtl: boolean, avoid: Avoid): Placement | null {
  const room = grown(area, -MARGIN);
  if (!rtl) return place(feet(item, room), item, bubble, room, avoid);
  const flip = (box: Box) => mirrored(box, area);
  const flipped = item && flip(item);
  const flipPlace = (at: Placement): Placement => ({ ...at, feet: { x: area.x * 2 + area.w - at.feet.x, y: at.feet.y }, bubble: flip(at.bubble) });
  const found = place(feet(flipped, room), flipped, bubble, room, { both: avoid.both.map(flip), feet: avoid.feet.map(flip), clear: at => avoid.clear(flipPlace(at)) });
  return found && flipPlace(found);
}

/**
 * Where Shodh stands at `item`, and its bubble with it, in `area` (the window, when the item is
 * in the sidebar). `avoid` is what else it may not be on: the pointer, the focused field.
 * `controls` are what Shodh does not stand on if it can stand elsewhere, though its bubble, like any menu, may lie over them.
 *
 * `clear` says no to a place that will not do for another reason: its way there leads behind the bubble.
 *
 * Null when there is no such place, or the item is scrolled out of `area`. An item partly out
 * of it is taken for what is in sight.
 */
export function placeBubble(item: Box, bubble: Size, area: Box, rtl: boolean, avoid: readonly Box[] = [], controls: readonly Box[] = [], clear: Avoid['clear'] = () => true): Placement | null {
  const [x, y] = [Math.max(item.x, area.x), Math.max(item.y, area.y)];
  const seen = { x, y, w: Math.min(right(item), right(area)) - x, h: Math.min(bottom(item), bottom(area)) - y };
  if (seen.w <= 0 || seen.h <= 0) return null;
  const all = { both: avoid, feet: controls, clear };
  return placed((at, room) => spots(at!, room), seen, bubble, area, rtl, all)
    ?? placed((at, room) => furtherSpots(at!, room), seen, bubble, area, rtl, all)
    // Controls everywhere: it stands before one, which can still be pressed, rather than not come.
    ?? placed((at, room) => spots(at!, room), seen, bubble, area, rtl, { both: avoid, feet: [], clear });
}

/** The bubble of Shodh standing at `feet`, about no item: at home, in its corner. Null when there is no room. */
export function placeAtHome(feet: Point, bubble: Size, area: Box, rtl: boolean, avoid: readonly Box[] = []): Placement | null {
  const spot = rtl ? { x: area.x * 2 + area.w - feet.x, y: feet.y } : feet;
  return placed(() => [spot], null, bubble, area, rtl, { both: avoid, feet: [], clear: () => true });
}
