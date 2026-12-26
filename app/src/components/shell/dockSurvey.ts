/**
 * What the floating chat would cover at a place: the page is asked what is at a grid of
 * points there, and which controls are against it. Hit testing sees the page as it is drawn (scrolled, clipped, laid over),
 * and costs the same however long the page is.
 */
import { CLEAR, grown, overlaps } from '../../lib/dockPlacement';
import type { Box, Point } from '../../lib/dockPlacement';

const CONTROL = 'button, a[href], input, textarea, select, summary, label, [role="button"], [role="switch"], [role="tab"], [role="link"], [role="slider"]';
const PICTURE = 'svg, img, canvas, video, iframe, input, textarea, select';
/** A strip with controls, no taller than this and at least half as wide as the page, is a toolbar. */
const BAR_HEIGHT = 120;
/** Text this close to a point counts as there. */
const SLACK = 4;

/** The lines of the element's own text, on screen. */
function textLines(element: Element): DOMRect[] {
  const lines: DOMRect[] = [];
  const range = document.createRange();
  for (const node of Array.from(element.childNodes)) {
    if (node.nodeType !== Node.TEXT_NODE || !node.textContent?.trim()) continue;
    range.selectNodeContents(node);
    lines.push(...Array.from(range.getClientRects()));
  }
  return lines;
}

function boxOf(element: Element): Box {
  const r = element.getBoundingClientRect();
  return { x: r.left, y: r.top, w: r.width, h: r.height };
}

/** Reads places in `page`; one for each decision, as it remembers what it measured. */
export class DockSurvey {
  private readonly page: Element;
  private controls: { element: Element; box: Box }[] | null = null;
  private readonly lines = new Map<Element, DOMRect[]>();

  constructor(page: Element) {
    this.page = page;
  }

  /**
   * The controls that `box` covers, or is right against. Their own boxes are compared: a few
   * pixels of a control fall between the points of a grid. What is scrolled away or covered is
   * not there to be touched.
   */
  touched(box: Box): Box[] {
    this.controls ??= Array.from(this.page.querySelectorAll(CONTROL), element => ({ element, box: boxOf(element) }))
      .filter(control => control.box.w > 0 && control.box.h > 0);
    const near = grown(box, CLEAR);
    return this.controls.filter(({ element, box: b }) => {
      if (!overlaps(b, near)) return false;
      const [left, top] = [Math.max(b.x, near.x), Math.max(b.y, near.y)];
      const x = (left + Math.min(b.x + b.w, near.x + near.w)) / 2;
      const y = (top + Math.min(b.y + b.h, near.y + near.h)) / 2;
      return document.elementsFromPoint(x, y).some(e => element.contains(e));
    }).map(control => control.box);
  }

  /** The page's own toolbars under `box`, their empty parts too, and the controls it touches. */
  inTheWay(box: Box): Box[] {
    const wide = boxOf(this.page).w / 2;
    const under = new Set<Element>();
    for (const across of [0.1, 0.5, 0.9]) {
      for (let y = box.y; y <= box.y + box.h; y += 8) {
        for (const e of document.elementsFromPoint(box.x + box.w * across, y)) if (e !== this.page && this.page.contains(e)) under.add(e);
      }
    }
    const bars = Array.from(under)
      .filter(e => e.querySelector(CONTROL) !== null)
      .map(boxOf)
      .filter(b => b.h <= BAR_HEIGHT && b.w >= wide);
    return [...bars, ...this.touched(box)];
  }

  /** 1 for something to read or see, 2 when it is a control's, a little for a control's empty part. */
  private weight({ x, y }: Point): number {
    const element = document.elementsFromPoint(x, y).find(e => e !== this.page && this.page.contains(e));
    if (!element) return 0;
    let lines = this.lines.get(element);
    if (!lines) this.lines.set(element, lines = textLines(element));
    const content = element.closest(PICTURE) !== null
      || lines.some(l => x >= l.left - SLACK && x <= l.right + SLACK && y >= l.top - SLACK && y <= l.bottom + SLACK);
    const control = element.closest(CONTROL) !== null;
    if (content) return control ? 2 : 1;
    return control ? 0.4 : 0;
  }

  /** The mean weight of what is under `box`. */
  cost(box: Box): number {
    const columns = Math.max(4, Math.min(10, Math.round(box.w / 24)));
    const rows = Math.max(3, Math.min(10, Math.round(box.h / 40)));
    let sum = 0;
    for (let i = 0; i < columns; i += 1) {
      for (let j = 0; j < rows; j += 1) {
        sum += this.weight({ x: box.x + (box.w * (i + 0.5)) / columns, y: box.y + (box.h * (j + 0.5)) / rows });
      }
    }
    return sum / (columns * rows);
  }
}
