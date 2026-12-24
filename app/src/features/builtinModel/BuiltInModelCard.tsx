import { useId, useState } from 'react';
import { ask, open as pickFile } from '@tauri-apps/plugin-dialog';
import { openUrl } from '@tauri-apps/plugin-opener';
import { AlertTriangle, CheckCircle2, ChevronRight, Loader2, Trash2 } from 'lucide-react';
import { cn } from '../../lib/utils';
import { notify } from '../../lib/notify';
import { tr } from '../../i18n/tr';
import { formatNumber } from '../../i18n/format';
import { BUTTON, FOCUS_RING, PRIMARY_BUTTON } from '../modelPicker/controls';
import { useRuntimeSetup } from '../setup/RuntimeSetupContext';
import { builtInModels, useBuiltInModels } from './builtinApi';
import type { BuiltInStatus, DownloadProgress, ModelEntry, ModelState } from './builtinCard';
import { cardView, gigabytes, percent } from './builtinCard';

/** The card, for the launch tour (`launch_probe.rs`). */
export const BUILT_IN_CARD = 'built-in-model-card';

const size = (bytes: number) => gigabytes(bytes, formatNumber);

/** The button that makes a model answer, by its state; null when there is nothing to do. */
function actionLabel(state: ModelState): string | null {
  switch (state.kind) {
    case 'absent':
    case 'engineMissing':
      return tr('settings.builtInModel.download');
    case 'partial':
      return tr('settings.builtInModel.resume');
    case 'downloaded':
      return tr('settings.builtInModel.use');
    case 'failed':
      return tr('settings.builtInModel.tryAgain');
    default:
      return null;
  }
}

/** Something runs for the model that can be stopped. */
const working = (state: ModelState): state is Extract<ModelState, { stopping: boolean }> => state.kind === 'downloading' || state.kind === 'runtime' || state.kind === 'starting' || state.kind === 'reading';

function StopButton({ stopping }: { stopping: boolean }) {
  return (
    <button type="button" className={BUTTON} disabled={stopping} onClick={() => void builtInModels.stop()}>
      {tr('settings.builtInModel.stop')}
    </button>
  );
}

/** Whether the model can be deleted (an own file: taken off the list) in this state. */
function removable(entry: ModelEntry): boolean {
  if (working(entry.state)) return false;
  return entry.own !== null || entry.offered?.onDisk.kind !== 'no';
}

async function pickOwnFile(onRuntime: () => void) {
  let path: unknown;
  try {
    path = await pickFile({ multiple: false, title: tr('settings.builtInModel.chooseFile'), filters: [{ name: 'GGUF', extensions: ['gguf'] }] });
  } catch (error) {
    notify.error(tr('settings.builtInModel.pickerFailed'), { description: String(error) });
    return;
  }
  if (typeof path === 'string' && path) await builtInModels.addFile(path, onRuntime);
}

async function removeModel(entry: ModelEntry) {
  if (entry.offered) {
    const confirmed = await ask(tr('settings.builtInModel.deleteQuestion', { name: entry.name }), {
      title: tr('settings.builtInModel.delete'),
      kind: 'warning',
      okLabel: tr('settings.builtInModel.delete'),
      cancelLabel: tr('settings.builtInModel.keep'),
    });
    if (!confirmed) return;
  }
  await builtInModels.remove(entry.id);
}

function RemoveButton({ entry, disabled }: { entry: ModelEntry; disabled: boolean }) {
  const label = entry.offered ? tr('settings.builtInModel.deleteNamed', { name: entry.name }) : tr('settings.builtInModel.removeNamed', { name: entry.name });
  return (
    <button
      type="button"
      aria-label={label}
      title={label}
      disabled={disabled}
      onClick={() => void removeModel(entry)}
      className={cn(
        'w-8 h-8 shrink-0 inline-flex items-center justify-center rounded-lg text-shodh-text-muted hover:text-shodh-text hover:bg-shodh-raised disabled:opacity-50 disabled:pointer-events-none',
        FOCUS_RING,
      )}
    >
      <Trash2 className="w-4 h-4" aria-hidden="true" />
    </button>
  );
}

/** Size, memory and licence of an offered model; the path of an own file. */
function Facts({ entry }: { entry: ModelEntry }) {
  const { offered, own } = entry;
  if (!offered) return <span className="break-all">{own?.path}</span>;
  return (
    <span className="flex flex-wrap items-center gap-x-1.5">
      <span>{size(offered.sizeBytes)}</span>
      <span aria-hidden="true">·</span>
      <span>{tr('settings.builtInModel.memory', { gb: offered.memoryGb })}</span>
      <span aria-hidden="true">·</span>
      <button
        type="button"
        title={tr('settings.builtInModel.modelPage')}
        onClick={() => void openUrl(offered.page).catch(e => notify.error(tr('settings.builtInModel.linkFailed'), { description: String(e) }))}
        className={cn('min-h-6 rounded underline underline-offset-2 whitespace-nowrap hover:text-shodh-text', FOCUS_RING)}
      >
        {offered.license}
      </button>
    </span>
  );
}

/** A step's name, how far it is in words, and its bar. */
function Bar({ label, step, detail, done }: { label: string; step: string; detail: string | null; done: number }) {
  return (
    <div className="flex flex-col gap-1.5">
      <div className="flex items-center justify-between gap-3 text-small text-shodh-text-secondary">
        <span role="status">{step}</span>
        {detail && <span className="tabular-nums">{detail}</span>}
      </div>
      <div role="progressbar" aria-label={label} aria-valuemin={0} aria-valuemax={100} aria-valuenow={done} className="h-2 rounded-full bg-shodh-raised-2 overflow-hidden">
        <div className="h-full rounded-full bg-shodh-accent transition-[width] duration-micro" style={{ width: `${done}%` }} />
      </div>
    </div>
  );
}

function DownloadBar({ name, progress, stopping }: { name: string; progress: DownloadProgress | null; stopping: boolean }) {
  const step = stopping
    ? tr('settings.builtInModel.stopping')
    : progress?.step === 'unpacking'
      ? tr('settings.builtInModel.unpacking')
      : progress?.step === 'downloading'
        ? tr('settings.builtInModel.downloading')
        : progress?.step === 'waiting'
          ? tr('settings.builtInModel.reconnecting')
          : tr('settings.builtInModel.checking');
  return (
    <Bar
      label={tr('settings.builtInModel.downloadOf', { name })}
      step={step}
      detail={progress && progress.total > 0 ? tr('settings.builtInModel.sizeOf', { done: size(progress.bytes), total: size(progress.total) }) : null}
      done={percent(progress)}
    />
  );
}

/** The state in words, where it is not a button or a progress bar. */
function StateLine({ entry, graphicsFailure }: { entry: ModelEntry; graphicsFailure: string | null }) {
  const { state } = entry;
  switch (state.kind) {
    case 'downloading':
      return <DownloadBar name={entry.name} progress={state.progress} stopping={state.stopping} />;
    case 'runtime':
      return (
        <Bar
          label={tr('settings.builtInModel.runtime')}
          step={tr(state.stopping ? 'settings.builtInModel.stopping' : state.waiting ? 'settings.builtInModel.reconnecting' : 'settings.builtInModel.runtime')}
          detail={state.total > 0 ? tr('settings.builtInModel.percent', { done: percent(state) }) : null}
          done={percent(state)}
        />
      );
    case 'reading': {
      const done = percent({ bytes: state.progress, total: 1 });
      return (
        <Bar
          label={tr('settings.builtInModel.preparing')}
          step={state.stopping ? tr('settings.builtInModel.stopping') : tr('settings.builtInModel.preparing')}
          detail={tr('settings.builtInModel.percent', { done })}
          done={done}
        />
      );
    }
    case 'engineMissing':
      return <Failure reason={tr('settings.builtInModel.engineMissing')} />;
    case 'partial':
      return (
        <p role="status" className="m-0 text-small text-shodh-text-secondary">
          {tr('settings.builtInModel.sizeOf', { done: size(state.bytes), total: size(entry.offered?.sizeBytes ?? state.bytes) })}
        </p>
      );
    case 'starting':
      return (
        <p role="status" className="m-0 flex items-center gap-2 text-small text-shodh-text-secondary">
          <Loader2 className="w-4 h-4 animate-spin motion-reduce:animate-none" aria-hidden="true" />
          {state.stopping
            ? tr('settings.builtInModel.stopping')
            : state.step === 'comparing'
              ? tr('settings.builtInModel.comparing')
              : tr('settings.builtInModel.starting')}
        </p>
      );
    case 'ready':
      return (
        <p role="status" className="m-0 flex flex-wrap items-center gap-2 text-small text-shodh-text">
          <CheckCircle2 className="w-4 h-4 text-shodh-success" aria-hidden="true" />
          {tr('settings.builtInModel.ready')}
          {state.processor === 'graphics' && <span className="text-shodh-text-muted">{tr('settings.builtInModel.graphicsCard')}</span>}
          {state.processor === 'cpu' && (
            <span className="text-shodh-text-muted" title={graphicsFailure ?? undefined}>
              {graphicsFailure ? tr('settings.builtInModel.cpuAfterGraphics') : tr('settings.builtInModel.cpu')}
            </span>
          )}
        </p>
      );
    case 'failed':
      return <Failure reason={state.reason} />;
    case 'missing':
      return <Failure reason={tr('settings.builtInModel.fileMissing')} />;
    default:
      return null;
  }
}

function Failure({ reason }: { reason: string }) {
  return (
    <p role="alert" className="m-0 flex items-start gap-2 text-small text-shodh-error">
      <AlertTriangle className="w-4 h-4 mt-0.5 shrink-0" aria-hidden="true" />
      <span className="min-w-0 break-words">{reason}</span>
    </p>
  );
}

function MainModel({ entry, busy, graphicsFailure, onUse, onMeasure }: { entry: ModelEntry; busy: boolean; graphicsFailure: string | null; onUse: (id: string) => void; onMeasure: (id: string) => void }) {
  const action = actionLabel(entry.state);
  const { state } = entry;
  return (
    <div className="flex flex-col gap-3">
      <div className="flex flex-wrap items-center gap-3">
        <div className="flex-1 min-w-[12rem] flex flex-col gap-0.5">
          <span className="flex flex-wrap items-center gap-2">
            <span className="text-body font-semibold text-shodh-text">{entry.name}</span>
            {entry.recommended && (
              <span className="px-2 py-0.5 rounded-md bg-shodh-accent-soft text-caption text-shodh-accent-text whitespace-nowrap">
                {tr('settings.builtInModel.recommended')}
              </span>
            )}
          </span>
          <span className="text-small text-shodh-text-muted">
            <Facts entry={entry} />
          </span>
        </div>
        {action && (
          <button type="button" className={PRIMARY_BUTTON} disabled={busy} onClick={() => onUse(entry.id)}>
            {action}
          </button>
        )}
        {working(state) && entry.stoppable && <StopButton stopping={state.stopping} />}
        {state.kind === 'ready' && entry.measured && (
          <button type="button" className={BUTTON} disabled={busy} title={tr('settings.builtInModel.measureAgainHint')} onClick={() => onMeasure(entry.id)}>
            {tr('settings.builtInModel.measureAgain')}
          </button>
        )}
        {removable(entry) && <RemoveButton entry={entry} disabled={busy} />}
      </div>
      <StateLine entry={entry} graphicsFailure={graphicsFailure} />
    </div>
  );
}

function OtherModel({ entry, busy, graphicsFailure, onUse }: { entry: ModelEntry; busy: boolean; graphicsFailure: string | null; onUse: (id: string) => void }) {
  const action = actionLabel(entry.state);
  const tooBig = entry.offered !== null && !entry.offered.fits;
  return (
    <li className="flex flex-wrap items-center gap-3 py-2.5">
      <div className="flex-1 min-w-[12rem] flex flex-col gap-0.5">
        <span className="text-small font-medium text-shodh-text">{entry.name}</span>
        <span className="text-caption text-shodh-text-muted">
          <Facts entry={entry} />
        </span>
        {entry.state.kind !== 'partial' && <StateLine entry={entry} graphicsFailure={graphicsFailure} />}
      </div>
      {tooBig ? (
        <span className="text-caption text-shodh-text-muted">{tr('settings.builtInModel.tooBig')}</span>
      ) : (
        action && (
          <button type="button" className={BUTTON} disabled={busy} aria-label={`${action}: ${entry.name}`} onClick={() => onUse(entry.id)}>
            {action}
          </button>
        )
      )}
      {removable(entry) && <RemoveButton entry={entry} disabled={busy} />}
    </li>
  );
}

function Loaded({ status, view }: { status: BuiltInStatus; view: ReturnType<typeof cardView> }) {
  const [open, setOpen] = useState(false);
  const listId = useId();
  // The card installs the agent runtime with the model: the rest of the app hears of it.
  const { setInstalled } = useRuntimeSetup();
  const onRuntime = () => setInstalled(true);
  const onUse = (id: string) => void builtInModels.use(id, onRuntime);
  const onMeasure = (id: string) => void builtInModels.measureAgain(id, onRuntime);
  const { main, shown, others, engine, busy, failure } = view;
  const row = (entry: ModelEntry) => <OtherModel key={entry.id} entry={entry} busy={busy} graphicsFailure={status.graphicsFailure} onUse={onUse} />;
  return (
    <>
      {main ? (
        <MainModel entry={main} busy={busy} graphicsFailure={status.graphicsFailure} onUse={onUse} onMeasure={onMeasure} />
      ) : (
        <p role="status" className="m-0 text-small text-shodh-text-secondary">
          {tr('settings.builtInModel.needsMemory', { gb: Math.min(...status.models.map(m => m.memoryGb)) })}
        </p>
      )}
      {engine && (
        <div className="flex items-end gap-3">
          <div className="flex-1 min-w-0">
            <DownloadBar name={tr('settings.builtInModel.engine')} progress={engine.progress} stopping={engine.stopping} />
          </div>
          <StopButton stopping={engine.stopping} />
        </div>
      )}
      {shown.length > 0 && <ul className="m-0 p-0 list-none divide-y divide-shodh-border-subtle">{shown.map(row)}</ul>}
      {failure && <Failure reason={failure} />}
      <div className="flex flex-col">
        <div className="flex flex-wrap items-center gap-2">
          <button
            type="button"
            aria-expanded={open}
            aria-controls={listId}
            onClick={() => setOpen(o => !o)}
            className={cn('h-8 inline-flex items-center gap-1.5 pe-2 rounded-lg text-small text-shodh-text-secondary whitespace-nowrap hover:text-shodh-text', FOCUS_RING)}
          >
            <ChevronRight className={cn('w-4 h-4 transition-transform duration-micro', open && 'rotate-90')} aria-hidden="true" />
            {tr('settings.builtInModel.otherModels')}
          </button>
        </div>
        <div id={listId} hidden={!open}>
          <ul className="m-0 p-0 list-none divide-y divide-shodh-border-subtle">
            {others.map(row)}
          </ul>
          <button type="button" className={cn(BUTTON, 'mt-2')} disabled={busy} title={tr('settings.builtInModel.chooseFileHint')} onClick={() => void pickOwnFile(onRuntime)}>
            {tr('settings.builtInModel.chooseFile')}
          </button>
        </div>
      </div>
    </>
  );
}

/**
 * Built-in models: one recommended model, one button, and every step of getting it ready.
 * Settings → Models shows it first, and the first-run setup offers it.
 */
export function BuiltInModelCard({ className }: { className?: string }) {
  const { status, request, loadError } = useBuiltInModels();
  const headingId = useId();
  if (status && !status.supported) return null;
  return (
    <section data-testid={BUILT_IN_CARD} data-connect-target="builtin" aria-labelledby={headingId} className={cn('flex flex-col gap-4', className)}>
      <h3 id={headingId} className="m-0 text-body-lg font-semibold text-shodh-text">
        {tr('settings.builtInModel.title')}
      </h3>
      {status ? (
        <Loaded status={status} view={cardView(status, request)} />
      ) : loadError ? (
        <div className="flex flex-wrap items-center gap-3">
          <Failure reason={loadError} />
          <button type="button" className={BUTTON} onClick={() => void builtInModels.reload()}>
            {tr('settings.builtInModel.tryAgain')}
          </button>
        </div>
      ) : (
        <p role="status" className="m-0 text-small text-shodh-text-muted">
          {tr('settings.builtInModel.loading')}
        </p>
      )}
    </section>
  );
}
