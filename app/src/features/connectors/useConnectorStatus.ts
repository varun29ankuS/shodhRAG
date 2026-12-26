import { useCallback, useEffect, useState, useSyncExternalStore } from 'react';
import { listen } from '@tauri-apps/api/event';
import { useCachedState } from '../../hooks/useCachedState';
import { refreshViewCache, writeViewCache } from '../../lib/viewCache';
import type { ViewCacheKey } from '../../lib/viewCache';
import { slackError } from './api';

/** How often "Updated 5 min ago" and the like are written again. */
const CLOCK_TICK_MS = 30_000;

/** One connector's status: how it is read, and the event that carries it. */
export interface StatusSource {
  cache: ViewCacheKey;
  read: () => Promise<unknown>;
  event: string;
}

export interface ConnectorStatus<T> {
  /** `null` until the first status arrives. */
  status: T | null;
  loadError: string | null;
  setStatus: (status: T) => void;
  retry: () => void;
  now: number;
}

/** Calls `handler` with every status the backend emits; returns the unsubscribe. */
function onStatus<T>(event: string, handler: (status: T) => void): () => void {
  let disposed = false;
  let unlisten: (() => void) | null = null;
  listen<T>(event, e => handler(e.payload))
    .then(stop => {
      if (disposed) stop();
      else unlisten = stop;
    })
    .catch(err => console.error(`Failed to listen for ${event}:`, err));
  return () => {
    disposed = true;
    unlisten?.();
  };
}

/** Keep each cached status current while no view shows it: one listener, for the app's life. */
const feeds = new Set<string>();

/** The launch tour's sample statuses, by event (`LaunchProbeHost.tsx`); shown instead of the real ones. */
let samples: Readonly<Record<string, unknown>> = {};
const sampleListeners = new Set<() => void>();

export function showSampleStatuses(next: Readonly<Record<string, unknown>>): void {
  if (Object.keys(next).length === 0 && Object.keys(samples).length === 0) return;
  samples = next;
  sampleListeners.forEach(tell => tell());
}

function subscribeSamples(tell: () => void): () => void {
  sampleListeners.add(tell);
  return () => sampleListeners.delete(tell);
}

/** A connector's status, kept current with the backend's events. */
export function useConnectorStatus<T>(source: StatusSource): ConnectorStatus<T> {
  const { cache, read, event } = source;
  const [status, setStatus] = useCachedState<T>(cache);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [now, setNow] = useState(() => Date.now());
  const sample = useSyncExternalStore(subscribeSamples, () => samples[event] as T | undefined);

  const retry = useCallback(() => {
    void refreshViewCache(cache, () => read() as Promise<T>).then(result => {
      if (result.ok) {
        setStatus(result.value);
        setLoadError(null);
      } else {
        setLoadError(slackError(result.error));
      }
    });
  }, [cache, read, setStatus]);

  useEffect(() => {
    if (!feeds.has(event)) {
      feeds.add(event);
      onStatus<T>(event, next => writeViewCache(cache, next));
    }
    retry();
    return onStatus<T>(event, next => {
      setStatus(next);
      setLoadError(null);
    });
  }, [cache, event, retry, setStatus]);

  useEffect(() => {
    const tick = window.setInterval(() => setNow(Date.now()), CLOCK_TICK_MS);
    return () => window.clearInterval(tick);
  }, []);

  return sample === undefined ? { status, loadError, setStatus, retry, now } : { status: sample, loadError: null, setStatus, retry, now };
}
