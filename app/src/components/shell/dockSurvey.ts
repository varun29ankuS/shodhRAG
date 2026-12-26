/**
 * What the floating chat would cover at a place: the page is asked what is at a grid of
 * points there. Hit testing sees the page as it is drawn (scrolled, clipped, laid over),
 * and costs the same however long the page is.
 */
import type { Box, Point } from '../../lib/dockPlacement';

const CONTROL = 'button, a[href], input, textarea, select, summary, [role="button"], [role="switch"], [role="tab"], [role="link"], [role="slider"]';
const PICTURE = 'svg, img, canvas, video, iframe, input, textarea, select';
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

/** Reads places in `page`; one for each decision, as it remembers what it measured. */
export class DockSurvey {
  private readonly page: Element;
  private readonly lines = new Map<Element, DOMRect[]>();

  constructor(page: Element) {
    this.page = page;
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
