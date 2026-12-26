/**
 * The app-wide status strip (sidebar footer): what runs search and how
 * fast, and the indexing in progress with Pause / Resume and Cancel. It
 * opens the System status panel: each part of the system with its live
 * state, details behind a disclosure, and the "Use the graphics card"
 * setting. Every state shown is the backend's (`indexing_control.rs`).
 */
import { useCallback, useEffect, useId, useRef, useState } from 'react';
import type React from 'react';
import { createPortal } from 'react-dom';
import { invoke } from '@tauri-apps/api/core';
import { Cpu, FileSearch, Gauge, History, ListOrdered, MessageSquare, Network, Pause, Play, Plug, RotateCcw, ScanText, Trash2, X, Zap } from 'lucide-react';
import type { LucideIcon } from 'lucide-react';
import { cn } from '../../lib/utils';
import { notify } from '../../lib/notify';
import { countOf } from '../../lib/plural';
import { pillView, readSnapshot } from '../../features/connection/connectionStatus';
import type { ConnectionSnapshot } from '../../features/connection/connectionStatus';
import { slackApi } from '../../features/connectors/api';
import { telegramApi } from '../../features/connectors/telegramApi';
import type { SlackState } from '../../features/connectors/slackModel';
import { useNavigationTarget } from '../../features/agent/useNavigationTarget';
import { Kbd, IS_MAC } from '../ui/Kbd';
import { ariaKeyShortcuts, matchesShortcut, withShortcut } from '../../lib/shortcuts';
import { useSystemStatusContext } from '../../features/status/SystemStatusContext';
import type { FolderProgress } from '../../features/status/useSystemStatus';
import {
  codeMapRunText,
  recallRunText,
  cpuNotice,
  cpuReasonDetail,
  etaText,
  indexingText,
  discardConfirmText,
  modelSwitchView,
  pagesPerMinuteText,
  runsOnText,
  searchSummary,
} from '../../features/status/systemStatus';
import type { SwitchAction, SystemStatus, Tone } from '../../features/status/systemStatus';
import { tr } from '../../i18n/tr';
import { InfoPopover } from '../ui/InfoPopover';

const FOCUS_RING =
  'focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2 focus-visible:ring-offset-shodh-sidebar';
const PANEL_FOCUS_RING =
  'focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-1 focus-visible:ring-offset-shodh-surface';
const SMALL_BUTTON = cn(
  'inline-flex items-center gap-1.5 h-7 px-2.5 rounded-md border border-shodh-border bg-shodh-raised text-caption text-shodh-text hover:bg-shodh-raised-2 transition-colors duration-micro disabled:opacity-50 disabled:pointer-events-none',
  PANEL_FOCUS_RING,
);
const ICON_BUTTON = cn(
  'shrink-0 w-7 h-7 inline-flex items-center justify-center rounded-md text-shodh-text-muted hover:bg-shodh-pressed hover:text-shodh-text transition-colors duration-micro',
  FOCUS_RING,
);

const TONE_DOT: Record<Tone, string> = {
  good: 'bg-shodh-success',
  warn: 'bg-shodh-warning',
  bad: 'bg-shodh-error',
  idle: 'bg-shodh-text-faint',
};

const PANEL_GAP = 8;

/** DirectML (and its licence's data collection) is a Windows matter only. */
const IS_WINDOWS = typeof navigator !== 'undefined' && /Win/i.test(navigator.platform ?? '');

/** A folder being indexed, as the sidebar knows it. */
export interface StripJob {
  id: string;
  name: string;
  progress?: number;
  fileCount?: number;
  processedCount?: number;
}

function ToneDot({ tone, className }: { tone: Tone; className?: string }) {
  return <span aria-hidden="true" className={cn('inline-block w-2 h-2 rounded-full shrink-0', TONE_DOT[tone], className)} />;
}

function errorText(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

/** "12 of 40 files · about 3 min left". */
function jobDetail(job: StripJob, progress: FolderProgress | undefined): string {
  const total = progress?.total || job.fileCount || 0;
  const processed = progress?.processed ?? job.processedCount ?? 0;
  if (total === 0) return 'Preparing files';
  const parts = [`${processed.toLocaleString()} of ${countOf(total, 'file')}`];
  const left = etaText(progress?.etaSeconds);
  if (left) parts.push(left);
  return parts.join(' · ');
}

function connectorText(state: SlackState | null): string {
  switch (state) {
    case null:
      return 'Checking';
    case 'not_set_up':
      return 'Not set up';
    case 'off':
      return 'Off';
    case 'connecting':
      return 'Connecting';
    case 'connected':
      return 'Connected';
    case 'reconnecting':
      return 'Reconnecting';
    case 'error':
      return 'Not working';
    case 'local_only':
      return 'Off (local-only mode)';
  }
}

function connectorTone(state: SlackState | null): Tone {
  if (state === 'connected') return 'good';
  if (state === 'error') return 'bad';
  if (state === 'connecting' || state === 'reconnecting') return 'warn';
  return 'idle';
}

/** One part of the system in the panel: icon, name, state, details. */
function PartRow({
  icon: Icon,
  name,
  tone,
  state,
  highlighted = false,
  children,
}: {
  icon: LucideIcon;
  name: string;
  tone: Tone;
  state: string;
  /** The assistant just read or changed this part. */
  highlighted?: boolean;
  children?: React.ReactNode;
}) {
  return (
    <li
      className={cn(
        'px-3.5 py-3 flex flex-col gap-1.5 transition-colors duration-panel',
        highlighted && 'bg-shodh-accent-soft',
      )}
      aria-current={highlighted ? 'true' : undefined}
    >
      <div className="flex items-center gap-2">
        <Icon className="w-4 h-4 shrink-0 text-shodh-text-muted" aria-hidden="true" />
        <span className="text-small font-semibold text-shodh-text">{name}</span>
        <ToneDot tone={tone} className="ms-auto" />
      </div>
      <p className="m-0 text-small text-shodh-text-secondary break-words">{state}</p>
      {children}
    </li>
  );
}

function SearchDetails({ status }: { status: SystemStatus }) {
  const report = status.search;
  if (!report) return null;
  const measured = report.calibratedAt ? new Date(report.calibratedAt) : null;
  return (
    <details className="text-caption text-shodh-text-muted">
      <summary className={cn('cursor-pointer select-none w-fit rounded-sm', PANEL_FOCUS_RING)}>{tr('shell.systemStatusStrip.details')}</summary>
      <dl className="mt-1.5 grid grid-cols-[auto_1fr] gap-x-3 gap-y-1">
        <dt>{tr('shell.systemStatusStrip.runsOn')}</dt>
        <dd className="m-0 text-shodh-text-secondary break-words">{runsOnText(report)}</dd>
        {report.threads !== null && (
          <>
            <dt>{tr('shell.systemStatusStrip.processorThreads')}</dt>
            <dd className="m-0 text-shodh-text-secondary">{report.threads}</dd>
          </>
        )}
        <dt>{tr('shell.systemStatusStrip.measuredSpeed')}</dt>
        <dd className="m-0 text-shodh-text-secondary">
          {report.pagesPerMinute === null ? 'Not measured' : pagesPerMinuteText(report.pagesPerMinute)}
        </dd>
        {cpuReasonDetail(report.cpuReason) && (
          <>
            <dt>{tr('shell.systemStatusStrip.error')}</dt>
            <dd className="m-0 text-shodh-text-secondary break-words">{cpuReasonDetail(report.cpuReason)}</dd>
          </>
        )}
        {report.recentPagesPerMinute !== null && (
          <>
            <dt>{tr('shell.systemStatusStrip.recentSpeed')}</dt>
            <dd className="m-0 text-shodh-text-secondary">{pagesPerMinuteText(report.recentPagesPerMinute)}</dd>
          </>
        )}
        {measured && !Number.isNaN(measured.getTime()) && (
          <>
            <dt>{tr('shell.systemStatusStrip.measuredOn')}</dt>
            <dd className="m-0 text-shodh-text-secondary">{measured.toLocaleString()}</dd>
          </>
        )}
        <dt>{tr('shell.systemStatusStrip.inMemory')}</dt>
        <dd className="m-0 text-shodh-text-secondary">{report.loaded ? 'Yes' : 'No (loads when search runs)'}</dd>
      </dl>
    </details>
  );
}

/** The icon on the left of each switch action. */
const SWITCH_ACTION_ICON: Record<SwitchAction, LucideIcon> = {
  start: Zap,
  continue: Play,
  stop: Pause,
  discard: Trash2,
  restart: RotateCcw,
  retry: RotateCcw,
  retryRestart: RotateCcw,
};

/** Re-indexing for the faster (or back to the standard) search model: the offer, its progress, the restart it waits for, or why it failed. Discard asks first. */
function ModelSwitchBlock({ status, onAction }: { status: SystemStatus; onAction: (action: SwitchAction) => void }) {
  const [confirming, setConfirming] = useState(false);
  const view = modelSwitchView(status);
  if (!view) return null;
  const s = status.modelSwitch;
  const percent = s.total > 0 ? Math.max(0, Math.min(100, Math.round((s.done / s.total) * 100))) : 0;
  const downloadPercent =
    s.downloadBytes > 0 ? Math.max(0, Math.min(100, Math.round((s.downloadedBytes / s.downloadBytes) * 100))) : 0;
  const bar = (value: number, label: string) => (
    <div
      role="progressbar"
      aria-label={label}
      aria-valuemin={0}
      aria-valuemax={100}
      aria-valuenow={value}
      className="h-[3px] rounded-[3px] bg-shodh-border overflow-hidden"
    >
      <div
        className={cn('h-full origin-left transition-transform duration-panel ease-standard', status.indexingPaused ? 'bg-shodh-text-faint' : 'bg-shodh-accent')}
        style={{ transform: `scaleX(${value / 100})` }}
      />
    </div>
  );
  return (
    <div
      className={cn(
        'rounded-lg border px-3 py-2.5 flex flex-col gap-1.5',
        view.tone === 'bad' ? 'border-shodh-error/40 bg-shodh-error/10' : 'border-shodh-border bg-shodh-raised',
      )}
    >
      <p className="m-0 text-small font-semibold text-shodh-text flex items-center gap-1.5">
        <Zap className="w-3.5 h-3.5 shrink-0 text-shodh-accent" aria-hidden="true" />
        {view.title}
      </p>
      {view.detail && <p className="m-0 text-caption text-shodh-text-secondary tabular-nums">{view.detail}</p>}
      {view.technical && (
        <details className="text-caption text-shodh-text-muted">
          <summary className={cn('cursor-pointer select-none w-fit rounded-sm', PANEL_FOCUS_RING)}>{tr('shell.systemStatusStrip.showDetails')}</summary>
          <p className="m-0 mt-1 break-words">{view.technical}</p>
        </details>
      )}
      {s.phase === 'building' && s.total > 0 && bar(percent, view.title)}
      {s.phase === 'downloading' && s.downloadBytes > 0 && bar(downloadPercent, view.title)}
      {confirming ? (
        <div className="flex flex-col gap-1.5 pt-0.5" role="alertdialog" aria-label={tr('shell.systemStatusStrip.discardTheReIndex')}>
          <p className="m-0 text-caption text-shodh-text">{discardConfirmText(status)}</p>
          <div className="flex flex-wrap gap-1.5">
            <button
              type="button"
              className={SMALL_BUTTON}
              onClick={() => {
                setConfirming(false);
                onAction('discard');
              }}
            >
              <Trash2 className="w-3.5 h-3.5" aria-hidden="true" />
              {tr('shell.systemStatusStrip.discard')}
            </button>
            <button type="button" className={SMALL_BUTTON} onClick={() => setConfirming(false)}>
              <X className="w-3.5 h-3.5" aria-hidden="true" />
              {tr('shell.systemStatusStrip.keepIt')}
            </button>
          </div>
        </div>
      ) : (
        <div className="flex flex-wrap gap-1.5 pt-0.5">
          {view.actions.map(({ action, label }) => {
            const Icon = SWITCH_ACTION_ICON[action];
            return (
              <button
                key={action}
                type="button"
                className={SMALL_BUTTON}
                onClick={() => (action === 'discard' ? setConfirming(true) : onAction(action))}
              >
                <Icon className="w-3.5 h-3.5" aria-hidden="true" />
                {label}
              </button>
            );
          })}
        </div>
      )}
    </div>
  );
}

function SystemStatusPanel({
  status,
  jobs,
  progress,
  onPause,
  onCancel,
  onUseGpu,
  onModelSwitch,
  onOpenLibrary,
  highlight,
}: {
  status: SystemStatus | null;
  jobs: readonly StripJob[];
  progress: Readonly<Record<string, FolderProgress>>;
  onPause: (paused: boolean) => void;
  onCancel: (sourceId?: string) => void;
  onUseGpu: (useGpu: boolean) => void;
  onModelSwitch: (action: SwitchAction) => void;
  onOpenLibrary: () => void;
  /** The part the assistant just read or changed. */
  highlight: string | null;
}) {
  const [connection, setConnection] = useState<ConnectionSnapshot | null>(null);
  const [slack, setSlack] = useState<SlackState | null>(null);
  const [telegram, setTelegram] = useState<SlackState | null>(null);

  useEffect(() => {
    let live = true;
    invoke<unknown>('connection_status')
      .then(value => {
        if (live) setConnection(readSnapshot(value));
      })
      .catch(err => console.error('Failed to read the model status:', err));
    slackApi
      .status()
      .then(s => {
        if (live) setSlack(s.state);
      })
      .catch(err => console.error('Failed to read the Slack status:', err));
    telegramApi
      .status()
      .then(s => {
        if (live) setTelegram(s.state);
      })
      .catch(err => console.error('Failed to read the Telegram status:', err));
    return () => {
      live = false;
    };
  }, []);

  const search = searchSummary(status);
  const notice = cpuNotice(status);
  const pill = pillView(connection);
  const paused = status?.indexingPaused ?? false;
  const running = Math.max(status?.running.length ?? 0, jobs.length) + (status?.codeMaps.length ?? 0) + (status?.recall ? 1 : 0);
  const toggleId = useId();

  return (
    <>
      {notice && (
        <div
          role="status"
          className={cn(
            'mx-3.5 mt-3 rounded-lg border px-3 py-2.5 flex flex-col gap-1',
            notice.tone === 'bad' ? 'border-shodh-error/40 bg-shodh-error/10' : 'border-shodh-warning/40 bg-shodh-warning-soft',
          )}
        >
          <p className="m-0 text-small font-semibold text-shodh-text">{notice.title}</p>
          <p className="m-0 text-caption text-shodh-text-secondary">{notice.reason}</p>
          <p className="m-0 text-caption text-shodh-text-secondary">{notice.advice}</p>
        </div>
      )}
      <ul className="m-0 p-0 list-none flex flex-col divide-y divide-shodh-border-subtle max-h-[60vh] overflow-y-auto scrollbar-thin" aria-live="polite">
        <PartRow icon={Gauge} name="Search" tone={search.tone} state={search.sentence} highlighted={highlight === 'search'}>
          {status && <SearchDetails status={status} />}
          {status && <ModelSwitchBlock status={status} onAction={onModelSwitch} />}
          {status?.searchInstalled && (
            <label htmlFor={toggleId} className="flex items-center gap-2 text-caption text-shodh-text-secondary cursor-pointer w-fit">
              <input
                id={toggleId}
                type="checkbox"
                checked={status.useGpu}
                onChange={e => onUseGpu(e.target.checked)}
                className={cn('w-3.5 h-3.5 accent-shodh-accent', PANEL_FOCUS_RING)}
              />
              {tr('shell.systemStatusStrip.useTheGraphicsCardFor')}
            </label>
          )}
          {status?.searchInstalled && IS_WINDOWS && (
            <p className="m-0 flex items-center gap-1 text-caption text-shodh-text-muted">
              {tr('shell.systemStatusStrip.directMlMaySendUsage')}
              <InfoPopover label={tr('shell.systemStatusStrip.aboutDirectMl')} title={tr('shell.systemStatusStrip.aboutDirectMl')}>
                {tr('shell.systemStatusStrip.onWindowsThisUsesMicrosoft')}
              </InfoPopover>
            </p>
          )}
        </PartRow>
        <PartRow
          icon={FileSearch}
          name="Reranker"
          tone={status?.rerankerInstalled ? 'good' : 'idle'}
          state={status?.rerankerInstalled ? 'Ready. Runs on the processor (CPU).' : 'Not installed. Results are ranked without it.'}
        />
        <PartRow
          icon={ScanText}
          name="Scan reader"
          tone={status?.scanReaderInstalled ? 'good' : 'idle'}
          state={
            status?.scanReaderInstalled
              ? 'Ready. Reads scanned pages on the processor (CPU).'
              : 'Not installed. Scanned pages are read by the system’s text recognition.'
          }
        />
        <PartRow
          icon={MessageSquare}
          name="Answer model"
          tone={pill.dot === 'green' ? 'good' : pill.dot === 'red' ? 'bad' : pill.dot === 'amber' ? 'warn' : 'idle'}
          state={pill.description}
        />
        <PartRow
          icon={Plug}
          name="Connectors"
          tone={connectorTone(slack) === 'bad' || connectorTone(telegram) === 'bad' ? 'bad' : connectorTone(slack) === 'good' || connectorTone(telegram) === 'good' ? 'good' : 'idle'}
          state={`Slack: ${connectorText(slack)}. Telegram: ${connectorText(telegram)}.`}
        />
        <PartRow
          icon={ListOrdered}
          name="Indexing"
          tone={paused ? 'warn' : running > 0 ? 'good' : 'idle'}
          state={indexingText(status, running) || 'Checking'}
          highlighted={highlight === 'indexing'}
        >
          {jobs.map(job => (
            <div key={job.id} className="flex items-center gap-2">
              <div className="min-w-0 flex-1 flex flex-col">
                <span className="text-caption font-medium text-shodh-text truncate">{job.name}</span>
                <span className="text-caption text-shodh-text-muted tabular-nums">
                  {jobDetail(job, progress[job.id])}
                  {progress[job.id]?.speed ? ` · ${countOf(Math.max(1, Math.round(progress[job.id].speed * 60)), 'file')} a minute` : ''}
                </span>
              </div>
              <button type="button" className={SMALL_BUTTON} onClick={() => onCancel(job.id)} aria-label={`Cancel indexing ${job.name}`}>
                <X className="w-3.5 h-3.5" aria-hidden="true" />
                {tr('shell.systemStatusStrip.cancel')}
              </button>
            </div>
          ))}
          {status?.codeMaps.map(run => (
            <div key={run.sourceId} className="flex items-center gap-2">
              <Network className="w-3.5 h-3.5 shrink-0 text-shodh-text-muted" aria-hidden="true" />
              <div className="min-w-0 flex-1 flex flex-col">
                <span className="text-caption font-medium text-shodh-text truncate">{tr('shell.systemStatusStrip.codeMap')}{run.name}</span>
                <span className="text-caption text-shodh-text-muted tabular-nums">{codeMapRunText(run)}</span>
              </div>
              <button type="button" className={SMALL_BUTTON} onClick={() => onCancel(run.sourceId)} aria-label={`Stop the code map of ${run.name}`}>
                <X className="w-3.5 h-3.5" aria-hidden="true" />
                {tr('shell.systemStatusStrip.stop')}
              </button>
            </div>
          ))}
          {status?.recall && (
            <div className="flex items-center gap-2">
              <History className="w-3.5 h-3.5 shrink-0 text-shodh-text-muted" aria-hidden="true" />
              <div className="min-w-0 flex-1 flex flex-col">
                <span className="text-caption font-medium text-shodh-text truncate">{tr('shell.systemStatusStrip.aiCodingSessions')}</span>
                <span className="text-caption text-shodh-text-muted tabular-nums">{recallRunText(status.recall)}</span>
              </div>
              <button type="button" className={SMALL_BUTTON} onClick={() => onCancel(status.recall?.sourceId ?? 'recall')} aria-label={tr('shell.systemStatusStrip.stopIndexingCodingSessions')}>
                <X className="w-3.5 h-3.5" aria-hidden="true" />
                {tr('shell.systemStatusStrip.stop')}
              </button>
            </div>
          )}
          <div className="flex flex-wrap gap-1.5 pt-0.5">
            <button
              type="button"
              className={SMALL_BUTTON}
              onClick={() => onPause(!paused)}
              aria-keyshortcuts={ariaKeyShortcuts('toggleIndexingPause', IS_MAC)}
            >
              {paused ? <Play className="w-3.5 h-3.5" aria-hidden="true" /> : <Pause className="w-3.5 h-3.5" aria-hidden="true" />}
              {paused ? 'Resume indexing' : 'Pause indexing'}
              <Kbd shortcut="toggleIndexingPause" className="ms-1" />
            </button>
            <button type="button" className={SMALL_BUTTON} onClick={onOpenLibrary}>
              <ListOrdered className="w-3.5 h-3.5" aria-hidden="true" />
              {tr('shell.systemStatusStrip.openLibrary')}
            </button>
          </div>
          {paused && (
            <p className="m-0 text-caption text-shodh-text-muted">{tr('shell.systemStatusStrip.pausedIndexingStaysPausedAfter')}</p>
          )}
        </PartRow>
      </ul>
    </>
  );
}

function panelPosition(button: HTMLElement, collapsed: boolean): React.CSSProperties {
  const rect = button.getBoundingClientRect();
  return collapsed
    ? { left: rect.right + PANEL_GAP, bottom: Math.max(PANEL_GAP, window.innerHeight - rect.bottom) }
    : { left: rect.left, bottom: window.innerHeight - rect.top + PANEL_GAP };
}

export function SystemStatusStrip({
  jobs,
  collapsed,
  onOpenLibrary,
}: {
  jobs: readonly StripJob[];
  collapsed: boolean;
  onOpenLibrary: () => void;
}) {
  const system = useSystemStatusContext();
  const [open, setOpen] = useState(false);
  const [position, setPosition] = useState<React.CSSProperties | null>(null);
  const rootRef = useRef<HTMLDivElement>(null);
  const buttonRef = useRef<HTMLButtonElement>(null);
  const panelRef = useRef<HTMLElement>(null);
  const panelId = useId();
  const headingId = useId();

  const [highlight, setHighlight] = useState<string | null>(null);
  const status = system?.status ?? null;
  const refresh = system?.refresh;
  const setPausedTo = system?.setPaused;
  const progress = system?.progress ?? {};
  const search = searchSummary(status);
  const paused = status?.indexingPaused ?? false;

  // The assistant read or changed a part (system_status, pause, resume, cancel): the panel
  // opens on it, through the same gate as every navigation (held while the user types),
  // and without taking the focus: the user keeps typing where they were.
  const openedByAssistant = useRef(false);
  useNavigationTarget('status', target => {
    openedByAssistant.current = true;
    setHighlight(target.part);
    setOpen(true);
  });

  // The registry's shortcuts: open the panel, pause or resume indexing.
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.defaultPrevented) return;
      if (matchesShortcut(e, 'openSystemStatus')) {
        e.preventDefault();
        setHighlight(null);
        setOpen(o => !o);
      } else if (matchesShortcut(e, 'toggleIndexingPause') && setPausedTo) {
        e.preventDefault();
        setPausedTo(!paused).catch(error =>
          notify.error(paused ? 'Could not resume indexing' : 'Could not pause indexing', {
            description: errorText(error),
          }),
        );
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [paused, setPausedTo]);

  // The highlight fades after a few seconds.
  useEffect(() => {
    if (!highlight) return;
    const timer = window.setTimeout(() => setHighlight(null), 6000);
    return () => window.clearTimeout(timer);
  }, [highlight]);

  // Read again when opened; closed by a click outside.
  useEffect(() => {
    if (!open) return;
    refresh?.();
    const onDown = (e: MouseEvent) => {
      const target = e.target as Node;
      if (rootRef.current?.contains(target) || panelRef.current?.contains(target)) return;
      setOpen(false);
    };
    document.addEventListener('mousedown', onDown);
    return () => document.removeEventListener('mousedown', onDown);
  }, [open, refresh]);

  useEffect(() => {
    if (!open) {
      setPosition(null);
      return;
    }
    const place = () => {
      if (buttonRef.current) setPosition(panelPosition(buttonRef.current, collapsed));
    };
    place();
    window.addEventListener('resize', place);
    return () => window.removeEventListener('resize', place);
  }, [open, collapsed]);

  const shown = open && position !== null;
  useEffect(() => {
    if (!open) openedByAssistant.current = false;
  }, [open]);
  // Opened by the user (click or shortcut): the focus moves into the panel. Opened by the
  // assistant: it stays where the user is.
  useEffect(() => {
    if (shown && !openedByAssistant.current) panelRef.current?.querySelector<HTMLElement>('button, summary, input')?.focus();
  }, [shown]);

  const close = (refocus: boolean) => {
    setOpen(false);
    if (refocus) buttonRef.current?.focus();
  };

  const run = useCallback(async (what: string, action: () => Promise<unknown>) => {
    try {
      await action();
    } catch (error) {
      notify.error(`Could not ${what}`, { description: errorText(error) });
    }
  }, []);

  const onPause = (next: boolean) =>
    void run(next ? 'pause indexing' : 'resume indexing', () => system?.setPaused(next) ?? Promise.resolve());
  const onCancel = (sourceId?: string) =>
    void run('cancel indexing', () => system?.cancel(sourceId) ?? Promise.resolve());
  const onUseGpu = (useGpu: boolean) =>
    void run(useGpu ? 'use the graphics card' : 'switch search to the processor', () => system?.setUseGpu(useGpu) ?? Promise.resolve());
  const onModelSwitch = (action: SwitchAction) => {
    switch (action) {
      case 'start':
      case 'continue':
      case 'retry':
        void run('re-index the library', () => system?.startModelSwitch() ?? Promise.resolve());
        break;
      case 'stop':
        void run('stop re-indexing', () => system?.stopModelSwitch() ?? Promise.resolve());
        break;
      case 'discard':
        void run('discard the re-index', () => system?.cancelModelSwitch() ?? Promise.resolve());
        break;
      case 'restart':
      case 'retryRestart':
        void run('restart Shodh', () => system?.restartForModelSwitch() ?? Promise.resolve());
        break;
    }
  };
  const switchView = modelSwitchView(status);
  const switchBusy = status?.modelSwitch.phase === 'building' || status?.modelSwitch.phase === 'downloading';

  const job = jobs[0] ?? null;
  const jobProgress = job ? progress[job.id] : undefined;
  const percent = job ? Math.max(0, Math.min(100, Math.round(job.progress ?? 0))) : 0;
  const running = Math.max(status?.running.length ?? 0, jobs.length) + (status?.codeMaps.length ?? 0) + (status?.recall ? 1 : 0);
  const codeMap = status?.codeMaps[0] ?? null;
  const codeMapPercent = codeMap && codeMap.total > 0 ? Math.max(0, Math.min(100, Math.round((codeMap.done / codeMap.total) * 100))) : 0;
  // Shown in the strip only while it indexes sessions (a look that finds nothing new is brief).
  const recallRun = status?.recall && status.recall.total > 0 ? status.recall : null;
  const recallPercent = recallRun ? Math.max(0, Math.min(100, Math.round((recallRun.done / recallRun.total) * 100))) : 0;
  const stripLabel = `System status. Search: ${search.sentence}${job || paused ? ` ${indexingText(status, running)}.` : ''}`;
  const SearchIcon = status?.search?.accelerator === 'cpu' ? Cpu : Gauge;

  return (
    <div ref={rootRef} className={cn('flex flex-col gap-1', !collapsed && 'w-full min-w-0')}>
      <button
        ref={buttonRef}
        type="button"
        onClick={() => setOpen(o => !o)}
        aria-expanded={open}
        aria-controls={open ? panelId : undefined}
        aria-label={stripLabel}
        aria-keyshortcuts={ariaKeyShortcuts('openSystemStatus', IS_MAC)}
        title={withShortcut(search.sentence, 'openSystemStatus', IS_MAC)}
        className={cn(
          collapsed
            ? 'relative w-10 h-10 rounded-[10px] inline-flex items-center justify-center hover:bg-shodh-raised transition-colors duration-micro'
            : 'flex flex-wrap items-center gap-x-2 gap-y-0.5 min-h-8 w-full px-3 py-1.5 rounded-[10px] border border-shodh-border text-start hover:bg-shodh-raised transition-colors duration-micro min-w-0',
          FOCUS_RING,
        )}
      >
        <SearchIcon className="w-4 h-4 shrink-0 text-shodh-text-muted" aria-hidden="true" />
        {!collapsed && (
          <span className="flex-1 min-w-0 truncate text-caption font-medium text-shodh-text-secondary">{tr('shell.systemStatusStrip.search')}{search.short}</span>
        )}
        <ToneDot tone={search.tone} className={collapsed ? 'absolute top-1.5 end-1.5' : undefined} />
      </button>

      {/* A pause is shown even with nothing waiting: it is kept across restarts. */}
      {paused && !job && !codeMap && !recallRun && !collapsed && (
        <div className="flex items-center gap-1 px-1">
          <span className="min-w-0 flex-1 flex items-center gap-1.5 text-caption font-semibold text-shodh-text">
            <Pause className="w-3.5 h-3.5 shrink-0 text-shodh-warning" aria-hidden="true" />
            {tr('shell.systemStatusStrip.indexingPaused')}
          </span>
          <button
            type="button"
            className={ICON_BUTTON}
            onClick={() => onPause(false)}
            aria-label={tr('shell.systemStatusStrip.resumeIndexing')}
            aria-keyshortcuts={ariaKeyShortcuts('toggleIndexingPause', IS_MAC)}
            title={withShortcut('Resume indexing', 'toggleIndexingPause', IS_MAC)}
          >
            <Play className="w-3.5 h-3.5" aria-hidden="true" />
          </button>
        </div>
      )}
      {paused && collapsed && (
        <button
          type="button"
          className={ICON_BUTTON}
          onClick={() => onPause(false)}
          aria-label={tr('shell.systemStatusStrip.indexingPausedResumeIndexing')}
          title={withShortcut('Indexing paused. Resume indexing', 'toggleIndexingPause', IS_MAC)}
        >
          <Pause className="w-3.5 h-3.5 text-shodh-warning" aria-hidden="true" />
        </button>
      )}
      {job && !collapsed && (
        <div className="flex flex-col gap-1 px-1">
          <div className="flex items-center gap-1">
            <button
              type="button"
              onClick={onOpenLibrary}
              aria-label={`Indexing ${job.name}: ${jobDetail(job, jobProgress)}. Open Library`}
              className={cn('min-w-0 flex-1 flex flex-col text-start rounded-sm', FOCUS_RING)}
            >
              <span className="text-caption font-semibold text-shodh-text truncate">
                {paused ? 'Paused: ' : 'Indexing '}
                {job.name}
                {jobs.length > 1 ? ` and ${countOf(jobs.length - 1, 'more', 'more')}` : ''}
              </span>
              <span className="text-caption text-shodh-text-faint tabular-nums truncate">{jobDetail(job, jobProgress)}</span>
            </button>
            <button
              type="button"
              className={ICON_BUTTON}
              onClick={() => onPause(!paused)}
              aria-label={paused ? 'Resume indexing' : 'Pause indexing'}
              aria-keyshortcuts={ariaKeyShortcuts('toggleIndexingPause', IS_MAC)}
              title={withShortcut(paused ? 'Resume indexing' : 'Pause indexing', 'toggleIndexingPause', IS_MAC)}
            >
              {paused ? <Play className="w-3.5 h-3.5" aria-hidden="true" /> : <Pause className="w-3.5 h-3.5" aria-hidden="true" />}
            </button>
            <button
              type="button"
              className={ICON_BUTTON}
              onClick={() => onCancel(job.id)}
              aria-label={`Cancel indexing ${job.name}`}
              title={tr('shell.systemStatusStrip.cancelIndexing')}
            >
              <X className="w-3.5 h-3.5" aria-hidden="true" />
            </button>
          </div>
          <div
            role="progressbar"
            aria-label={`Indexing ${job.name}`}
            aria-valuemin={0}
            aria-valuemax={100}
            aria-valuenow={percent}
            className="h-[3px] rounded-[3px] bg-shodh-border overflow-hidden"
          >
            <div
              className={cn('h-full origin-left transition-transform duration-panel ease-standard', paused ? 'bg-shodh-text-faint' : 'bg-shodh-warning')}
              style={{ transform: `scaleX(${percent / 100})` }}
            />
          </div>
        </div>
      )}

      {/* A Code project's code map being built, when no folder is shown above. */}
      {codeMap && !job && !collapsed && (
        <div className="flex flex-col gap-1 px-1">
          <div className="flex items-center gap-1">
            <button
              type="button"
              onClick={() => setOpen(true)}
              aria-label={`${paused ? 'Paused: code map of' : 'Building the code map of'} ${codeMap.name}: ${codeMapRunText(codeMap)}. Open System status`}
              className={cn('min-w-0 flex-1 flex flex-col text-start rounded-sm', FOCUS_RING)}
            >
              <span className="text-caption font-semibold text-shodh-text truncate flex items-center gap-1.5">
                <Network className="w-3.5 h-3.5 shrink-0" aria-hidden="true" />
                {paused ? 'Paused: code map of ' : 'Code map of '}
                {codeMap.name}
              </span>
              <span className="text-caption text-shodh-text-faint tabular-nums truncate">{codeMapRunText(codeMap)}</span>
            </button>
            <button
              type="button"
              className={ICON_BUTTON}
              onClick={() => onPause(!paused)}
              aria-label={paused ? 'Resume indexing' : 'Pause indexing'}
              aria-keyshortcuts={ariaKeyShortcuts('toggleIndexingPause', IS_MAC)}
              title={withShortcut(paused ? 'Resume indexing' : 'Pause indexing', 'toggleIndexingPause', IS_MAC)}
            >
              {paused ? <Play className="w-3.5 h-3.5" aria-hidden="true" /> : <Pause className="w-3.5 h-3.5" aria-hidden="true" />}
            </button>
            <button
              type="button"
              className={ICON_BUTTON}
              onClick={() => onCancel(codeMap.sourceId)}
              aria-label={`Stop the code map of ${codeMap.name}`}
              title={tr('shell.systemStatusStrip.stopTheCodeMapWhat')}
            >
              <X className="w-3.5 h-3.5" aria-hidden="true" />
            </button>
          </div>
          <div
            role="progressbar"
            aria-label={`Code map of ${codeMap.name}`}
            aria-valuemin={0}
            aria-valuemax={100}
            aria-valuenow={codeMapPercent}
            className="h-[3px] rounded-[3px] bg-shodh-border overflow-hidden"
          >
            <div
              className={cn('h-full origin-left transition-transform duration-panel ease-standard', paused ? 'bg-shodh-text-faint' : 'bg-shodh-accent')}
              style={{ transform: `scaleX(${codeMapPercent / 100})` }}
            />
          </div>
        </div>
      )}

      {/* Recall indexing coding sessions, when no folder or code map is shown above. */}
      {recallRun && !job && !codeMap && !collapsed && (
        <div className="flex flex-col gap-1 px-1">
          <div className="flex items-center gap-1">
            <button
              type="button"
              onClick={() => setOpen(true)}
              aria-label={`${paused ? 'Paused: coding sessions' : 'Indexing coding sessions'}: ${recallRunText(recallRun)}. Open System status`}
              className={cn('min-w-0 flex-1 flex flex-col text-start rounded-sm', FOCUS_RING)}
            >
              <span className="text-caption font-semibold text-shodh-text truncate flex items-center gap-1.5">
                <History className="w-3.5 h-3.5 shrink-0" aria-hidden="true" />
                {paused ? 'Paused: coding sessions' : 'Coding sessions'}
              </span>
              <span className="text-caption text-shodh-text-faint tabular-nums truncate">{recallRunText(recallRun)}</span>
            </button>
            <button
              type="button"
              className={ICON_BUTTON}
              onClick={() => onPause(!paused)}
              aria-label={paused ? 'Resume indexing' : 'Pause indexing'}
              aria-keyshortcuts={ariaKeyShortcuts('toggleIndexingPause', IS_MAC)}
              title={withShortcut(paused ? 'Resume indexing' : 'Pause indexing', 'toggleIndexingPause', IS_MAC)}
            >
              {paused ? <Play className="w-3.5 h-3.5" aria-hidden="true" /> : <Pause className="w-3.5 h-3.5" aria-hidden="true" />}
            </button>
            <button
              type="button"
              className={ICON_BUTTON}
              onClick={() => onCancel(recallRun.sourceId)}
              aria-label={tr('shell.systemStatusStrip.stopIndexingCodingSessions')}
              title={tr('shell.systemStatusStrip.stopIndexingCodingSessionsWhat')}
            >
              <X className="w-3.5 h-3.5" aria-hidden="true" />
            </button>
          </div>
          <div
            role="progressbar"
            aria-label={tr('shell.systemStatusStrip.codingSessionsIndexed')}
            aria-valuemin={0}
            aria-valuemax={100}
            aria-valuenow={recallPercent}
            className="h-[3px] rounded-[3px] bg-shodh-border overflow-hidden"
          >
            <div
              className={cn('h-full origin-left transition-transform duration-panel ease-standard', paused ? 'bg-shodh-text-faint' : 'bg-shodh-accent')}
              style={{ transform: `scaleX(${recallPercent / 100})` }}
            />
          </div>
        </div>
      )}

      {/* Re-indexing for faster search, when no folder is shown above: its progress, or the restart it waits for. */}
      {switchView && !job && !codeMap && !collapsed && (switchBusy || status?.modelSwitch.phase === 'ready' || status?.modelSwitch.finishFailed) && (
        <div className="flex items-center gap-1 px-1">
          <button
            type="button"
            onClick={() => setOpen(true)}
            aria-label={`${switchView.title}. ${switchView.detail ?? ''} Open System status`}
            className={cn('min-w-0 flex-1 flex flex-col text-start rounded-sm', FOCUS_RING)}
          >
            <span className="text-caption font-semibold text-shodh-text truncate">{switchView.title}</span>
            {switchView.detail && (
              <span className="text-caption text-shodh-text-faint tabular-nums truncate">{switchView.detail}</span>
            )}
          </button>
          {switchBusy && (
            <button
              type="button"
              className={ICON_BUTTON}
              onClick={() => onModelSwitch('stop')}
              aria-label={`Stop: ${switchView.title}. The work is kept for Continue.`}
              title={tr('shell.systemStatusStrip.stopReIndexingTheWork')}
            >
              <Pause className="w-3.5 h-3.5" aria-hidden="true" />
            </button>
          )}
        </div>
      )}

      {open && position && createPortal(
        <section
          ref={panelRef}
          id={panelId}
          aria-labelledby={headingId}
          onKeyDown={e => {
            if (e.key === 'Escape') {
              e.preventDefault();
              close(true);
            }
          }}
          style={position}
          className="fixed z-50 w-[380px] max-w-[calc(100vw-24px)] rounded-xl border border-shodh-border bg-shodh-surface shadow-lg overflow-hidden"
        >
          <header className="flex items-center justify-between gap-2 px-3.5 py-2.5 border-b border-shodh-border-subtle">
            <h2 id={headingId} className="m-0 text-small font-semibold text-shodh-text">{tr('shell.systemStatusStrip.systemStatus')}</h2>
            <button type="button" className={SMALL_BUTTON} onClick={() => close(true)} aria-keyshortcuts={ariaKeyShortcuts('openSystemStatus', IS_MAC)}>
              <X className="w-3.5 h-3.5" aria-hidden="true" />
              {tr('shell.systemStatusStrip.close')}
              <Kbd shortcut="openSystemStatus" className="ms-1" />
            </button>
          </header>
          <SystemStatusPanel
            status={status}
            jobs={jobs}
            progress={progress}
            onPause={onPause}
            onCancel={onCancel}
            onUseGpu={onUseGpu}
            onModelSwitch={onModelSwitch}
            highlight={highlight}
            onOpenLibrary={() => {
              close(false);
              onOpenLibrary();
            }}
          />
        </section>,
        document.body,
      )}
    </div>
  );
}

export default SystemStatusStrip;
