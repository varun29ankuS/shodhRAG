/**
 * Built-in models: the commands (`builtin_model_commands.rs`) and the one state every card on
 * screen reads (Settings → Models, first run). The state outlives the card, so a download
 * that fails while another view is open still says so when the card is back.
 */
import { useEffect, useState, useSyncExternalStore } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { RUNTIME_PROGRESS_EVENT, agentApi } from '../agent/agentApi';
import type { RuntimeProgress } from '../agent/agentApi';
import { announceModelChange } from '../modelPicker/modelApi';
import type { BuiltInRequest, BuiltInStatus, DownloadProgress, Reading } from './builtinCard';
import { NO_REQUEST, settled } from './builtinCard';

const CHANGED_EVENT = 'builtin-model-changed';
const PROGRESS_EVENT = 'builtin-model-progress';
const READING_EVENT = 'builtin-model-reading';

export interface BuiltInState {
  status: BuiltInStatus | null;
  request: BuiltInRequest;
  /** Why the status could not be read. */
  loadError: string | null;
}

let state: BuiltInState = { status: null, request: NO_REQUEST, loadError: null };
/** The launch tour's sample status, shown instead of this computer's (`LaunchProbeHost.tsx`). */
let sample: BuiltInState | null = null;
const listeners = new Set<() => void>();
let reads = 0;
/** The person stopped the request that runs now. */
let stopAsked = false;

function set(next: Partial<BuiltInState>) {
  state = { ...state, ...next };
  listeners.forEach(tell => tell());
}

const subscribe = (tell: () => void) => {
  listeners.add(tell);
  return () => void listeners.delete(tell);
};

/** The reason in an error: a string, an `Error`, or the agent commands' `{ code, message }`. */
function text(error: unknown): string {
  const message = typeof error === 'object' && error !== null ? (error as { message?: unknown }).message : null;
  return typeof message === 'string' ? message : String(error);
}

/** The error of what the person stopped, in this window or another (`agent_session_commands.rs`, `STOPPED`). */
const isStopped = (error: unknown) => typeof error === 'object' && error !== null && (error as { code?: unknown }).code === 'stopped';

async function reload(): Promise<void> {
  // Only the last read counts: an earlier one may answer after it.
  const read = ++reads;
  try {
    const status = await invoke<BuiltInStatus>('builtin_model_status');
    if (read === reads) set({ status, request: settled(status, state.request), loadError: null });
  } catch (error) {
    if (read === reads) set({ loadError: text(error) });
  }
}

/**
 * Download what is missing, start the model and make it answer. The agent runtime comes
 * first: without it no model can answer with tools. `onRuntime` hears that it is there.
 */
async function use(id: string, onRuntime: () => void): Promise<void> {
  if (state.request.using !== null) return;
  stopAsked = false;
  set({ request: { ...NO_REQUEST, using: id } });
  try {
    await agentApi.installRuntime();
    onRuntime();
    if (stopAsked) {
      set({ request: NO_REQUEST });
      return;
    }
    set({ request: { ...state.request, runtime: null } });
    await invoke<BuiltInStatus>('builtin_model_use', { id });
    await reload();
    set({ request: NO_REQUEST });
    announceModelChange();
  } catch (error) {
    const failure = isStopped(error) ? null : { model: id, reason: text(error) };
    await reload();
    set({ request: { ...NO_REQUEST, failure } });
  }
}

/** Stop getting a model ready, at whichever step it is. */
async function stop(): Promise<void> {
  stopAsked = true;
  set({ request: { ...state.request, stopping: true } });
  try {
    await invoke<BuiltInStatus>('builtin_model_stop');
  } catch (error) {
    set({ request: { ...state.request, failure: { model: null, reason: text(error) } } });
  }
  await reload();
  set({ request: { ...state.request, stopping: false } });
}

/** Delete a downloaded model, or take an own file off the list. */
async function remove(id: string): Promise<void> {
  let failure: BuiltInRequest['failure'] = null;
  try {
    await invoke<BuiltInStatus>('builtin_model_delete', { id });
  } catch (error) {
    failure = { model: null, reason: text(error) };
  }
  await reload();
  set({ request: { ...state.request, failure } });
  announceModelChange();
}

/** Add a GGUF file and make it answer. */
async function addFile(path: string, onRuntime: () => void): Promise<void> {
  let id: string;
  try {
    id = await invoke<string>('builtin_model_add_file', { path });
  } catch (error) {
    set({ request: { ...state.request, failure: { model: null, reason: text(error) } } });
    return;
  }
  await reload();
  await use(id, onRuntime);
}

export const builtInModels = { reload, use, stop, remove, addFile };

/** Show a sample status until it is taken away again (null). */
export function showSampleStatus(status: BuiltInStatus | null) {
  if (!status && !sample) return;
  sample = status ? { status, request: NO_REQUEST, loadError: null } : null;
  listeners.forEach(tell => tell());
}

/** How far a built-in model is with the prompt it reads, while `active`. */
export function useBuiltInReading(active: boolean): Reading | null {
  const [reading, setReading] = useState<Reading | null>(null);
  useEffect(() => {
    if (!active) return;
    let disposed = false;
    let stop: (() => void) | null = null;
    listen<Reading | null>(READING_EVENT, event => setReading(event.payload))
      .then(unlisten => (disposed ? unlisten() : void (stop = unlisten)))
      .catch(error => console.error('Built-in model reading listener failed:', error));
    return () => {
      disposed = true;
      stop?.();
      setReading(null);
    };
  }, [active]);
  return reading;
}

/** The built-in models' state, kept current while a card is on screen. */
export function useBuiltInModels(): BuiltInState {
  const current = useSyncExternalStore(subscribe, () => sample ?? state);
  useEffect(() => {
    let disposed = false;
    const stops: (() => void)[] = [];
    const keep = (stop: () => void) => (disposed ? stop() : void stops.push(stop));
    Promise.all([
      listen(CHANGED_EVENT, () => void reload()).then(keep),
      listen<DownloadProgress>(PROGRESS_EVENT, event => {
        const { status } = state;
        if (status?.download) set({ status: { ...status, download: { ...status.download, progress: event.payload } } });
      }).then(keep),
      listen<Reading | null>(READING_EVENT, event => {
        if (state.status) set({ status: { ...state.status, reading: event.payload } });
      }).then(keep),
      listen<RuntimeProgress>(RUNTIME_PROGRESS_EVENT, event => {
        const { downloaded, total, waiting } = event.payload;
        if (state.request.using !== null && !state.status?.download) {
          set({ request: { ...state.request, runtime: { bytes: downloaded, total: total ?? state.request.runtime?.total ?? 0, waiting } } });
        }
      }).then(keep),
    ]).catch(error => console.error('Built-in model listener failed:', error));
    void reload();
    return () => {
      disposed = true;
      stops.forEach(stop => stop());
    };
  }, []);
  return current;
}
