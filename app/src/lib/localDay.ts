/**
 * The local day a window shows, for one left open past midnight. No timer keeps the wall
 * clock's time across sleep or a changed clock, so each wait is short of `LONGEST_WAIT_MS`,
 * what counts is the day read when it ends, and the window coming back asks at once.
 *
 * No imports: unit-tested under Node (`app/tests/localDay.test.ts`).
 */

/** The longest wait before the day is read again: how late a day can be noticed after sleep. */
export const LONGEST_WAIT_MS = 10 * 60_000;

/** `now`'s local day: `2026-12-25`. */
export function localDay(now: Date): string {
  const two = (n: number) => String(n).padStart(2, '0');
  return `${now.getFullYear()}-${two(now.getMonth() + 1)}-${two(now.getDate())}`;
}

/** How long to wait before reading the day again: to the next local midnight, never longer than the longest wait. */
export function dayWait(now: Date): number {
  // The day's end by the calendar, so a day of 23 or 25 hours ends when it does.
  const midnight = new Date(now.getFullYear(), now.getMonth(), now.getDate() + 1).getTime();
  return Math.min(LONGEST_WAIT_MS, Math.max(1000, midnight - now.getTime()));
}

/** What the watch needs of the window; a test passes its own. */
export interface DayClock {
  now: () => Date;
  /** Runs `callback` after `ms`; returns its cancel. */
  after: (ms: number, callback: () => void) => () => void;
  /** Runs `callback` when the window is shown or focused again; returns its end. */
  onReturn: (callback: () => void) => () => void;
}

const windowClock: DayClock = {
  now: () => new Date(),
  after: (ms, callback) => {
    const timer = window.setTimeout(callback, ms);
    return () => window.clearTimeout(timer);
  },
  onReturn: callback => {
    document.addEventListener('visibilitychange', callback);
    window.addEventListener('focus', callback);
    return () => {
      document.removeEventListener('visibilitychange', callback);
      window.removeEventListener('focus', callback);
    };
  },
};

/** Runs `onChange` whenever the local day is another one, forward or back; returns its end. */
export function watchLocalDay(onChange: () => void, clock: DayClock = windowClock): () => void {
  let day = localDay(clock.now());
  let cancel = () => {};
  const check = () => {
    cancel();
    const now = clock.now();
    cancel = clock.after(dayWait(now), check);
    if (localDay(now) === day) return;
    day = localDay(now);
    onChange();
  };
  cancel = clock.after(dayWait(clock.now()), check);
  const end = clock.onReturn(check);
  return () => {
    cancel();
    end();
  };
}
