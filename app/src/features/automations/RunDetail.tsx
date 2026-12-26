/**
 * One run: why it ran, what it came to, its steps, the way to its conversation, and the
 * changes it waits on (a checkbox each). `ask` draws only those changes, for the top of an
 * automation's card.
 */
import { useCallback, useEffect, useState } from 'react';
import { listen } from '@tauri-apps/api/event';
import { Loader2 } from 'lucide-react';
import { typingActivity } from '../../lib/navigationGate';
import { normalizeViewTab } from '../../lib/viewTabs';
import { cn } from '../../lib/utils';
import { parseTarget, publishTarget } from '../agent/navigation';
import { AUTOMATIONS_CHANGED_EVENT, automationsApi, errorText } from './api';
import { callsText, replayMoves, runOutcome, savedMoves, stepLine, whyRan } from './model';
import type { Approval, RunDetail as RunDetails, SavedMove } from './model';
import { PRIMARY, QUIET } from './parts';

/** Go to one place a run's agent opened, as a click on an Inbox item does. */
function followSaved(move: SavedMove, onOpenChat: (conversationId: string) => void): void {
  const view = normalizeViewTab(move.view);
  const target = parseTarget(move.target);
  if (target?.kind === 'conversation') {
    onOpenChat(target.conversationId);
    return;
  }
  if (target) publishTarget(target);
  if (view) window.dispatchEvent(new CustomEvent('switchTab', { detail: view }));
}

function Changes({ approval, deciding, onDecide }: { approval: Approval; deciding: boolean; onDecide: (indices: number[]) => void }) {
  const [chosen, setChosen] = useState<number[]>(() => approval.writes.map((_, i) => i));
  return (
    <div role="group" aria-label={approval.title} className="flex flex-col gap-1">
      <p className="m-0 mb-1 text-body-lg font-semibold text-shodh-text">{approval.title}</p>
      <ul className="m-0 p-0 list-none flex flex-col">
        {approval.writes.map((write, i) => (
          <li key={`${write.stepId}-${i}`}>
            <label className="flex items-start gap-3 py-1 text-body text-shodh-text-secondary cursor-pointer">
              <input
                type="checkbox"
                className="mt-0.5 w-4 h-4 shrink-0 accent-shodh-accent"
                disabled={deciding}
                checked={chosen.includes(i)}
                onChange={e => setChosen(e.target.checked ? [...chosen, i].sort((a, b) => a - b) : chosen.filter(x => x !== i))}
              />
              <span className="min-w-0 break-words">{write.label}</span>
            </label>
          </li>
        ))}
      </ul>
      <div className="mt-2 flex gap-2">
        <button type="button" className={cn(PRIMARY, 'w-28')} disabled={deciding || chosen.length === 0} onClick={() => onDecide(chosen)}>
          {deciding ? <Loader2 className="w-3.5 h-3.5 animate-spin motion-reduce:animate-none" aria-label="Working" /> : `Approve ${chosen.length || ''}`.trim()}
        </button>
        <button type="button" className={cn(QUIET, 'w-24')} disabled={deciding} onClick={() => onDecide([])}>Decline</button>
      </div>
    </div>
  );
}

const DECIDED: Record<Exclude<Approval['decision'], null>, string> = {
  approved: 'Approved',
  partly: 'Partly approved',
  denied: 'Declined',
  expired: 'Expired',
};

export function RunDetail({ runId, ask = false, asksAbove = false, onDecided, onOpenChat }: {
  runId: string;
  ask?: boolean;
  /** Its changes are asked at the top of the card, so not here too. */
  asksAbove?: boolean;
  onDecided?: () => void;
  onOpenChat: (conversationId: string) => void;
}) {
  const [run, setRun] = useState<RunDetails | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const [deciding, setDeciding] = useState(false);
  const [showing, setShowing] = useState(false);
  const load = useCallback(() => {
    automationsApi
      .run(runId)
      .then(r => {
        setRun(r);
        setLoadError(null);
      })
      .catch(e => setLoadError(errorText(e)));
  }, [runId]);
  useEffect(() => {
    load();
    let unlisten: (() => void) | null = null;
    let live = true;
    listen(AUTOMATIONS_CHANGED_EVENT, () => load())
      .then(fn => (live ? (unlisten = fn) : fn()))
      .catch(() => undefined);
    return () => {
      live = false;
      unlisten?.();
    };
  }, [load]);
  if (!run) {
    return loadError
      ? <p className="m-0 text-small text-shodh-error" role="alert">{loadError}</p>
      : <p className="m-0 text-small text-shodh-text-muted" role="status">Loading the run…</p>;
  }
  const approval = run.approval;
  const decide = (indices: number[]) => {
    if (!approval) return;
    setDeciding(true);
    setActionError(null);
    automationsApi
      .decide(approval.id, indices)
      .then(r => {
        setRun(r);
        onDecided?.();
      })
      .catch(e => setActionError(errorText(e)))
      .finally(() => setDeciding(false));
  };
  const changes = approval && approval.decision === null && <Changes key={approval.id} approval={approval} deciding={deciding} onDecide={decide} />;
  const problem = actionError && <p className="m-0 text-small text-shodh-error" role="alert">{actionError}</p>;
  if (ask) return <>{changes}{problem}</>;

  const moves = savedMoves(run.steps);
  // The places its agent opened, one at a time; it goes on after this view is left.
  const showMe = () => {
    setShowing(true);
    void replayMoves(moves, {
      go: move => followSaved(move, onOpenChat),
      wait: ms => new Promise(resolve => window.setTimeout(resolve, ms)),
      typing: () => typingActivity.isTyping(document.activeElement as HTMLElement | null, Date.now()),
    }).finally(() => setShowing(false));
  };
  return (
    <section aria-label="Run" className="flex flex-col gap-2 text-small text-shodh-text-secondary">
      <p className="m-0 break-words">{runOutcome(run)}</p>
      <p className="m-0 text-caption text-shodh-text-muted">{whyRan(run)}, {callsText(run)}</p>
      {run.steps.length > 0 && (
        <ol className="m-0 p-0 list-none flex flex-col gap-1">
          {run.steps.map(step => {
            const line = stepLine(step);
            return (
              <li key={step.idx} className="flex items-baseline gap-2">
                <span className="w-16 shrink-0 text-shodh-text">{line.label}</span>
                <span className="flex-1 min-w-0 break-words">{line.text}</span>
              </li>
            );
          })}
        </ol>
      )}
      {!asksAbove && changes}
      {approval?.decision && <p className="m-0 text-caption text-shodh-text-muted">{approval.title}: {DECIDED[approval.decision]}</p>}
      {problem}
      {(run.conversationId || moves.length > 0) && (
        <div className="flex flex-wrap gap-2">
          {run.conversationId && (
            <button type="button" className={QUIET} onClick={() => onOpenChat(run.conversationId as string)}>Open conversation</button>
          )}
          {moves.length > 0 && (
            <button
              type="button"
              className={cn(QUIET, 'w-24')}
              disabled={showing}
              title={moves.length === 1 ? 'Opens the place it looked at' : `Opens the ${moves.length} places it looked at, one by one`}
              onClick={showMe}
            >
              {showing ? <Loader2 className="w-3.5 h-3.5 animate-spin motion-reduce:animate-none" aria-label="Showing" /> : 'Show me'}
            </button>
          )}
        </div>
      )}
    </section>
  );
}
