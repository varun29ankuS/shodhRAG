/**
 * One automation: its name and when it runs, its eight days, what happens next in words,
 * and its switch. Opened, the row is a card: the changes it waits on, its instruction, Run
 * now, Edit and Delete, and its runs.
 */
import { useEffect, useRef, useState } from 'react';
import { cn } from '../../lib/utils';
import { agentItemKey } from '../../lib/agentHighlight';
import { noticesApi } from '../notices/api';
import { automationsApi, errorText } from './api';
import { runOutcome, runsKey, stateChip } from './model';
import type { Automation, Run } from './model';
import { AutomationEditor } from './AutomationEditor';
import type { Choice } from './AutomationEditor';
import type { WorkspaceListing } from '../workspaces/types';
import { Fold } from './Fold';
import { FOCUS_RING, LINE_COLUMN, LineOfDays, NAME_COLUMN, OnSwitch, QUIET, ROW_GAP, STATUS_COLUMN, StartIcon } from './parts';
import { RunDetail } from './RunDetail';
import { clock, dayWord, lineOf, nextWords, runKind, runTime, scheduleWords } from './timeline';

export const CARD = 'rounded-2xl transition-[background-color,box-shadow,margin] duration-screen ease-standard';
export const OPEN_CARD = 'automation-open my-2 bg-shodh-surface ring-1 ring-shodh-border shadow-lg';

const DOT: Partial<Record<ReturnType<typeof runKind>, string>> = {
  failed: 'bg-shodh-error',
  needs_you: 'bg-shodh-warning',
  running: 'bg-shodh-accent-text',
};

/** The states whose reason is worth a line in the opened card. */
const EXPLAINED: readonly Automation['state'][] = ['waiting', 'paused', 'offline', 'retrying', 'on_hold'];

export interface RowProps {
  automation: Automation;
  now: number;
  open: boolean;
  editing: boolean;
  /** The run shown in the opened card. */
  runId: string | null;
  /** Takes the keyboard when it appears or closes its editor. */
  focus: boolean;
  onFocused: () => void;
  workspaces: WorkspaceListing[];
  folders: Choice[];
  alerts: Choice[];
  onToggle: () => void;
  onRun: (runId: string | null) => void;
  onEdit: (editing: boolean) => void;
  /** It changed: as the backend answered, or read it again. */
  onChanged: (automation?: Automation) => void;
  onDeleted: () => void;
  onOpenChat: (conversationId: string) => void;
}

export function AutomationRow(props: RowProps) {
  const { automation: a, now, open, editing, runId, focus, onFocused, onToggle, onRun, onEdit, onChanged, onDeleted, onOpenChat } = props;
  const head = useRef<HTMLButtonElement>(null);
  const [runs, setRuns] = useState<Run[] | null>(null);
  const [runsError, setRunsError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [confirming, setConfirming] = useState(false);

  // Read again only when a run came, moved on or ended.
  const key = runsKey(a);
  useEffect(() => {
    let live = true;
    automationsApi
      .runs(a.id)
      .then(list => {
        if (!live) return;
        setRuns(list);
        setRunsError(null);
      })
      .catch(e => live && setRunsError(errorText(e)));
    return () => {
      live = false;
    };
  }, [a.id, key]);

  // An open card shows what its runs came to: they are read, also one that ends meanwhile.
  useEffect(() => {
    if (open) noticesApi.opened(a.id);
  }, [open, a.id, key]);

  useEffect(() => {
    if (!focus || editing) return;
    head.current?.focus({ preventScroll: true });
    onFocused();
  }, [focus, editing, onFocused]);

  const act = (work: () => Promise<Automation | Run>) => {
    setBusy(true);
    setError(null);
    work()
      .then(() => onChanged())
      .catch(e => setError(errorText(e)))
      .finally(() => setBusy(false));
  };

  if (editing) {
    return (
      <li data-agent-item={agentItemKey('automation', a.id)} className={cn(CARD, OPEN_CARD)}>
        <AutomationEditor
          initial={a}
          prefill={null}
          given={{ schedule: a.schedule, trigger: a.trigger }}
          runs={runs ?? []}
          now={now}
          workspaces={props.workspaces}
          folders={props.folders}
          alerts={props.alerts}
          onSaved={onChanged}
          onCancel={() => onEdit(false)}
        />
      </li>
    );
  }

  const chip = stateChip(a, now);
  const off = a.state === 'off' || a.state === 'on_hold';
  const next = !off && a.nextDueAt ? Date.parse(a.nextDueAt) : null;
  const when = a.schedule ? scheduleWords(a.schedule, now) : a.when;
  const failed = !a.active && a.last?.state === 'failed';
  const status = a.state === 'scheduled' ? nextWords(next, now) : a.state === 'manual' ? '' : chip.label;
  const asks = a.state === 'needs_you' && a.active !== null;
  const whyNotRun = off ? 'Turn it on first' : asks ? 'Answer it first' : a.active ? 'A run is going' : null;
  const elsewhere = runId !== null && runs !== null && !runs.some(r => r.id === runId);
  return (
    <li data-agent-item={agentItemKey('automation', a.id)} className={cn(CARD, open ? OPEN_CARD : 'hover:bg-shodh-raised/60')}>
      <div className={cn('h-16 pe-4 flex items-center', ROW_GAP)}>
        <button
          ref={head}
          type="button"
          aria-expanded={open}
          onClick={onToggle}
          className={cn('h-full ps-4 flex-1 min-w-0 flex items-center rounded-2xl text-start', ROW_GAP, FOCUS_RING)}
        >
          <span className={cn(NAME_COLUMN, 'flex items-center gap-3')}>
            <StartIcon schedule={a.schedule} trigger={a.trigger} />
            <span className="min-w-0 flex flex-col">
              <span className={cn('truncate text-body-lg font-medium', off ? 'text-shodh-text-muted' : 'text-shodh-text')} title={a.name}>{a.name}</span>
              {failed
                ? <span className="truncate text-small text-shodh-error" title={a.last ? runOutcome(a.last) : undefined}>Last run failed</span>
                : <span className="truncate text-small text-shodh-text-muted" title={when}>{when}</span>}
            </span>
          </span>
          <span className={cn(LINE_COLUMN, 'h-full')}>
            <LineOfDays line={lineOf({ schedule: a.schedule, next, runs: runs ?? [] }, now)} now={now} off={off} />
          </span>
          {!asks && (
            <span
              className={cn(STATUS_COLUMN, 'text-small tabular-nums', a.state === 'on_hold' ? 'text-shodh-error' : off ? 'text-shodh-text-muted' : 'text-shodh-text-secondary')}
              title={a.state === 'scheduled' ? undefined : chip.tooltip}
            >
              {status}
            </span>
          )}
        </button>
        {asks && (
          <span className={STATUS_COLUMN}>
            {open
              ? <span className="text-small text-shodh-warning">Needs your OK</span>
              : (
                <button
                  type="button"
                  aria-label={`Review ${a.name}`}
                  onClick={onToggle}
                  className={cn('h-8 px-3 rounded-lg bg-shodh-warning/15 text-small font-semibold text-shodh-warning hover:bg-shodh-warning/25 transition-colors duration-micro', FOCUS_RING)}
                >
                  Review
                </button>
              )}
          </span>
        )}
        <OnSwitch name={a.name} on={!off} disabled={busy} onChange={() => act(() => (off ? automationsApi.resume(a.id) : automationsApi.pause(a.id)))} />
      </div>
      {error && <p className="m-0 px-4 pb-3 [@media(min-width:860px)]:ps-11 text-small text-shodh-error" role="alert">{error}</p>}
      <Fold open={open}>
        <div className="px-4 pt-1 pb-5 [@media(min-width:860px)]:ps-11 flex flex-col gap-5">
          {asks && a.active && (
            <div className="pb-5 border-b border-shodh-border">
              <RunDetail key={a.active.id} runId={a.active.id} ask onDecided={() => onChanged()} onOpenChat={onOpenChat} />
            </div>
          )}
          <div className="grid gap-x-10 gap-y-5 [@media(min-width:860px)]:grid-cols-2">
            <div className="min-w-0 flex flex-col items-start gap-4">
              {EXPLAINED.includes(a.state) && (
                <p className={cn('m-0 text-small', a.state === 'on_hold' ? 'text-shodh-error' : 'text-shodh-text-muted')}>{chip.tooltip}</p>
              )}
              <p className="m-0 max-w-full text-body leading-relaxed text-shodh-text-secondary whitespace-pre-line break-words">{a.instruction}</p>
              <div className="flex flex-wrap gap-2">
                <button type="button" className={cn(QUIET, 'w-24')} disabled={busy || whyNotRun !== null} title={whyNotRun ?? undefined} onClick={() => act(() => automationsApi.runNow(a.id))}>
                  {a.state === 'running' ? 'Running' : 'Run now'}
                </button>
                <button type="button" className={cn(QUIET, 'w-16')} onClick={() => onEdit(true)}>Edit</button>
                <button
                  type="button"
                  className={cn(QUIET, 'w-24', confirming && 'text-shodh-error hover:text-shodh-error')}
                  disabled={busy}
                  onBlur={() => setConfirming(false)}
                  onClick={() => {
                    if (!confirming) {
                      setConfirming(true);
                      return;
                    }
                    setBusy(true);
                    automationsApi.remove(a.id).then(onDeleted).catch(e => {
                      setError(errorText(e));
                      setBusy(false);
                    });
                  }}
                >
                  {confirming ? 'Delete it' : 'Delete'}
                </button>
              </div>
            </div>
            <div className="min-w-0 flex flex-col gap-1">
              {elsewhere && runId && (
                <div className="mb-2 rounded-xl bg-shodh-raised p-3">
                  <RunDetail key={runId} runId={runId} onOpenChat={onOpenChat} />
                </div>
              )}
              {runsError && <p className="m-0 text-small text-shodh-error" role="alert">{runsError}</p>}
              {runs === null
                ? !runsError && <p className="m-0 text-small text-shodh-text-muted" role="status">Loading its runs…</p>
                : runs.length === 0
                  ? <p className="m-0 text-small text-shodh-text-muted">Not run yet</p>
                  : (
                    <ul className="m-0 p-0 list-none flex flex-col" aria-label="Runs">
                      {runs.map(run => {
                        const shown = run.id === runId;
                        const ms = runTime(run);
                        return (
                          <li key={run.id}>
                            <button
                              type="button"
                              aria-expanded={shown}
                              onClick={() => onRun(shown ? null : run.id)}
                              className={cn('w-[calc(100%+1rem)] min-h-8 px-2 -mx-2 flex items-center gap-3 rounded-md text-start text-small hover:bg-shodh-raised', FOCUS_RING)}
                            >
                              <span className={cn('w-1.5 h-1.5 shrink-0 rounded-full', DOT[runKind(run)] ?? 'bg-shodh-text-faint')} aria-hidden="true" />
                              <span className="flex-1 min-w-0 truncate text-shodh-text-secondary" title={runOutcome(run)}>{runOutcome(run)}</span>
                              <time dateTime={run.startedAt ?? run.createdAt} className="shrink-0 text-shodh-text-muted tabular-nums">
                                {dayWord(ms, now)} {clock(ms)}
                              </time>
                            </button>
                            {shown && (
                              <div className="ps-4 py-2">
                                <RunDetail runId={run.id} asksAbove={asks && a.active?.id === run.id} onDecided={() => onChanged()} onOpenChat={onOpenChat} />
                              </div>
                            )}
                          </li>
                        );
                      })}
                    </ul>
                  )}
            </div>
          </div>
        </div>
      </Fold>
    </li>
  );
}
