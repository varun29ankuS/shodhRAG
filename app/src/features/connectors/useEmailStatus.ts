import { useCallback, useEffect, useState, useSyncExternalStore } from 'react';
import { useCachedState } from '../../hooks/useCachedState';
import { VIEW_CACHE_KEYS, refreshViewCache, writeViewCache } from '../../lib/viewCache';
import { emailApi, onEmailStatus } from './emailApi';
import { emailError, type EmailStatus, type EmailWizardState } from './emailModel';

/** Keeps the cached status current while the view is closed (one listener, for the app's life). */
let statusFeed: (() => void) | null = null;

/** What the launch tour shows instead of this computer's mailbox (`launch_probe.rs`). */
export interface EmailSample {
  status: EmailStatus;
  /** The setup as far as the scene has filled it. */
  wizard: EmailWizardState | null;
}

let sample: EmailSample | null = null;
const listeners = new Set<() => void>();

/** Shows a sample until it is taken away again (`null`). */
export function showSampleEmail(next: EmailSample | null): void {
  if (!next && !sample) return;
  sample = next;
  listeners.forEach(tell => tell());
}

export function useEmailSample(): EmailSample | null {
  return useSyncExternalStore(
    tell => {
      listeners.add(tell);
      return () => void listeners.delete(tell);
    },
    () => sample,
  );
}

export interface EmailStatusState {
  /** `null` until the first status arrives. */
  status: EmailStatus | null;
  loadError: string | null;
  setStatus: (status: EmailStatus) => void;
  retry: () => void;
}

/** The email connector's status, kept current with the backend's events. */
export function useEmailStatus(): EmailStatusState {
  const shown = useEmailSample();
  const [status, setStatus] = useCachedState<EmailStatus>(VIEW_CACHE_KEYS.emailStatus);
  const [loadError, setLoadError] = useState<string | null>(null);
  const retry = useCallback(() => {
    void refreshViewCache(VIEW_CACHE_KEYS.emailStatus, () => emailApi.status()).then(result => {
      if (result.ok) {
        setStatus(result.value);
        setLoadError(null);
      } else {
        setLoadError(emailError(result.error).message);
      }
    });
  }, []);
  useEffect(() => {
    statusFeed ??= onEmailStatus(next => writeViewCache(VIEW_CACHE_KEYS.emailStatus, next));
    retry();
    return onEmailStatus(next => {
      setStatus(next);
      setLoadError(null);
    });
  }, [retry]);
  return { status: shown?.status ?? status, loadError: shown ? null : loadError, setStatus, retry };
}
