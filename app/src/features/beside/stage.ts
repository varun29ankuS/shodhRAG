/**
 * Puts Shodh and its bubble on the page: finds what it speaks of, has it walk there, opens the
 * bubble once it stands, keeps both at the item while the page moves, and takes them home. It
 * writes to the elements itself, as `AskMotion` does: an answer being written draws the bubble
 * again many times a second, and none of that may touch a move.
 *
 * At rest it listens to nothing but its corner. The page is watched only while it is out.
 */
import type { AskHome, HomeChange } from '../../components/shell/askHome';
import { overlaps } from '../../lib/dockPlacement';
import type { Box, Point } from '../../lib/dockPlacement';
import { REVEAL_WAIT_MS } from '../../lib/agentHighlight';
import type { Manner, Mood, Walker } from '../../lib/walk/walker';
import { onMoved } from './moved';
import { BODY, MARGIN, bodyAt, placeAtHome, placeBubble } from './place';
import type { Placement, Size } from './place';

/** Where it stands: at the item, at its page's entry in the sidebar, or in its corner. */
export type Standing = 'item' | 'entry' | 'home';

export interface StageParts {
  frame: HTMLElement;
  canvas: HTMLCanvasElement;
  bubble: HTMLElement;
  home: AskHome;
  create: (frame: HTMLElement, canvas: HTMLCanvasElement, at: Point) => Walker;
  /** How it goes now: walking, or not (the setting, the battery, a computer too slow for it). */
  manner: () => Manner;
  /** It stands there, and its bubble may open. */
  arrived: (turn: number, standing: Standing) => void;
  /** What it was about left the page, or left no room. */
  lost: (turn: number) => void;
  /** Its corner went: the chat opened, or was closed. */
  gone: () => void;
  /** The bubble has gone: what was in it may go. */
  closed: () => void;
  /** The time between the frames of the walk that just ended, in ms. */
  walked: (gaps: readonly number[]) => void;
}

interface Found {
  element: HTMLElement;
  box: Box;
  entry: boolean;
}

/** What it is out for: an item of the page, or the user's own call. */
interface Errand {
  turn: number;
  keys: readonly string[];
  found: Found | null;
  place: Placement;
  /** Said from the corner, and moves with it. */
  corner: boolean;
}

const VIEW_KEY = 'view:';
const ITEM_MARK = 'data-beside-item';
const CONTROLS = 'button, a[href], input, select, textarea, label, [role="button"], [role="switch"], [role="checkbox"]';
/** A control wider than this is a row or a card: standing on its empty end covers nothing. */
const WIDEST_CONTROL = 260;
/** An item is in sight with this much of it. */
const SEEN = 18;
/** The bubble goes first, then Shodh. */
const LEAVE_MS = 130;
const CLOSE_MS = 160;
/** The answer is as high as this at most, and lower where that has no room clear of the item. */
const TALKS = [240, 160, 100];
/** What comes with the answer: the space around it, and its first lines growing the bubble. */
const AROUND_TALK = 50;
const TALK_ROOM = TALKS[0] + AROUND_TALK;

function boxOf(element: Element): Box {
  const r = element.getBoundingClientRect();
  return { x: r.left, y: r.top, w: r.width, h: r.height };
}

function meet(a: Box, b: Box): Box {
  const [x, y] = [Math.max(a.x, b.x), Math.max(a.y, b.y)];
  return { x, y, w: Math.min(a.x + a.w, b.x + b.w) - x, h: Math.min(a.y + a.h, b.y + b.h) - y };
}

const windowBox = (): Box => ({ x: 0, y: 0, w: window.innerWidth, h: window.innerHeight });

/** The part of `element` that can be seen: not what a list or the window has scrolled away. */
function seenOf(element: HTMLElement): Box | null {
  if (!element.checkVisibility()) return null;
  const whole = boxOf(element);
  let seen = meet(whole, windowBox());
  for (let box = element.parentElement; box && box !== document.body; box = box.parentElement) {
    const { overflowX, overflowY } = getComputedStyle(box);
    if (overflowX !== 'visible' || overflowY !== 'visible') seen = meet(seen, boxOf(box));
  }
  return seen.w >= Math.min(SEEN, whole.w) && seen.h >= Math.min(SEEN, whole.h) && seen.w > 0 && seen.h > 0 ? seen : null;
}

/** The first of `keys` that is drawn and in sight. */
function find(keys: readonly string[]): Found | null {
  const drawn = new Map<string, HTMLElement[]>();
  for (const element of document.querySelectorAll<HTMLElement>('[data-agent-item]')) {
    const key = element.dataset.agentItem ?? '';
    drawn.set(key, [...(drawn.get(key) ?? []), element]);
  }
  for (const key of keys) {
    for (const element of drawn.get(key) ?? []) {
      const box = seenOf(element);
      if (box) return { element, box, entry: key.startsWith(VIEW_KEY) };
    }
  }
  return null;
}

export class Stage {
  private readonly parts: StageParts;
  private readonly rtl = getComputedStyle(document.documentElement).direction === 'rtl';
  private readonly calm = window.matchMedia('(prefers-reduced-motion: reduce)');
  private walker: Walker | null = null;
  private errand: Errand | null = null;
  private open = false;
  /** It is not at home, nor on its way there. */
  private out = false;
  private pointer: Point | null = null;
  private lastInput: 'pointer' | 'keyboard' = 'pointer';
  private readonly unhome: () => void;
  private readonly sizes: ResizeObserver;
  private readonly arrivals = new MutationObserver(() => this.look());
  private watching = false;
  /** Stops watching where the item is. */
  private unfollow: (() => void) | null = null;
  private lookId: number | null = null;
  private leaving: number | null = null;
  private closing: number | null = null;
  private waiting: { stop: () => void } | null = null;
  private gaps: number[] | null = null;

  constructor(parts: StageParts) {
    this.parts = parts;
    this.unhome = parts.home.subscribe(why => this.onHome(why));
    this.sizes = new ResizeObserver(() => this.fit());
    window.addEventListener('pointermove', this.onPointer, { passive: true, capture: true });
    window.addEventListener('pointerdown', this.onPointer, { passive: true, capture: true });
    window.addEventListener('keydown', this.onKey, { passive: true, capture: true });
    if (parts.home.spot) this.onHome('shown');
  }

  dispose(): void {
    this.unwatch();
    this.stopWaiting();
    this.sizes.disconnect();
    this.unhome();
    window.removeEventListener('pointermove', this.onPointer, { capture: true });
    window.removeEventListener('pointerdown', this.onPointer, { capture: true });
    window.removeEventListener('keydown', this.onKey, { capture: true });
    if (this.leaving !== null) window.clearTimeout(this.leaving);
    if (this.closing !== null) window.clearTimeout(this.closing);
    this.gaps = null;
    this.walker?.dispose();
    this.walker = null;
    this.parts.home.figure(false, false);
  }

  mood(mood: Mood): void {
    this.walker?.mood(mood);
  }

  /** Where the pointer is, if the pointer and not a key was used last. */
  get hand(): Point | null {
    return this.lastInput === 'pointer' ? this.pointer : null;
  }

  /** Goes to the first of `keys` in sight; with `seeks` it waits a little for more than the sidebar's entry. */
  visit(turn: number, keys: readonly string[], seeks: boolean): void {
    this.leave();
    this.errand = null;
    this.out = true;
    this.close();
    const found = find(keys);
    if (seeks && (!found || found.entry)) {
      this.waitFor(keys, late => this.setOut(turn, keys, late));
      return;
    }
    this.setOut(turn, keys, found);
  }

  /** Called: the bubble is at `at` at once, or beside Shodh, which catches up. */
  call(turn: number, at: Point | null): void {
    this.leave();
    const place = this.called(at);
    this.out = true;
    this.errand = { turn, keys: [], found: null, place, corner: at === null };
    this.show();
    this.watch();
    if (at) this.go(place, () => {});
    else this.parts.home.figure(this.walker !== null, false);
  }

  /** It arrived and may speak. */
  speak(): void {
    const { errand } = this;
    if (!errand) return;
    // Its words may take other room than when it set out, or the hand be where they go.
    const { bubble } = errand.place;
    const size = this.size();
    if (size.h !== bubble.h || size.w !== bubble.w || this.kept().some(box => overlaps(box, bubble))) {
      this.settleAt(errand.corner ? this.beside(errand.place.feet, size, this.kept()) : this.placeFor(errand.found) ?? this.asLarge(errand.place));
    }
    this.show();
  }

  /** Words were sent: room for the answer, once, so that it does not move while it is written. */
  makeRoom(): void {
    if (!this.errand || !this.open) return;
    const { found, place: { bubble, side } } = this.errand;
    const grows = (h: number) => (side === 'over' ? bubble.y + bubble.h - h >= MARGIN : bubble.y + h <= window.innerHeight - MARGIN);
    for (const talk of TALKS) {
      const size = this.size(talk + AROUND_TALK);
      const stays = grows(size.h);
      const place = stays ? null : this.placeFor(found, size);
      if (!stays && !place) continue;
      this.parts.bubble.style.setProperty('--talk', `${talk}px`);
      if (place) this.move(place, size);
      return;
    }
    this.parts.bubble.style.removeProperty('--talk');
    this.move(null, this.size(TALK_ROOM));
  }

  /** The bubble closes, and it goes home. */
  home(): void {
    this.unwatch();
    this.stopWaiting();
    this.errand = null;
    const wait = this.open ? LEAVE_MS : 0;
    this.close();
    if (!this.out) return;
    if (this.leaving !== null) window.clearTimeout(this.leaving);
    this.leaving = window.setTimeout(() => {
      this.leaving = null;
      this.walkHome();
    }, wait);
  }

  private walkHome(): void {
    const { home } = this.parts;
    this.out = false;
    if (!this.walker || !home.spot) return;
    if (this.stands(home.spot)) {
      home.figure(true, false);
      return;
    }
    home.figure(true, true);
    this.travel(home.spot, this.parts.manner(), arrived => {
      if (arrived && !this.out) home.figure(true, false);
    });
  }

  private at: Point = { x: 0, y: 0 };

  private stands(spot: Point): boolean {
    return !this.walker?.moving && this.at.x === spot.x && this.at.y === spot.y;
  }

  private onHome(why: HomeChange): void {
    const { home, frame, canvas, create } = this.parts;
    const { spot } = home;
    if (!spot) {
      // The still logo has it now: in the chat's header, or nowhere.
      frame.style.visibility = 'hidden';
      this.stopWaiting();
      this.unwatch();
      const { out } = this;
      this.out = false;
      this.errand = null;
      this.close();
      home.figure(this.walker !== null, false);
      if (out) this.parts.gone();
      return;
    }
    if (!this.walker) {
      this.walker = create(frame, canvas, spot);
      this.at = spot;
    }
    if (why === 'shown') {
      // Called while the chat was still closing: it is already beside its bubble.
      const place = this.out ? this.errand?.place : undefined;
      this.travel(place?.feet ?? spot, 'appear', () => {});
      frame.style.visibility = '';
      home.figure(true, place !== undefined && !this.errand?.corner);
      return;
    }
    if (this.out) {
      if (this.errand?.corner) this.look();
      return;
    }
    if (why === 'page') {
      this.at = spot;
      this.walker.keep(spot);
    } else this.walkHome();
  }

  /** All its ways go through here, so that each is timed. */
  private travel(to: Point, manner: Manner, done: (arrived: boolean) => void): void {
    const { walker } = this;
    if (!walker) {
      done(false);
      return;
    }
    const jumps = manner === 'appear' && !this.calm.matches && (Math.abs(this.at.x - to.x) > 1 || Math.abs(this.at.y - to.y) > 1);
    this.at = to;
    walker.go(to, manner, arrived => {
      if (arrived) this.timed();
      done(arrived);
    });
    if (jumps && this.parts.frame.style.visibility !== 'hidden') this.parts.frame.animate([{ opacity: 0 }, { opacity: 1 }], { duration: 160, easing: 'ease-out' });
    if (walker.moving) this.time();
  }

  /** Notes the time between frames for as long as it walks. */
  private time(): void {
    if (this.gaps) return;
    const gaps: number[] = [];
    this.gaps = gaps;
    let last: number | null = null;
    const next = (now: number) => {
      if (this.gaps !== gaps) return;
      if (last !== null) gaps.push(now - last);
      last = now;
      requestAnimationFrame(next);
    };
    requestAnimationFrame(next);
  }

  private timed(): void {
    const { gaps } = this;
    this.gaps = null;
    if (gaps && gaps.length > 0) this.parts.walked(gaps);
  }

  private setOut(turn: number, keys: readonly string[], found: Found | null): void {
    const spot = this.parts.home.spot;
    if (!spot || !this.walker) {
      this.parts.lost(turn);
      return;
    }
    const place = found && this.placeFor(found);
    if (place) {
      this.errand = { turn, keys, found, place, corner: false };
      this.go(place, arrived => {
        if (arrived) this.parts.arrived(turn, found.entry ? 'entry' : 'item');
      });
      this.watch();
      return;
    }
    // No place for it at the item: it is said from the corner.
    const corner: Placement = this.beside(spot, this.size(), this.kept());
    this.errand = { turn, keys: [], found: null, place: corner, corner: true };
    this.watch();
    const arrived = () => this.parts.arrived(turn, 'home');
    if (this.stands(spot)) arrived();
    else this.go(corner, there => there && arrived());
  }

  private go(place: Placement, done: (arrived: boolean) => void): void {
    this.parts.home.figure(this.walker !== null, true);
    this.travel(place.feet, this.parts.manner(), done);
  }

  /** The bubble as large as what is in it, and `more` for what will be. */
  private size(more = 0): Size {
    const { bubble } = this.parts;
    return { w: bubble.offsetWidth, h: Math.min(bubble.offsetHeight + more, window.innerHeight - MARGIN * 2) };
  }

  /** The user's hand and the field they are in stay free. */
  private kept(): Box[] {
    const kept: Box[] = [];
    if (this.pointer) kept.push({ x: this.pointer.x - 12, y: this.pointer.y - 12, w: 24, h: 24 });
    const active = document.activeElement;
    if (active instanceof HTMLElement && active !== document.body && active.id !== 'main-content' && !this.parts.bubble.contains(active)) kept.push(boxOf(active));
    return kept;
  }

  private placeFor(found: Found | null, size = this.size()): Placement | null {
    if (!found) return null;
    const page = document.getElementById('main-content');
    const area = found.entry || !page ? windowBox() : meet(boxOf(page), windowBox());
    return placeBubble(found.box, size, area, this.rtl, this.kept(), this.controlsAt(found.box, found.entry || !page ? document : page));
  }

  /** The buttons, fields and links around `box`. */
  private controlsAt(box: Box, page: ParentNode): Box[] {
    const near = { x: box.x - 90, y: box.y - 70, w: box.w + 180, h: box.h + 140 };
    const controls: Box[] = [];
    for (const control of page.querySelectorAll<HTMLElement>(CONTROLS)) {
      const at = boxOf(control);
      if (at.w === 0 || at.w > WIDEST_CONTROL || !overlaps(at, near) || this.parts.bubble.contains(control)) continue;
      if (control.checkVisibility({ opacityProperty: true, visibilityProperty: true })) controls.push(at);
    }
    return controls;
  }

  /** A bubble of `size` with Shodh at `feet`, clear of `avoid` if it can be; where there is no room for that, as near as the window allows. */
  private beside(feet: Point, size: Size, avoid: readonly Box[] = []): Placement {
    return placeAtHome(feet, size, windowBox(), this.rtl, avoid) ?? placeAtHome(feet, size, windowBox(), this.rtl) ?? { feet, side: 'over', bubble: this.inside({ x: feet.x - size.w / 2, y: feet.y - 60 - size.h, ...size }) };
  }

  private inside(box: Box): Box {
    const room = windowBox();
    return {
      ...box,
      x: Math.max(MARGIN, Math.min(box.x, room.w - MARGIN - box.w)),
      y: Math.max(MARGIN, Math.min(box.y, room.h - MARGIN - box.h)),
    };
  }

  private called(at: Point | null): Placement {
    const feet = this.parts.home.spot ?? this.at;
    if (!at) return this.beside(feet, this.size());
    const item = { x: at.x - 8, y: at.y - 12, w: 16, h: 24 };
    const controls = this.controlsAt(item, document);
    // The bubble is open while it comes: it does not walk behind it if there is another way.
    const inSight = (place: Placement) => !this.walker?.wouldCross(place.feet, this.asLarge(place).bubble);
    const ways = this.parts.manner() === 'walk' ? [inSight, undefined] : [undefined];
    for (const clear of ways) {
      // With room for an answer if there is, so that it stays where it was called.
      for (const more of [TALK_ROOM, 0]) {
        const place = placeBubble(item, this.size(more), windowBox(), this.rtl, [], controls, clear);
        if (place) return this.asLarge(place);
      }
    }
    return this.beside(feet, this.size());
  }

  /** `place`, made for a larger bubble, with the one there is: its near edge stays. */
  private asLarge(place: Placement): Placement {
    const { h } = this.size();
    const { bubble, side } = place;
    return { ...place, bubble: { ...bubble, h, y: side === 'over' ? bubble.y + bubble.h - h : bubble.y } };
  }

  private settleAt(place: Placement): void {
    if (!this.errand) return;
    const { feet } = this.errand.place;
    this.errand.place = place;
    if (feet.x !== place.feet.x || feet.y !== place.feet.y) this.go(place, () => {});
  }

  private show(): void {
    if (!this.errand) return;
    const { bubble } = this.parts;
    if (this.closing !== null) window.clearTimeout(this.closing);
    this.closing = null;
    this.open = true;
    this.paint();
    bubble.dataset.shown = 'open';
    this.errand.found?.element.setAttribute(ITEM_MARK, '');
    this.sizes.observe(bubble);
  }

  private close(): void {
    this.unmark();
    this.sizes.disconnect();
    if (!this.open) return;
    this.open = false;
    const { bubble } = this.parts;
    bubble.dataset.shown = 'closing';
    delete bubble.dataset.moves;
    this.closing = window.setTimeout(() => {
      this.closing = null;
      delete bubble.dataset.shown;
      this.parts.closed();
    }, this.calm.matches ? 0 : CLOSE_MS);
  }

  /** Whatever it was doing, it does something else now. */
  private leave(): void {
    if (this.leaving !== null) window.clearTimeout(this.leaving);
    this.leaving = null;
    this.stopWaiting();
    this.unwatch();
    this.unmark();
  }

  private unmark(): void {
    for (const element of document.querySelectorAll(`[${ITEM_MARK}]`)) element.removeAttribute(ITEM_MARK);
  }

  private paint(): void {
    if (!this.errand) return;
    const { bubble: element } = this.parts;
    const { bubble, side, feet } = this.errand.place;
    const [x, y] = [Math.round(bubble.x), Math.round(side === 'over' ? bubble.y + bubble.h : bubble.y)];
    element.style.transform = side === 'over' ? `translate(${x}px, ${y}px) translateY(-100%)` : `translate(${x}px, ${y}px)`;
    element.style.setProperty('--from-x', `${Math.max(12, Math.min(bubble.w - 12, feet.x - bubble.x))}px`);
    element.style.setProperty('--from-y', side === 'under' ? '0%' : side === 'over' ? '100%' : `${Math.max(12, Math.min(bubble.h - 12, feet.y - 20 - bubble.y))}px`);
  }

  /** What is in the bubble became longer or shorter. */
  private fit(): void {
    if (!this.errand || !this.open) return;
    const size = this.size();
    const { bubble, side } = this.errand.place;
    if (size.h === bubble.h && size.w === bubble.w) return;
    const y = side === 'over' ? bubble.y + bubble.h - size.h : bubble.y;
    if (y >= MARGIN && y + size.h <= window.innerHeight - MARGIN) this.errand.place = { ...this.errand.place, bubble: { ...bubble, ...size, y } };
    else this.move(this.placeFor(this.errand.found, size), size);
  }

  /** The open bubble goes to `place`; without one it is whole and clear of Shodh, if not of the item. */
  private move(place: Placement | null, size: Size): void {
    if (!this.errand) return;
    this.parts.bubble.dataset.moves = '';
    const { feet } = this.errand.place;
    const inside = {
      x: Math.max(MARGIN + BODY.w / 2, Math.min(feet.x, window.innerWidth - MARGIN - BODY.w / 2)),
      y: Math.max(MARGIN + BODY.h, Math.min(feet.y, window.innerHeight - MARGIN)),
    };
    this.settleAt(this.asLarge(place ?? this.beside(inside, size)));
    this.paint();
  }

  /** Whether Shodh and the bubble are in the window. */
  private whole({ bubble, feet }: Placement): boolean {
    return [bubble, bodyAt(feet)].every(box => box.x >= 0 && box.y >= 0 && box.x + box.w <= window.innerWidth && box.y + box.h <= window.innerHeight);
  }

  private watch(): void {
    if (this.watching) return;
    this.watching = true;
    window.addEventListener('scroll', this.look, { passive: true, capture: true });
    window.addEventListener('resize', this.look, { passive: true });
    this.arrivals.observe(document.getElementById('main-content') ?? document.body, { childList: true, subtree: true });
    this.followItem();
  }

  private followItem(): void {
    this.unfollow?.();
    const found = this.errand?.found;
    this.unfollow = found ? onMoved(found.element, () => this.look()) : null;
  }

  private unwatch(): void {
    this.unfollow?.();
    this.unfollow = null;
    if (this.lookId !== null) cancelAnimationFrame(this.lookId);
    this.lookId = null;
    if (!this.watching) return;
    this.watching = false;
    window.removeEventListener('scroll', this.look, { capture: true });
    window.removeEventListener('resize', this.look);
    this.arrivals.disconnect();
  }

  private readonly look = (event?: Event): void => {
    // The answer in the bubble scrolls too.
    if (event?.target instanceof Node && this.parts.bubble.contains(event.target)) return;
    this.lookId ??= requestAnimationFrame(() => {
      this.lookId = null;
      this.follow();
    });
  };

  /** The page moved or was drawn again: it stays at the item, or it lost it. */
  private follow(): void {
    const { errand } = this;
    if (!errand) return;
    if (!errand.found) {
      // Called to a spot of the window, or in the corner: it stays there, inside the window.
      const { spot } = this.parts.home;
      if (errand.corner && spot) {
        errand.place = this.beside(spot, this.size());
        this.at = spot;
        this.walker?.keep(spot);
        if (this.open) this.paint();
      } else if (!this.whole(errand.place)) this.move(null, this.size());
      return;
    }
    const now = find(errand.keys);
    // The item gone, its page's entry is left: that is another place, not this one moved.
    if (!now || now.entry !== errand.found.entry) {
      this.letGo(errand);
      return;
    }
    const before = errand.found;
    if (now.element !== before.element) {
      this.unmark();
      if (this.open) now.element.setAttribute(ITEM_MARK, '');
    }
    errand.found = now;
    if (now.element !== before.element) this.followItem();
    const [dx, dy] = [now.box.x - before.box.x, now.box.y - before.box.y];
    const grew = Math.abs(now.box.w - before.box.w) > 1 || Math.abs(now.box.h - before.box.h) > 1;
    if (dx === 0 && dy === 0 && !grew) return;
    const { place } = errand;
    const moved = { ...place, feet: { x: place.feet.x + dx, y: place.feet.y + dy }, bubble: { ...place.bubble, x: place.bubble.x + dx, y: place.bubble.y + dy } };
    delete this.parts.bubble.dataset.moves;
    if (this.whole(moved) && !grew) {
      errand.place = moved;
      this.at = moved.feet;
      this.walker?.keep(moved.feet);
    } else {
      const next = this.placeFor(now);
      if (!next) {
        this.letGo(errand);
        return;
      }
      errand.place = next;
      this.at = next.feet;
      this.walker?.keep(next.feet);
    }
    if (this.open) this.paint();
  }

  /** The item went: it goes home, or, if the user has the bubble, stays where it is. */
  private letGo(errand: Errand): void {
    errand.found = null;
    this.followItem();
    this.unmark();
    this.parts.lost(errand.turn);
  }

  /** Waits for one of `keys` to be drawn, but not for long; then with what there is. */
  private waitFor(keys: readonly string[], then: (found: Found | null) => void): void {
    let id: number | null = null;
    const over = (found: Found | null) => {
      this.stopWaiting();
      then(found);
    };
    const look = () => {
      id ??= requestAnimationFrame(() => {
        id = null;
        const found = find(keys);
        if (found && !found.entry) over(found);
      });
    };
    const drawn = new MutationObserver(look);
    drawn.observe(document.body, { childList: true, subtree: true });
    // The page scrolls to it by itself, after it was drawn.
    window.addEventListener('scroll', look, { passive: true, capture: true });
    const timer = window.setTimeout(() => over(find(keys)), REVEAL_WAIT_MS);
    this.waiting = {
      stop: () => {
        if (id !== null) cancelAnimationFrame(id);
        window.clearTimeout(timer);
        drawn.disconnect();
        window.removeEventListener('scroll', look, { capture: true });
      },
    };
  }

  private stopWaiting(): void {
    this.waiting?.stop();
    this.waiting = null;
  }

  private readonly onPointer = (event: PointerEvent): void => {
    this.lastInput = 'pointer';
    this.pointer = { x: event.clientX, y: event.clientY };
  };

  private readonly onKey = (event: KeyboardEvent): void => {
    // Holding Ctrl for the shortcut is not yet a use of the keyboard: the hand may be on the mouse.
    if (event.ctrlKey || event.metaKey || event.key === 'Control' || event.key === 'Meta') return;
    this.lastInput = 'keyboard';
  };
}
