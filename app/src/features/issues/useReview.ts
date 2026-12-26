/**
 * The daily review behind the strip atop Tasks: read when Tasks opens and after every change
 * (a review started or ended, a finding was decided, a task changed), with the user's clicks
 * carried out. It lives in the issue views, not in the strip, so the rows and their Undo stay
 * while an issue's page covers the list. The rules are in `review.ts`.
 */
import { useCallback, useEffect, useMemo, useReducer, useRef } from 'react';
import { listen } from '@tauri-apps/api/event';
import { tr } from '../../i18n/tr';
import { notify } from '../../lib/notify';
import { VIEW_CACHE_KEYS, dropViewCache, readViewCache, viewCacheTicket, writeViewCacheIfCurrent } from '../../lib/viewCache';
import { REVIEW_UNDO_MS, REVIEW_WAIT_MS, firstStrip, stripReducer } from './review';
import type { ReviewFinding, ReviewToday, StripState } from './review';
import { REVIEW_CHANGED_EVENT, reviewApply, reviewDismiss, reviewRunNow, reviewToday, reviewUnapply, reviewUndismiss } from './reviewApi';

/** The finished review the user hid with ×, kept on this computer until the next one. */
const HIDDEN_RUN_KEY = 'shodh.review.hiddenRun';

function hiddenRun(): string | null {
  try {
    return window.localStorage.getItem(HIDDEN_RUN_KEY);
  } catch {
    return null;
  }
}

function hideRun(runId: string): void {
  try {
    window.localStorage.setItem(HIDDEN_RUN_KEY, runId);
  } catch {
    // Storage unavailable: it stays hidden until Tasks is opened again.
  }
}

const messageOf = (error: unknown) => (error instanceof Error ? error.message : String(error));

const knownReview = () => readViewCache<ReviewToday>(VIEW_CACHE_KEYS.tasksReview);

/** Only the latest of overlapping reads is kept. */
let reads = 0;

/**
 * Reads the review and keeps the answer for the next opening of Tasks. The one kept before
 * stays until then, so the strip is there at first paint. A running review's answer is not
 * kept: the finished one before it is what there is to show.
 */
async function readReview(): Promise<ReviewToday> {
  const read = ++reads;
  const ticket = viewCacheTicket(VIEW_CACHE_KEYS.tasksReview);
  try {
    const today = await reviewToday();
    if (read === reads && today.state !== 'running') writeViewCacheIfCurrent(ticket, today);
    return today;
  } catch (error) {
    if (read === reads) dropViewCache(VIEW_CACHE_KEYS.tasksReview);
    throw error;
  }
}

/** Changes close together are read once, after the last. */
const SETTLE_MS = 300;
/** The open Tasks, which reads for itself; with none, the kept answer is read again. */
let openTasks: (() => void) | null = null;
let settling = 0;

function onChanged(): void {
  window.clearTimeout(settling);
  settling = window.setTimeout(() => {
    if (openTasks) openTasks();
    else readReview().catch(error => console.error('The daily review could not be read:', error));
  }, SETTLE_MS);
}

/** Followed from the first opening of Tasks for the app's life; one that failed is tried again on the next. */
const followed = new Set<string>();

function followReview(): void {
  for (const event of [REVIEW_CHANGED_EVENT, 'calendar-changed']) {
    if (followed.has(event)) continue;
    followed.add(event);
    listen(event, onChanged).catch(error => {
      followed.delete(event);
      console.error(`The daily review: ${event} is not followed:`, error);
    });
  }
}

export interface Review {
  state: StripState;
  /** Opens it, read again, for a click elsewhere or the assistant. */
  open: () => void;
  toggle: () => void;
  /** Shows the newer review. */
  show: () => void;
  /** Hides a review with nothing left to do until the next one. */
  hide: () => void;
  retry: () => void;
  apply: (id: string) => void;
  dismiss: (id: string) => void;
  undo: (id: string) => void;
  /** Takes away a row whose Undo failed. */
  close: (id: string) => void;
  hold: (on: boolean) => void;
}

export function useReview(): Review {
  const [state, dispatch] = useReducer(stripReducer, null, () => firstStrip(knownReview(), hiddenRun()));
  const stateRef = useRef(state);
  stateRef.current = state;
  const mounted = useRef(true);
  const timers = useRef(new Set<number>());
  // Only the latest of overlapping reads is applied; a request to open is kept for it.
  const readSeq = useRef(0);
  const wanted = useRef(false);
  const turns = useRef(0);

  const load = useCallback(async () => {
    const seq = ++readSeq.current;
    const current = () => seq === readSeq.current && mounted.current;
    const wasAsked = () => {
      const asked = wanted.current;
      wanted.current = false;
      return asked;
    };
    try {
      const today = await readReview();
      if (current()) dispatch({ type: 'read', today, hiddenRun: hiddenRun(), asked: wasAsked() });
    } catch (error) {
      if (!current()) return;
      console.error('The daily review could not be read:', error);
      dispatch({ type: 'missed' });
      if (wasAsked()) notify.error(tr('tasks.review.couldNotOpen'), { description: messageOf(error) });
    }
  }, []);

  useEffect(() => {
    mounted.current = true;
    followReview();
    const read = () => void load();
    openTasks = read;
    read();
    // The issues wait no longer than this for a first answer.
    const wait = stateRef.current.opened ? 0 : window.setTimeout(() => dispatch({ type: 'missed' }), REVIEW_WAIT_MS);
    const pending = timers.current;
    return () => {
      mounted.current = false;
      if (openTasks === read) openTasks = null;
      window.clearTimeout(wait);
      for (const timer of pending) window.clearTimeout(timer);
      pending.clear();
    };
  }, [load]);

  /** Runs a row's command; once decided, the row leaves when its Undo time ends. */
  const decide = useCallback(async (id: string, command: (id: string) => Promise<ReviewFinding>) => {
    const row = stateRef.current.rows.find(r => r.finding.id === id);
    if (!row || row.busy) return;
    dispatch({ type: 'busy', id });
    try {
      const finding = await command(id);
      if (!mounted.current) return;
      const turn = ++turns.current;
      dispatch({ type: 'decided', id, finding, turn });
      if (finding.state === 'open') return;
      const timer = window.setTimeout(() => {
        timers.current.delete(timer);
        dispatch({ type: 'over', id, turn });
      }, REVIEW_UNDO_MS);
      timers.current.add(timer);
    } catch (error) {
      if (mounted.current) dispatch({ type: 'refused', id, message: messageOf(error) });
    }
  }, []);

  const actions = useMemo<Omit<Review, 'state'>>(() => ({
    open: () => {
      wanted.current = true;
      void load();
    },
    toggle: () => dispatch({ type: 'toggle' }),
    show: () => dispatch({ type: 'show' }),
    hide: () => {
      const runId = stateRef.current.latest?.runId;
      if (runId) hideRun(runId);
      dispatch({ type: 'hide' });
    },
    retry: () => {
      dispatch({ type: 'retry', on: true });
      reviewRunNow().catch(error => {
        dispatch({ type: 'retry', on: false });
        notify.error(tr('tasks.review.couldNotStart'), { description: messageOf(error) });
      });
    },
    apply: id => void decide(id, reviewApply),
    dismiss: id => void decide(id, reviewDismiss),
    undo: id => {
      const row = stateRef.current.rows.find(r => r.finding.id === id);
      if (row) void decide(id, row.phase === 'applied' ? reviewUnapply : reviewUndismiss);
    },
    close: id => dispatch({ type: 'close', id }),
    hold: on => dispatch({ type: 'hold', on }),
  }), [load, decide]);

  return useMemo(() => ({ state, ...actions }), [state, actions]);
}
