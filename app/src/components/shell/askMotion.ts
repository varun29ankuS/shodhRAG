/**
 * Moves the floating chat (`AskBody`): one box that is the closed button or the open chat,
 * on springs, so a change of mind half way goes on from where it is. It writes to the
 * elements itself: the chat is drawn again for every piece of an answer, and none of that
 * may touch a move. Nothing runs once it is at rest.
 *
 * Its width and height change as it opens. That lays out nothing but the box itself: the
 * box is contained (`.ask-box`), and what is in it has sizes of its own.
 *
 * Closed there is no box to see: Shodh stands at its outer end, its feet on its lower edge,
 * with its words beside it. Once the walk is loaded it draws Shodh there, and it is the walk
 * that goes to another corner (`AskHome`); the still logo is for before that, and for the open
 * chat's header, into which it turns.
 */
import { ANCHORS, BODY, BUTTON_HEIGHT, HOME, NEAR, TOOLBAR_RESERVE, boxAt, choosePlace, clearTop, distance, overlaps, panelSize, passes } from '../../lib/dockPlacement';
import type { Anchor, Box, Point } from '../../lib/dockPlacement';
import { atRest, springStep } from '../../lib/spring';
import type { Sprung } from '../../lib/spring';
import type { AskHome, HomeChange } from './askHome';
import { DockSurvey } from './dockSurvey';

const BUTTON_RADIUS = BUTTON_HEIGHT / 2;
const PANEL_RADIUS = 16;
/**
 * The logo's image is square, and its figure stands in it on `FEET`: `SIDE` is the size at
 * which that figure is as large as the walk's. In the open chat's header the image is
 * `HEADER.side`, that far from the header's start and top.
 */
const LOGO = { SIDE: 78.77, FEET: { x: 36.3, y: 59.3 } };
const HEADER = { side: 28, start: 6, top: 8 };
/** A view is settled once nothing was added to it for this long, or after the longer time. */
const QUIET_MS = 500;
const SETTLED_BY_MS = 3000;

const SIDES = ['x', 'y', 'w', 'h'] as const;
type Side = (typeof SIDES)[number];

export interface AskParts {
  /** Is moved, and is as large as the box. */
  frame: HTMLElement;
  /** The closed button's face, as wide as its words and Shodh. */
  face: HTMLElement;
  /** The still elephant, which both share. */
  logo: HTMLElement;
  /** What the open chat lies on, and the line round it. */
  ground: readonly HTMLElement[];
  /** The open chat, while it is there. */
  panel: () => HTMLElement | null;
  /** The open chat's size, where there is room. */
  full: { w: number; h: number };
  home: AskHome;
  /** The box is at rest: closed (the chat may go), or open. */
  onRest: (open: boolean) => void;
}

function boxOf(element: Element): Box {
  const r = element.getBoundingClientRect();
  return { x: r.left, y: r.top, w: r.width, h: r.height };
}

export class AskMotion {
  private readonly parts: AskParts;
  private readonly page = document.getElementById('main-content');
  private readonly calm = window.matchMedia('(prefers-reduced-motion: reduce)');
  private readonly rtl = getComputedStyle(document.documentElement).direction === 'rtl';
  private open = false;
  private anchor: Anchor = HOME;
  /** How far down the view `top-end` is. */
  private top = TOOLBAR_RESERVE;
  /** Another view shows since it last chose: where the one before had put it is no reason to stay. */
  private fresh = true;
  private at: Record<Side, Sprung> | null = null;
  private goal: Box = { x: 0, y: 0, w: 0, h: 0 };
  private pointer: Point | null = null;
  private pageSize: { w: number; h: number };
  /** The open chat's height as last aimed at. */
  private full = BUTTON_HEIGHT + 1;
  private frameId: number | null = null;
  private last = 0;
  private timer: number | null = null;
  private settledBy = 0;
  /** A better corner was not looked for because the pointer or the focus was here. */
  private due = false;
  private readonly arrivals = new MutationObserver(() => this.quiet());
  private readonly sizes: ResizeObserver;
  /** Why the box is put somewhere: what the walk is told. */
  private why: HomeChange = 'corner';
  private readonly undraw: () => void;

  constructor(parts: AskParts, open: boolean) {
    this.parts = parts;
    this.pageSize = this.area();
    this.aim();
    this.undraw = parts.home.drawnBy(() => this.paint());
    this.place();
    this.sizes = new ResizeObserver(entries => {
      // The first call comes with the first look, not with a change.
      const { w, h } = this.area();
      const changed = w !== this.pageSize.w || h !== this.pageSize.h;
      this.pageSize = { w, h };
      if (changed && entries.some(entry => entry.target === this.page)) {
        // The window or a pane beside the page changed: it keeps its corner exactly.
        this.aim();
        this.why = 'page';
        this.land();
        this.settle();
      } else if (!this.open) {
        this.aim();
        this.go();
      }
    });
    this.sizes.observe(parts.face);
    if (this.page) this.sizes.observe(this.page);
    window.addEventListener('pointermove', this.onPointer, { passive: true });
    window.addEventListener('pointerdown', this.onPointer, { passive: true });
    document.documentElement.addEventListener('pointerleave', this.onPointerGone);
    document.addEventListener('focusin', this.onFocus);
    document.addEventListener('visibilitychange', this.onVisibility);
    this.settle();
    // Shown open, it opens like any other time.
    this.turn(open);
  }

  dispose(): void {
    if (this.frameId !== null) cancelAnimationFrame(this.frameId);
    if (this.timer !== null) window.clearTimeout(this.timer);
    this.arrivals.disconnect();
    this.sizes.disconnect();
    window.removeEventListener('pointermove', this.onPointer);
    window.removeEventListener('pointerdown', this.onPointer);
    document.documentElement.removeEventListener('pointerleave', this.onPointerGone);
    document.removeEventListener('focusin', this.onFocus);
    document.removeEventListener('visibilitychange', this.onVisibility);
    this.undraw();
    this.parts.home.at(null, 'gone');
  }

  /** Opens or closes, from wherever it is now. */
  turn(open: boolean): void {
    if (open === this.open) return;
    this.open = open;
    // Under the pointer it opens where it is. Opened by a key or by the assistant, it may
    // choose. Closing, it stays in its corner: the pointer has just been there.
    if (open && !this.held()) this.take(this.best());
    // Closed, a better corner is looked for once the pointer and the focus have left it.
    if (!open) this.due = true;
    if (open) this.parts.home.at(null, 'gone');
    this.aim();
    this.go();
  }

  /** Another view shows: once it is all there, its best corner may be another. */
  arrive(): void {
    this.fresh = true;
    this.settle();
  }

  /** Looks again once nothing more is added to the view. */
  private settle(): void {
    this.settledBy = performance.now() + SETTLED_BY_MS;
    if (this.page) this.arrivals.observe(this.page, { childList: true, subtree: true });
    this.quiet();
  }

  private quiet(): void {
    if (this.timer !== null) window.clearTimeout(this.timer);
    this.timer = window.setTimeout(() => {
      this.timer = null;
      this.arrivals.disconnect();
      this.reconsider();
    }, Math.max(0, Math.min(QUIET_MS, this.settledBy - performance.now())));
  }

  /** The closed button goes to a clearly better corner, never from under a hand. */
  private reconsider(): void {
    this.due = false;
    if (this.open) return;
    if (this.held() || this.frameId !== null || document.hidden) {
      this.due = true;
      return;
    }
    const next = this.best();
    if (next.anchor === this.anchor && (next.anchor !== 'top-end' || next.top === this.top)) {
      this.fresh = false;
      // As wide as its words again, if they became shorter under the pointer.
      this.aim();
      this.go();
      return;
    }
    if (this.pointer && passes(this.pointer, this.goal, this.boxOn(next.anchor, next.top)) < NEAR) {
      this.due = true;
      return;
    }
    this.take(next);
    this.aim();
    this.go();
  }

  private held(): boolean {
    return this.parts.frame.contains(document.activeElement) || (this.pointer !== null && distance(this.pointer, this.now()) < NEAR);
  }

  private take({ anchor, top }: { anchor: Anchor; top: number }): void {
    this.anchor = anchor;
    this.top = top;
    this.fresh = false;
  }

  private best(): { anchor: Anchor; top: number } {
    if (!this.page) return { anchor: this.anchor, top: this.top };
    const survey = new DockSurvey(this.page);
    const active = document.activeElement;
    const focused = active && active !== this.page && this.page.contains(active) ? boxOf(active) : null;
    const top = clearTop(this.size(), this.area(), this.rtl, box => survey.inTheWay(box));
    const anchor = choosePlace(this.fresh ? HOME : this.anchor, ANCHORS.map(anchor => {
      const box = this.boxOn(anchor, top);
      return {
        anchor,
        cost: survey.cost(box),
        touches: (anchor === 'top-end' ? survey.inTheWay(box) : survey.touched(box)).length > 0,
        blocked: (this.pointer !== null && distance(this.pointer, box) < NEAR) || (focused !== null && overlaps(focused, box)),
      };
    }));
    return { anchor, top };
  }

  private area(): Box {
    return this.page ? boxOf(this.page) : { x: 0, y: 0, w: window.innerWidth, h: window.innerHeight };
  }

  private size(): { w: number; h: number } {
    return this.open
      ? panelSize(this.area(), this.parts.full.w, this.parts.full.h)
      : { w: Math.ceil(this.parts.face.getBoundingClientRect().width), h: BUTTON_HEIGHT };
  }

  private boxOn(anchor: Anchor, top = this.top): Box {
    return boxAt(anchor, this.size(), this.area(), this.rtl, top);
  }

  /** Where it is on screen now. */
  private now(): Box {
    return this.at ? { x: this.at.x.value, y: this.at.y.value, w: this.at.w.value, h: this.at.h.value } : this.goal;
  }

  private aim(): void {
    const area = this.area();
    const full = panelSize(area, this.parts.full.w, this.parts.full.h);
    this.parts.frame.style.setProperty('--ask-width', `${full.w}px`);
    this.parts.frame.style.setProperty('--ask-height', `${full.h}px`);
    this.full = full.h;
    const next = this.boxOn(this.anchor);
    // Shorter words do not pull the button from under the pointer.
    if (!this.open && this.pointer && this.at && this.goal.h === BUTTON_HEIGHT && next.w < this.goal.w && distance(this.pointer, this.now()) === 0) {
      this.due = true;
      return;
    }
    this.goal = next;
  }

  private go(): void {
    // Closed and at rest nothing of the box shows: Shodh walks over by itself.
    const walksOver = !this.open && this.parts.home.walks && this.at?.h.value === BUTTON_HEIGHT;
    if (this.calm.matches || document.hidden || walksOver) {
      this.land();
      return;
    }
    this.parts.frame.dataset.moving = '';
    this.paint();
    if (this.frameId !== null) return;
    this.last = performance.now();
    this.frameId = requestAnimationFrame(this.tick);
  }

  private readonly tick = (time: number): void => {
    this.frameId = null;
    if (!this.at) return;
    const seconds = Math.min(0.04, Math.max(0, time - this.last) / 1000);
    this.last = time;
    let resting = true;
    for (const side of SIDES) {
      this.at[side] = springStep(this.at[side], this.goal[side], seconds);
      if (!atRest(this.at[side], this.goal[side])) resting = false;
    }
    if (resting) {
      this.land();
      return;
    }
    this.paint();
    this.frameId = requestAnimationFrame(this.tick);
  };

  /** On the goal, at rest. */
  private land(): void {
    this.place();
    this.parts.onRest(this.open);
    // A look that came while it was moving.
    this.retry();
  }

  private place(): void {
    if (this.frameId !== null) cancelAnimationFrame(this.frameId);
    this.frameId = null;
    const still = (value: number): Sprung => ({ value, velocity: 0 });
    this.at = { x: still(Math.round(this.goal.x)), y: still(Math.round(this.goal.y)), w: still(this.goal.w), h: still(this.goal.h) };
    this.paint();
    delete this.parts.frame.dataset.moving;
    const why = this.why;
    this.why = 'corner';
    if (this.open) return;
    const { x, y, w, h } = this.now();
    this.parts.home.at({ x: x + this.stands(w), y: y + h }, why);
  }

  /** How far from the closed box's left edge its feet are: Shodh is at the outer end. */
  private stands(width: number): number {
    return (this.anchor !== 'bottom-start') !== this.rtl ? width - BODY.w / 2 : BODY.w / 2;
  }

  private paint(): void {
    const { x, y, w, h } = this.now();
    const { frame, face, logo, ground, home } = this.parts;
    const panel = this.parts.panel();
    const width = Math.max(BUTTON_HEIGHT, w);
    const height = Math.max(BUTTON_HEIGHT - 2, h);
    // 0 closed, 1 open.
    const opened = Math.max(0, Math.min(1, (h - BUTTON_HEIGHT) / Math.max(1, this.full - BUTTON_HEIGHT)));
    frame.style.transform = `translate(${x}px, ${y}px)`;
    frame.style.width = `${width}px`;
    frame.style.height = `${height}px`;
    frame.style.setProperty('--ask-radius', `${BUTTON_RADIUS + (PANEL_RADIUS - BUTTON_RADIUS) * opened}px`);
    frame.dataset.side = this.anchor === 'bottom-start' ? 'start' : 'end';
    // Its feet go from the ground to the header's, and it turns from looking at the page.
    const small = HEADER.side / LOGO.SIDE;
    const scale = 1 + (small - 1) * opened;
    const start = this.rtl ? width - HEADER.start - HEADER.side : HEADER.start;
    const from = { x: this.stands(width), y: BUTTON_HEIGHT };
    const to = { x: start + LOGO.FEET.x * small, y: HEADER.top + LOGO.FEET.y * small };
    const feet = { x: from.x + (to.x - from.x) * opened, y: from.y + (to.y - from.y) * opened };
    const facing = (this.rtl ? 1 : Math.min(1, opened * 4 - 1)) * scale;
    logo.style.transform = `matrix(${facing}, 0, 0, ${scale}, ${feet.x - LOGO.FEET.x * facing}, ${feet.y - LOGO.FEET.y * scale})`;
    const walks = home.walks && !this.open && opened === 0;
    logo.style.visibility = walks ? 'hidden' : '';
    logo.toggleAttribute('data-mail-home', !walks);
    frame.toggleAttribute('data-away', walks && home.away);
    for (const element of ground) element.style.opacity = String(Math.min(1, opened * 8));
    face.style.opacity = String(Math.max(0, 1 - opened * 6));
    if (panel) panel.style.opacity = String(Math.min(1, Math.max(0, opened - 0.1) * 2.5));
  }

  private readonly onPointer = (event: PointerEvent): void => {
    this.pointer = { x: event.clientX, y: event.clientY };
    this.retry();
  };

  private readonly onPointerGone = (): void => {
    this.pointer = null;
    this.retry();
  };

  private readonly onFocus = (): void => this.retry();

  /** What had to wait for the hand to leave is looked at again. */
  private retry(): void {
    if (!this.due || this.timer !== null || this.open || this.held()) return;
    this.due = false;
    this.aim();
    this.go();
    this.settledBy = performance.now() + QUIET_MS;
    this.quiet();
  }

  private readonly onVisibility = (): void => {
    if (document.hidden) {
      if (this.frameId !== null) this.land();
    } else this.retry();
  };
}
