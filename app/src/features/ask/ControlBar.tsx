import { useSyncExternalStore } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { MousePointerClick, Square } from 'lucide-react';
import { notify } from '../../lib/notify';
import { cn } from '../../lib/utils';
import { tr } from '../../i18n/tr';
import { CONTROL_STATE_EVENT, activeState, modeInForce, shownState } from '../desktopControl/controlModel';
import type { ControlState } from '../desktopControl/controlModel';

const FOCUS_RING =
  'focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2 focus-visible:ring-offset-shodh-ground';

/** The task working now, kept here so that it is still shown after a visit to another view. */
let current: ControlState | null = null;
let listening = false;
/** An event said how it is: what was asked for before it is older. */
let told = false;
const watchers = new Set<() => void>();

function show(state: ControlState | null) {
  current = state;
  watchers.forEach(tell => tell());
}

/** The task that was already working when this window loaded. */
function loadActive() {
  invoke<unknown>('desktop_control_status')
    .then(status => {
      const active = activeState(status);
      if (active && !told) show(active);
    })
    .catch(error => console.error('Desktop control: its state could not be read:', error));
}

function subscribe(changed: () => void): () => void {
  watchers.add(changed);
  if (!listening) {
    listening = true;
    listen<unknown>(CONTROL_STATE_EVENT, event => {
      told = true;
      show(shownState(event.payload));
    })
      .then(() => {
        // Idle, so that it takes nothing from the app's start.
        if (typeof window.requestIdleCallback === 'function') window.requestIdleCallback(loadActive);
        else window.setTimeout(loadActive, 250);
      })
      .catch(error => {
        listening = false;
        console.error('Desktop control: could not listen:', error);
      });
  }
  return () => {
    watchers.delete(changed);
  };
}

/** While Shodh works in another app: which app, the step, the mode, and Stop. */
export function ControlBar() {
  const state = useSyncExternalStore(subscribe, () => current);
  if (!state) return null;
  const stopped = state.phase === 'stopped';
  const waiting = state.phase === 'waiting';
  const mode = modeInForce(state);
  const stop = () => {
    invoke('stop_desktop_control').catch(error => notify.error('Desktop control was not stopped', { description: String(error) }));
  };
  return (
    <div
      data-testid="control-bar"
      data-phase={state.phase}
      className="mb-2 flex items-center gap-2 rounded-xl border border-shodh-border bg-shodh-surface px-3 py-2 text-small"
    >
      <MousePointerClick size={14} aria-hidden="true" className={cn('shrink-0', stopped ? 'text-shodh-text-muted' : 'text-shodh-accent')} />
      <span role="status" className="flex min-w-0 flex-1 items-center gap-2">
        {state.app && <span className="shrink-0 font-semibold text-shodh-text">{state.app}</span>}
        <span className={cn('min-w-0 truncate', waiting ? 'font-medium text-shodh-warning' : 'text-shodh-text-secondary')} title={state.step}>
          {stopped ? tr('ask.controlBar.stopped') : waiting ? tr('ask.controlBar.waiting') : state.step}
        </span>
      </span>
      <span className="shrink-0 rounded-full bg-shodh-raised-2 px-2 py-0.5 text-shodh-text-secondary">
        {mode === 'auto' ? tr('ask.controlBar.auto') : mode === 'always' ? tr('ask.controlBar.always') : tr('ask.controlBar.ask')}
      </span>
      {!stopped && (
        <button
          type="button"
          onClick={stop}
          title={tr('ask.controlBar.escStops')}
          className={cn('inline-flex h-7 shrink-0 items-center gap-1.5 rounded-lg bg-shodh-raised-2 px-2.5 font-medium text-shodh-text hover:bg-shodh-raised-3', FOCUS_RING)}
        >
          <Square size={11} aria-hidden="true" />
          {tr('ask.controlBar.stop')}
        </button>
      )}
    </div>
  );
}
