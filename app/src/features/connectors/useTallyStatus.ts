import { useCallback, useEffect, useState, useSyncExternalStore } from 'react';
import { useCachedState } from '../../hooks/useCachedState';
import { VIEW_CACHE_KEYS, refreshViewCache, writeViewCache } from '../../lib/viewCache';
import { onTallyStatus, tallyApi } from './tallyApi';
import { problemOf, type TallySample, type TallyStatus } from './tallyModel';

/** Keeps the cached status current while the view is closed (one listener, for the app's life). */
let statusFeed: (() => void) | null = null;

let sample: TallySample | null = null;
const listeners = new Set<() => void>();

/** Shows the launch tour's sample until it is taken away again (`null`). */
export function showSampleTally(next: TallySample | null): void {
  if (!next && !sample) return;
  sample = next;
  listeners.forEach(tell => tell());
}

function subscribe(tell: () => void): () => void {
  listeners.add(tell);
  return () => void listeners.delete(tell);
}

export interface TallyStatusState {
  /** `null` until the first status arrives. */
  status: TallyStatus | null;
  loadError: string | null;
  setStatus: (status: TallyStatus) => void;
  retry: () => void;
  sample: TallySample | null;
}

/** The Tally connector's status, kept current with the backend's events. */
export function useTallyStatus(): TallyStatusState {
  const shown = useSyncExternalStore(subscribe, () => sample);
  const [status, setStatus] = useCachedState<TallyStatus>(VIEW_CACHE_KEYS.tallyStatus);
  const [loadError, setLoadError] = useState<string | null>(null);

  const retry = useCallback(() => {
    void refreshViewCache(VIEW_CACHE_KEYS.tallyStatus, () => tallyApi.status()).then(result => {
      if (result.ok) {
        setStatus(result.value);
        setLoadError(null);
      } else {
        setLoadError(problemOf(result.error).message);
      }
    });
  }, [setStatus]);

  useEffect(() => {
    statusFeed ??= onTallyStatus(next => writeViewCache(VIEW_CACHE_KEYS.tallyStatus, next));
    retry();
    return onTallyStatus(next => {
      setStatus(next);
      setLoadError(null);
    });
  }, [retry, setStatus]);

  return { status: shown?.status ?? status, loadError: shown ? null : loadError, setStatus, retry, sample: shown };
}
