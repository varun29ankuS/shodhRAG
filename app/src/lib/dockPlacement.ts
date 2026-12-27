/**
 * Where the floating chat sits in the page: one of three corners of the view, whichever
 * covers the least of what is there. In one view it stays in its corner unless another is
 * clearly better; another view starts from the usual corner again.
 *
 * Pure module (no React, no DOM): `app/tests/dockPlacement.test.ts`. What is under each
 * corner is read by `components/shell/dockSurvey`.
 */

export interface Box {
  x: number;
  y: number;
  w: number;
  h: number;
}

export interface Point {
  x: number;
  y: number;
}

/** The corners, the usual one first. `top-end` is under the page's toolbar. */
export const ANCHORS = ['bottom-end', 'bottom-start', 'top-end'] as const;
export type Anchor = (typeof ANCHORS)[number];
export const HOME: Anchor = 'bottom-end';

/** Space kept to the view's edges. */
export const EDGE = 16;
/** The closed button's height. */
export const BUTTON_HEIGHT = 40;
/** Shodh standing, its feet in the middle of the lower edge (the walk draws it this large). */
export const BODY = { w: 60, h: 42 };
/**
 * Height kept clear at the top of the view. Every view but Ask has its primary actions
 * there (Library's "Add folder" header, the Tasks layout switch and list toolbar, the
 * Activity and Settings headers) and none has a bottom action bar, so they stay uncovered.
 */
export const TOOLBAR_RESERVE = 112;
/** Kept clear round a control. */
export const CLEAR = 8;
/** How far down the view `top-end` may go to be clear of the page's own toolbars. */
export const TOP_LIMIT = 260;
/** Closer than this to the pointer, it does not move. */
export const NEAR = 72;

/** The open chat's size in `area`: `width` by `height` where there is room. */
export function panelSize(area: Box, width: number, height: number): { w: number; h: number } {
  return {
    w: Math.max(0, Math.min(width, area.w - EDGE * 2)),
    h: Math.max(BUTTON_HEIGHT, Math.min(height, area.h - TOOLBAR_RESERVE - EDGE)),
  };
}

/** The box of `size` at `anchor` of `area`; `top` is how far down it `top-end` is. */
export function boxAt(anchor: Anchor, size: { w: number; h: number }, area: Box, rtl = false, top = TOOLBAR_RESERVE): Box {
  const atRight = (anchor !== 'bottom-start') !== rtl;
  return {
    x: atRight ? area.x + area.w - EDGE - size.w : area.x + EDGE,
    y: anchor === 'top-end' ? area.y + Math.max(TOOLBAR_RESERVE, Math.min(top, area.h - EDGE - size.h)) : area.y + area.h - EDGE - size.h,
    w: size.w,
    h: size.h,
  };
}

/**
 * How far down the view `top-end` goes: below whatever `inTheWay` finds at a box there (a second
 * toolbar, a control), or where it was if it cannot get clear before `TOP_LIMIT`.
 */
export function clearTop(size: { w: number; h: number }, area: Box, rtl: boolean, inTheWay: (box: Box) => readonly Box[]): number {
  let top = TOOLBAR_RESERVE;
  while (top <= Math.min(TOP_LIMIT, area.h - EDGE - size.h)) {
    const box = boxAt('top-end', size, area, rtl, top);
    const found = inTheWay(box);
    if (found.length === 0) return top;
    // Always further down, so it ends.
    top = Math.max(top + 1, ...found.map(b => Math.ceil(b.y + b.h - area.y) + CLEAR));
  }
  return TOOLBAR_RESERVE;
}

/** `box` with `space` more on every side. */
export function grown(box: Box, space: number): Box {
  return { x: box.x - space, y: box.y - space, w: box.w + space * 2, h: box.h + space * 2 };
}

/** From `point` to the nearest edge of `box`; 0 inside it. */
export function distance(point: Point, box: Box): number {
  return Math.hypot(
    Math.max(box.x - point.x, 0, point.x - box.x - box.w),
    Math.max(box.y - point.y, 0, point.y - box.y - box.h),
  );
}

/**
 * How near a box comes to `point` on its way from `a` to `b`. Both sides are on the same
 * spring, so it goes in a straight line: a page's diagonal passes few of the points between
 * its corners. The distance has one lowest stretch along the way, found by thirds.
 */
export function passes(point: Point, a: Box, b: Box): number {
  const at = (t: number) => distance(point, {
    x: a.x + (b.x - a.x) * t,
    y: a.y + (b.y - a.y) * t,
    w: a.w + (b.w - a.w) * t,
    h: a.h + (b.h - a.h) * t,
  });
  let [from, to] = [0, 1];
  for (let i = 0; i < 30; i += 1) {
    const third = (to - from) / 3;
    if (at(from + third) <= at(to - third)) to -= third;
    else from += third;
  }
  return Math.min(at(0), at((from + to) / 2), at(1));
}

export function overlaps(a: Box, b: Box): boolean {
  return a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h;
}

export interface Place {
  anchor: Anchor;
  /** How much of the page it covers there: 0 (nothing) to 2 (text of controls everywhere). */
  cost: number;
  /** It covers a control there, or is right against one, however little. */
  touches: boolean;
  /** The pointer or the focused control is there. */
  blocked: boolean;
}

/** What a corner that is not the usual one has to make up for. */
const UNUSUAL: Record<Anchor, number> = { 'bottom-end': 0, 'bottom-start': 0.1, 'top-end': 0.2 };
/** What touching a control counts for: more than being unusual and being moved for together. */
const TOUCHING = 0.6;
/** How much less it must cover to be worth moving for. */
const CLEARLY_BETTER = 0.25;

/** The corner to be in, from `current` and what each covers. */
export function choosePlace(current: Anchor, places: readonly Place[]): Anchor {
  const score = (place: Place) => place.cost + (place.touches ? TOUCHING : 0) + UNUSUAL[place.anchor];
  let best: Place | null = null;
  for (const place of places) {
    if (!place.blocked && (best === null || score(place) < score(best))) best = place;
  }
  if (best === null) return current;
  const here = places.find(place => place.anchor === current);
  if (here && !here.blocked && score(best) > score(here) - CLEARLY_BETTER) return current;
  return best.anchor;
}
