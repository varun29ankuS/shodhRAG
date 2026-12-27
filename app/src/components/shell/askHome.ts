/**
 * The elephant's place in the corner, between the two that draw it: `AskMotion`, which picks
 * the corner and draws the still logo (also in the open chat's header), and the walk
 * (`features/beside/stage`), which draws it on its feet once it is loaded. One of them at a
 * time: the other hears of a change before the screen is drawn again.
 */
import type { Point } from '../../lib/dockPlacement';

/** `corner`: it chose another corner. `page`: the page changed under it. `shown`: it is there again. */
export type HomeChange = 'corner' | 'page' | 'shown' | 'gone';

export class AskHome {
  /** Under its feet, window px; null while the chat is open, or there is no closed button. */
  spot: Point | null = null;
  /** The walk draws it: the still logo is hidden while the button is closed. */
  walks = false;
  /** It is not in its corner now: nothing of the button shows there. */
  away = false;
  private readonly listeners = new Set<(why: HomeChange) => void>();
  private draw: (() => void) | null = null;

  /** From `AskMotion`. */
  at(spot: Point | null, why: HomeChange): void {
    const before = this.spot;
    if (spot === null ? before === null : before !== null && before.x === spot.x && before.y === spot.y) return;
    this.spot = spot;
    const what: HomeChange = spot === null ? 'gone' : before === null ? 'shown' : why;
    for (const listener of [...this.listeners]) listener(what);
  }

  /** `AskMotion` draws the still logo by {@link walks} and {@link away}. */
  drawnBy(draw: () => void): () => void {
    this.draw = draw;
    draw();
    return () => {
      if (this.draw === draw) this.draw = null;
    };
  }

  /** From the walk. */
  figure(walks: boolean, away: boolean): void {
    if (walks === this.walks && away === this.away) return;
    this.walks = walks;
    this.away = away;
    this.draw?.();
  }

  subscribe(listener: (why: HomeChange) => void): () => void {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  }
}
