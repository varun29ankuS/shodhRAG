/**
 * Built-in models (`builtin_model_commands.rs`): the status the backend sends, and what the
 * card shows for it. No React and no Tauri: the Node tests load it.
 */

export type OnDisk = { kind: 'no' } | { kind: 'part'; bytes: number } | { kind: 'yes' };

export interface OfferedModel {
  id: string;
  name: string;
  license: string;
  page: string;
  sizeBytes: number;
  memoryGb: number;
  fits: boolean;
  onDisk: OnDisk;
}

export interface OwnModel {
  id: string;
  name: string;
  path: string;
  /** The file is where it was. */
  found: boolean;
}

export interface DownloadProgress {
  /** `waiting`: the connection failed and is tried again after a wait. */
  step: 'checking' | 'downloading' | 'waiting' | 'unpacking';
  bytes: number;
  total: number;
}

/** The first start measures the graphics and the processor (`comparing`) and reads what every chat begins with (`reading`). */
export type StartStep = 'loading' | 'comparing' | 'reading';

/** How far the model is with the prompt it reads (0 to 1); `ahead`: before any question. */
export interface Reading {
  progress: number;
  ahead: boolean;
}

export type RunState =
  | { kind: 'stopped' }
  | { kind: 'starting'; model: string; step: StartStep }
  | { kind: 'ready'; model: string; processor: 'graphics' | 'cpu' }
  | { kind: 'failed'; model: string; reason: string };

export interface BuiltInStatus {
  supported: boolean;
  /** The model engine is in place: without it (a new version, a file taken away) no model starts. */
  engineInstalled: boolean;
  recommended: string | null;
  models: OfferedModel[];
  own: OwnModel[];
  download: { model: string | null; progress: DownloadProgress | null } | null;
  run: RunState;
  reading: Reading | null;
  chosen: string | null;
  graphicsFailure: string | null;
  /** The model a card sets up now, in this window or another. */
  settingUp: string | null;
  /** The models whose speed was compared: they can be measured again. */
  measured: string[];
}

/** What the person asked for in this window, while it runs and after it failed. */
export interface BuiltInRequest {
  /** The model being set up now. */
  using: string | null;
  /** The agent runtime's download, which comes first when it is missing. */
  runtime: { bytes: number; total: number; waiting: boolean } | null;
  /** What is running for it is being stopped. */
  stopping: boolean;
  /** Why the last request failed, and the model it was for (none: a picked file). */
  failure: { model: string | null; reason: string } | null;
}

export const NO_REQUEST: BuiltInRequest = { using: null, runtime: null, stopping: false, failure: null };

/** One model's state, as its row or the card shows it. */
export type ModelState =
  | { kind: 'absent' }
  /** An interrupted download: it goes on from here. */
  | { kind: 'partial'; bytes: number }
  | { kind: 'downloaded' }
  /** The model that answers, without the engine it runs in. */
  | { kind: 'engineMissing' }
  /** An own file that is no longer where it was. */
  | { kind: 'missing' }
  | { kind: 'downloading'; progress: DownloadProgress | null; stopping: boolean }
  /** The agent runtime, which gives the model its tools, is downloading. */
  | { kind: 'runtime'; bytes: number; total: number; waiting: boolean; stopping: boolean }
  | { kind: 'starting'; step: StartStep; stopping: boolean }
  /** It reads what every chat begins with, so the first answer is quick. */
  | { kind: 'reading'; progress: number; stopping: boolean }
  /** It answers; `processor` is null while it is unloaded (it starts with the next question). */
  | { kind: 'ready'; processor: 'graphics' | 'cpu' | null }
  | { kind: 'failed'; reason: string };

export interface ModelEntry {
  id: string;
  name: string;
  /** Null for the person's own file. */
  offered: OfferedModel | null;
  own: OwnModel | null;
  recommended: boolean;
  /** A card asked for what runs now, so its Stop ends it; a chat's start is stopped in the chat. */
  stoppable: boolean;
  /** Its speed was compared. */
  measured: boolean;
  state: ModelState;
}

export interface BuiltInCardView {
  /** The one model the card is about; null when this computer can run none of them. */
  main: ModelEntry | null;
  /** Shown below it whatever is open: the model that answers, and every one that failed. */
  shown: ModelEntry[];
  others: ModelEntry[];
  /** The engine downloads for a file of the person's own, asked for before this window loaded. */
  engine: { progress: DownloadProgress | null; stopping: boolean } | null;
  /** A model is being set up: no other can be started. */
  busy: boolean;
  /** A failure that belongs to no model shown (a picked file). */
  failure: string | null;
}

function stateOf(id: string, disk: OnDisk, found: boolean, status: BuiltInStatus, request: BuiltInRequest): ModelState {
  const { run, download } = status;
  if (download && (download.model ?? request.using) === id) {
    return { kind: 'downloading', progress: download.progress, stopping: request.stopping };
  }
  if (request.using === id && request.runtime) return { kind: 'runtime', ...request.runtime, stopping: request.stopping };
  if (run.kind === 'starting' && run.model === id) {
    if (run.step === 'reading') return { kind: 'reading', progress: status.reading?.progress ?? 0, stopping: request.stopping };
    return { kind: 'starting', step: run.step, stopping: request.stopping };
  }
  if (request.using === id) return { kind: 'starting', step: 'loading', stopping: request.stopping };
  if (request.failure?.model === id) return { kind: 'failed', reason: request.failure.reason };
  if (run.kind === 'failed' && run.model === id) return { kind: 'failed', reason: run.reason };
  if (!found) return { kind: 'missing' };
  if (disk.kind === 'part') return { kind: 'partial', bytes: disk.bytes };
  if (disk.kind === 'no') return { kind: 'absent' };
  if (status.chosen === id && !status.engineInstalled) return { kind: 'engineMissing' };
  if (status.chosen === id) return { kind: 'ready', processor: run.kind === 'ready' && run.model === id ? run.processor : null };
  return { kind: 'downloaded' };
}

/** `request` once `status` is known: a failure ends when that model answers after all (a chat starts it too). */
export function settled(status: BuiltInStatus, request: BuiltInRequest): BuiltInRequest {
  const answers = status.run.kind === 'ready' && status.run.model === request.failure?.model && status.chosen === status.run.model;
  return answers ? { ...request, failure: null } : request;
}

/**
 * The card for `status`: the model being set up, else the chosen one, else the one that
 * failed, else the recommended one; every other model below it.
 */
export function cardView(status: BuiltInStatus, request: BuiltInRequest = NO_REQUEST): BuiltInCardView {
  const run = (id: string) => ({
    stoppable: status.download !== null || request.using === id || status.settingUp === id,
    measured: status.measured.includes(id),
  });
  const entries: ModelEntry[] = [
    ...status.models.map(m => ({
      id: m.id,
      name: m.name,
      offered: m,
      own: null,
      recommended: m.id === status.recommended,
      ...run(m.id),
      state: stateOf(m.id, m.onDisk, true, status, request),
    })),
    ...status.own.map(m => ({
      id: m.id,
      name: m.name,
      offered: null,
      own: m,
      recommended: false,
      ...run(m.id),
      state: stateOf(m.id, { kind: 'yes' }, m.found, status, request),
    })),
  ];
  const inState = (...kinds: ModelState['kind'][]) => entries.find(e => kinds.includes(e.state.kind));
  const main =
    inState('downloading', 'runtime') ??
    inState('starting', 'reading') ??
    entries.find(e => e.id === status.chosen) ??
    inState('failed') ??
    entries.find(e => e.recommended) ??
    null;
  const { failure } = request;
  const { download } = status;
  const isShown = (e: ModelEntry) => e.id === status.chosen || e.state.kind === 'failed';
  return {
    main,
    shown: entries.filter(e => e !== main && isShown(e)),
    others: entries.filter(e => e !== main && !isShown(e)),
    engine: download && download.model === null && request.using === null ? { progress: download.progress, stopping: request.stopping } : null,
    busy: request.using !== null || status.download !== null || status.run.kind === 'starting',
    failure: failure && !entries.some(e => e.state.kind === 'failed' && e.id === failure.model) ? failure.reason : null,
  };
}

/** `4.7 GB`, as the backend and the model pages write sizes. */
export function gigabytes(bytes: number, format: (n: number) => string): string {
  return `${format(Math.round(bytes / 1e8) / 10)} GB`;
}

/** What a chat of a built-in model waits for. */
export type ChatWait = { kind: 'comparing' } | { kind: 'reading'; percent: number };

/** What the chat waits for, when its `model` is a built-in one; null when it waits for none, or its model is not known. */
export function chatWait(run: RunState | null, reading: Reading | null, model: string | null): ChatWait | null {
  if (!model?.startsWith('shodh-builtin/')) return null;
  if (run?.kind === 'starting' && run.step === 'comparing') return { kind: 'comparing' };
  return reading && { kind: 'reading', percent: percent({ bytes: reading.progress, total: 1 }) };
}

/** How far a download is, 0 to 100. */
export function percent(progress: { bytes: number; total: number } | null): number {
  if (!progress || progress.total <= 0) return 0;
  return Math.min(100, Math.max(0, Math.floor((progress.bytes / progress.total) * 100)));
}
