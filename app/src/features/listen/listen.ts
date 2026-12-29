/**
 * The page's one ear: what is installed (`useListeningStatus`) and the take there is (`takes`).
 * The backend is `listen_commands.rs`. Nothing is asked of it before the user talks to Shodh
 * or looks at the settings.
 */
import { useSyncExternalStore } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { THIS_PLATFORM } from '../../lib/startupText';
import { speech } from '../voice/voice';
import { endConversation } from './conversing';
import { Takes } from './take';
import type { Begun, Feeding, Outcome, TakePorts, TakeState } from './take';

/** Rust's `LISTENING_PROGRESS_EVENT`, `LISTENING_CHANGED_EVENT` and `LISTENING_STOPPED_EVENT`. */
export const LISTENING_PROGRESS_EVENT = 'listening-progress';
const LISTENING_CHANGED_EVENT = 'listening-changed';
const LISTENING_STOPPED_EVENT = 'listening-stopped';

/** Linux's web view gives no microphone yet. */
export const CAN_LISTEN: boolean =
  THIS_PLATFORM !== 'linux' && typeof navigator !== 'undefined' && navigator.mediaDevices?.getUserMedia !== undefined && typeof AudioWorkletNode !== 'undefined';

// ── What is installed ──────────────────────────────────────────────

export interface ListeningStatus {
  installed: boolean;
  installing: boolean;
  presentBytes: number;
  totalBytes: number;
}

let status: ListeningStatus | null = null;
const statusListeners = new Set<() => void>();
/** Only the latest read counts. */
let reading = 0;

function setStatus(next: ListeningStatus): void {
  status = next;
  for (const listener of [...statusListeners]) listener();
}

export async function refreshListeningStatus(): Promise<void> {
  watch();
  const mine = ++reading;
  const next = await invoke<ListeningStatus>('listening_status');
  if (mine === reading) setStatus(next);
}

export const listeningStatus = (): ListeningStatus | null => status;

/** Null until it was read. */
export function useListeningStatus(): ListeningStatus | null {
  return useSyncExternalStore(
    listener => {
      statusListeners.add(listener);
      return () => { statusListeners.delete(listener); };
    },
    listeningStatus,
  );
}

async function settle(change: Promise<ListeningStatus>): Promise<void> {
  const next = await change;
  reading += 1;
  setStatus(next);
}

export const installListening = () => settle(invoke<ListeningStatus>('install_listening'));
export const stopListeningInstall = () => invoke<void>('stop_listening_install');
export const removeListening = () => settle(invoke<ListeningStatus>('remove_listening'));

// ── What is heard ──────────────────────────────────────────────────

let watching = false;

/** Nothing is heard any more, by a take or by a conversation. */
function leave(): void {
  takes.cancel();
  endConversation();
}

/** Closes the microphone when the window goes away, whoever notices first. Once, for good. */
function watch(): void {
  if (watching) return;
  watching = true;
  const heard = [
    listen(LISTENING_STOPPED_EVENT, leave),
    listen(LISTENING_CHANGED_EVENT, () => {
      refreshListeningStatus().catch(error => console.error('What listens was not read:', error));
    }),
  ];
  for (const one of heard) one.catch(error => console.error('Listening is not followed:', error));
  document.addEventListener('visibilitychange', () => {
    if (document.hidden) leave();
  });
  window.addEventListener('pagehide', leave);
}

/** The engine and the microphone. `goesOn`: the next take of a conversation, in which Shodh may be speaking. */
export const ear: Omit<TakePorts, 'start' | 'quiet' | 'after'> & { start: (goesOn: boolean) => Promise<Begun> } = {
  start: goesOn => {
    watch();
    return invoke<Begun>('start_listening', { goesOn });
  },
  feed: (id, at, samples) => invoke<Feeding>('feed_listening', new Uint8Array(samples.buffer, samples.byteOffset, samples.byteLength), {
    headers: { 'listening-take': String(id), 'listening-at': String(at) },
  }),
  finish: id => invoke<Outcome>('finish_listening', { id }),
  drop: id => {
    invoke<void>('cancel_listening', { id }).catch(error => console.error('What was heard was not dropped:', error));
  },
  open: async (sampleRate, events, over) => (await import('./microphone')).openMicrophone(sampleRate, events, over),
};

export const takes: Takes = new Takes({
  ...ear,
  start: () => ear.start(false),
  quiet: () => speech.quiet(),
  after: (ms, run) => {
    const timer = window.setTimeout(run, ms);
    return () => window.clearTimeout(timer);
  },
});

export function useTake(): TakeState {
  return useSyncExternalStore(takes.subscribe, takes.get);
}
