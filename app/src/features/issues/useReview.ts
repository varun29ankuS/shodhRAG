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
import { VIEW_CACHE_KEYS, dropViewCacheOn, readViewCache, refreshViewCache } from '../../lib/viewCache';
import { NO_STRIP, REVIEW_UNDO_MS, stripReducer } from './review';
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

/** The last answer is kept while nothing changes, so reopening Tasks draws the strip at once. */
function watchReview(): void {
  dropViewCacheOn(VIEW_CACHE_KEYS.tasksReview, onChange =>
    Promise.all([listen(REVIEW_CHANGED_EVENT, onChange), listen('calendar-changed', onChange)]));
}

function firstState(): StripState {
  const today = readViewCache<ReviewToday>(VIEW_CACHE_KEYS.tasksReview);
  if (!today) return NO_STRIP;
  // The read on mount is still the one that opens it.
  return { ...stripReducer(NO_STRIP, { type: 'read', today, hiddenRun: hiddenRun(), asked: false }), opened: false };
}

const messageOf = (error: unknown) => (error instanceof Error ? error.message : String(error));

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
  const [state, dispatch] = useReducer(stripReducer, null, firstState);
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
    const result = await refreshViewCache(VIEW_CACHE_KEYS.tasksReview, reviewToday);
    if (seq !== readSeq.current || !mounted.current) return;
    const asked = wanted.current;
    wanted.current = false;
    if (result.ok) {
      dispatch({ type: 'read', today: result.value, hiddenRun: hiddenRun(), asked });
      return;
    }
    console.error('The daily review could not be read:', result.error);
    dispatch({ type: 'missed' });
    if (asked) notify.error(tr('tasks.review.couldNotOpen'), { description: messageOf(result.error) });
  }, []);

  useEffect(() => {
    mounted.current = true;
    watchReview();
    void load();
    const offs: Array<() => void> = [];
    // With no strip on screen there is nothing to keep up to date: the next visit reads it.
    const changed = () => {
      if (stateRef.current.onScreen || !stateRef.current.opened || wanted.current) void load();
    };
    for (const event of [REVIEW_CHANGED_EVENT, 'calendar-changed']) {
      listen(event, changed)
        .then(off => { if (mounted.current) offs.push(off); else off(); })
        .catch(error => console.error(`The daily review: ${event} is not followed:`, error));
    }
    const pending = timers.current;
    return () => {
      mounted.current = false;
      for (const off of offs) off();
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
