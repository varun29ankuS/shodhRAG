/**
 * "Today" on the start screen (the empty Ask chat): what deserves the user's attention, a
 * few words and one button each. With nothing to show and no folder yet, one line offers to
 * watch a folder; with a folder and nothing to show, nothing is drawn.
 *
 * It is the last thing in its column and arrives after the rest is drawn, so it moves
 * nothing. Its rows do not change while the pointer or the focus is among them: newer ones
 * wait until the user leaves.
 */
import { useCallback, useEffect, useRef, useState, useSyncExternalStore } from 'react';
import { listen } from '@tauri-apps/api/event';
import { AlertTriangle, Bell, CircleCheck, FileText, FolderPlus, Lightbulb, Pause } from 'lucide-react';
import type { LucideIcon } from 'lucide-react';
import { cn } from '../../lib/utils';
import { watchLocalDay } from '../../lib/localDay';
import { tr } from '../../i18n/tr';
import { NO_ROWS_YET, arrived, blockState, released, rowAction, rowKey, rowText } from './today';
import type { TodayRow } from './today';
import { TODAY_EVENTS, subscribeTodayAsNew, todayAsNew, todayBrief } from './todayApi';

/** Changes close together (a sync, a chat being saved) are read once, after the last. */
const SETTLE_MS = 400;

const FOCUS_RING =
  'focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2 focus-visible:ring-offset-shodh-ground';

const ACTION = 'shrink-0 inline-flex items-center h-7 px-2.5 rounded-md text-small font-semibold text-shodh-text-secondary bg-shodh-raised-2 hover:bg-shodh-pressed hover:text-shodh-text disabled:opacity-60 disabled:cursor-not-allowed transition-colors duration-micro';

const ICONS: Record<TodayRow['kind'], LucideIcon> = {
  tasks: CircleCheck,
  reminders: Bell,
  automations: AlertTriangle,
  suggestions: Lightbulb,
  stopped: Pause,
  files: FileText,
};

interface TodayBlockProps {
  /** The Library has a folder, whose new files are found. */
  hasFolder: boolean;
  /** An answer can be gone on with now (none is being written). */
  canGoOn: boolean;
  onAct: (row: TodayRow) => void;
  onAddFolder: () => void;
}

/** Runs `callback` once the window is idle (a short wait where it cannot say so); returns its cancel. */
function whenIdle(callback: () => void): () => void {
  if (typeof window.requestIdleCallback === 'function') {
    const handle = window.requestIdleCallback(callback, { timeout: 2000 });
    return () => window.cancelIdleCallback(handle);
  }
  const handle = window.setTimeout(callback, 250);
  return () => window.clearTimeout(handle);
}

/** The brief's rows, read again when something they count changes, the window is shown again or the local day is another one. */
function useTodayRows(asNew: boolean) {
  const [held, setHeld] = useState(NO_ROWS_YET);
  const busy = useRef({ pointer: false, focus: false });

  useEffect(() => {
    if (asNew) return undefined;
    let disposed = false;
    let reading = false;
    let again = false;
    let timer = 0;
    const offs: Array<() => void> = [];
    const read = async () => {
      if (reading) {
        again = true;
        return;
      }
      reading = true;
      try {
        const rows = await todayBrief();
        if (!disposed) setHeld(prev => arrived(prev, rows, busy.current.pointer || busy.current.focus));
      } catch (error) {
        console.error('Today could not be read:', error);
      } finally {
        reading = false;
        if (again && !disposed) {
          again = false;
          soon();
        }
      }
    };
    const soon = () => {
      window.clearTimeout(timer);
      timer = window.setTimeout(() => void read(), SETTLE_MS);
    };
    const onVisible = () => {
      if (document.visibilityState === 'visible') soon();
    };
    for (const event of TODAY_EVENTS) {
      listen(event, soon)
        .then(off => {
          if (disposed) off();
          else offs.push(off);
        })
        .catch(error => console.error(`Today: ${event} is not followed:`, error));
    }
    document.addEventListener('visibilitychange', onVisible);
    // What is due today is overdue tomorrow, with nothing written.
    const endDay = watchLocalDay(soon);
    // The first read waits for the window's own first work, at start-up above all.
    const cancelFirst = whenIdle(() => void read());
    return () => {
      disposed = true;
      cancelFirst();
      endDay();
      window.clearTimeout(timer);
      document.removeEventListener('visibilitychange', onVisible);
      for (const off of offs) off();
    };
  }, [asNew]);

  const setBusy = useCallback((part: 'pointer' | 'focus', on: boolean) => {
    busy.current[part] = on;
    if (!busy.current.pointer && !busy.current.focus) setHeld(released);
  }, []);

  return { shown: asNew ? [] : held.shown, setBusy };
}

export function TodayBlock({ hasFolder, canGoOn, onAct, onAddFolder }: TodayBlockProps) {
  const asNew = useSyncExternalStore(subscribeTodayAsNew, todayAsNew);
  const { shown, setBusy } = useTodayRows(asNew);
  const state = blockState(shown, hasFolder && !asNew);

  if (state === 'nothing') return null;
  if (state === 'offer') {
    return (
      <section aria-label={tr('ask.todayBlock.today')} data-testid="today-block" data-state="offer" className="ask-fade-in flex items-center gap-3 min-h-9 px-3">
        <FolderPlus className="w-4 h-4 shrink-0 text-shodh-text-muted" aria-hidden="true" />
        <p className="m-0 flex-1 min-w-0 text-small text-shodh-text-secondary">{tr('ask.todayBlock.watchAFolder')}</p>
        <button type="button" onClick={onAddFolder} className={cn(ACTION, FOCUS_RING)}>{tr('ask.todayBlock.choose')}</button>
      </section>
    );
  }
  return (
    <section
      aria-label={tr('ask.todayBlock.today')}
      data-testid="today-block"
      data-state="rows"
      className="ask-fade-in flex flex-col gap-1"
      onPointerEnter={() => setBusy('pointer', true)}
      onPointerLeave={() => setBusy('pointer', false)}
      onFocus={() => setBusy('focus', true)}
      onBlur={event => {
        if (!event.currentTarget.contains(event.relatedTarget)) setBusy('focus', false);
      }}
    >
      <h2 className="m-0 px-3 text-small font-semibold text-shodh-text">{tr('ask.todayBlock.today')}</h2>
      <ul className="m-0 p-0 list-none flex flex-col">
        {(shown ?? []).map(row => {
          const Icon = ICONS[row.kind];
          const words = rowText(row);
          const action = rowAction(row);
          const waits = row.kind === 'stopped' && !canGoOn;
          return (
            <li key={rowKey(row)} data-today-row={row.kind} className="flex items-center gap-3 h-9 px-3 rounded-md hover:bg-shodh-raised transition-colors duration-micro">
              <Icon className="w-4 h-4 shrink-0 text-shodh-text-muted" aria-hidden="true" />
              <span className="flex-1 min-w-0 truncate text-small text-shodh-text-secondary" title={words}>{words}</span>
              <button
                type="button"
                onClick={() => onAct(row)}
                disabled={waits}
                title={waits ? tr('ask.todayBlock.answerRunning') : undefined}
                aria-label={tr('ask.todayBlock.actionOn', { action, row: words })}
                className={cn(ACTION, FOCUS_RING)}
              >
                {action}
              </button>
            </li>
          );
        })}
      </ul>
    </section>
  );
}
