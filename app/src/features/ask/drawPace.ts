/**
 * How often a running answer is drawn. A drawing reads only the blocks still being
 * written again (`answerPieces`), but one long list or table, or an answer that uses link
 * definitions, is read whole and takes longer as it grows. Drawn on every frame, that
 * leaves no time for clicks and typing. After a slow drawing the answer rests as long as
 * the drawing took.
 */

/** A drawing within two frames of a 60 Hz screen is not felt: no rest. */
export const SMOOTH_MS = 34;

/** The longest rest: text keeps arriving visibly, and a frame held back while the window was hidden costs no more. */
export const MAX_REST_MS = 250;

export class DrawPace {
  private restUntil = 0;

  /** Whether the answer may be drawn at `now`. */
  due(now: number): boolean {
    return now >= this.restUntil;
  }

  /** A drawing started at `started` and the screen was free again at `ended`. */
  drew(started: number, ended: number): void {
    const took = ended - started;
    this.restUntil = took <= SMOOTH_MS ? 0 : ended + Math.min(took, MAX_REST_MS);
  }
}

/** Holds the id of the frame it waits for, if any. */
interface Framed {
  frame: number | null;
}

/** Runs `draw` at the next frame the pace allows; `live.frame` is the frame waited for. */
export function drawAtPace(
  live: Framed,
  pace: DrawPace,
  draw: () => void,
  request: (run: () => void) => number = run => requestAnimationFrame(run),
  now: () => number = () => performance.now(),
): void {
  const tick = () => {
    const started = now();
    if (!pace.due(started)) {
      live.frame = request(tick);
      return;
    }
    live.frame = null;
    draw();
    // The next frame comes once this drawing is on screen.
    request(() => pace.drew(started, now()));
  };
  live.frame = request(tick);
}
