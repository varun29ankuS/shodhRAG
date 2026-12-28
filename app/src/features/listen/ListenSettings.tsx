import React, { useCallback, useEffect, useState } from 'react';
import { listen } from '@tauri-apps/api/event';
import { Download, Square, Trash2 } from 'lucide-react';
import { cn } from '../../lib/utils';
import { tr } from '../../i18n/tr';
import { isInstallProgress } from '../setup/searchModels';
import type { InstallProgress } from '../setup/searchModels';
import { INSTALL_STOPPED } from '../voice/voice';
import { megabytes, percentOf } from './download';
import { LISTENING_PROGRESS_EVENT, installListening, refreshListeningStatus, removeListening, stopListeningInstall, useListeningStatus } from './listen';

const FOCUS_RING =
  'focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2 focus-visible:ring-offset-shodh-surface';
const BUTTON = cn(
  'shrink-0 h-8 px-3 inline-flex items-center gap-1.5 rounded-lg border border-shodh-border bg-shodh-surface text-small text-shodh-text',
  'hover:bg-shodh-raised disabled:opacity-50 disabled:cursor-not-allowed transition-colors duration-micro',
  FOCUS_RING,
);

/** Settings → General, under Voice: what listens to the user, downloaded or removed. */
export default function ListenSettings() {
  const status = useListeningStatus();
  const [progress, setProgress] = useState<InstallProgress | null>(null);
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);

  const load = useCallback(() => {
    refreshListeningStatus()
      .then(() => setProblem(null))
      .catch(error => {
        console.error('What listens was not read:', error);
        setProblem(tr('settings.voice.couldNotLoad'));
      });
  }, []);

  useEffect(() => {
    load();
    const heard = listen<unknown>(LISTENING_PROGRESS_EVENT, event => {
      if (isInstallProgress(event.payload)) setProgress(event.payload);
    });
    heard.catch(error => console.error('The download is not followed:', error));
    return () => {
      heard.then(stop => stop()).catch(() => undefined);
    };
  }, [load]);

  const act = async (failed: string, run: () => Promise<unknown>) => {
    setProblem(null);
    setProgress(null);
    setBusy(true);
    try {
      await run();
    } catch (error) {
      if (String(error) !== INSTALL_STOPPED) {
        console.error('Listening:', error);
        setProblem(failed);
      }
    } finally {
      setBusy(false);
    }
  };

  const percent = status ? percentOf([{ ...status, presentBytes: progress?.overallBytes ?? status.presentBytes }]) : 0;
  return (
    <section aria-labelledby="listen-settings-title" className="flex flex-col gap-4">
      <div className="flex items-start justify-between gap-6">
        <div className="min-w-0">
          <h3 id="listen-settings-title" className="m-0 text-body font-semibold text-shodh-text">{tr('settings.listening.listening')}</h3>
          {status && (
            <p className="m-0 mt-0.5 text-small text-shodh-text-muted tabular-nums" role="status">
              {status.installing
                ? progress?.phase === 'waiting' ? tr('settings.voice.reconnecting', { percent }) : tr('settings.voice.downloading', { percent })
                : tr('settings.voice.about', { size: megabytes(status.totalBytes) })}
            </p>
          )}
        </div>
        {status?.installing ? (
          <button
            type="button"
            onClick={() => {
              stopListeningInstall().catch(error => console.error('The download could not be stopped:', error));
            }}
            className={BUTTON}
          >
            <Square className="w-3.5 h-3.5" aria-hidden="true" />
            {tr('settings.voice.stop')}
          </button>
        ) : status && (
          <div className="flex items-center gap-2">
            {!status.installed && (
              <button type="button" disabled={busy} onClick={() => void act(tr('settings.voice.couldNotDownload'), installListening)} className={BUTTON}>
                <Download className="w-3.5 h-3.5" aria-hidden="true" />
                {status.presentBytes > 0 ? tr('settings.voice.resume') : tr('settings.voice.download')}
              </button>
            )}
            {status.presentBytes > 0 && (
              <button type="button" disabled={busy} onClick={() => void act(tr('settings.voice.couldNotRemove'), removeListening)} className={BUTTON}>
                <Trash2 className="w-3.5 h-3.5" aria-hidden="true" />
                {tr('settings.voice.remove')}
              </button>
            )}
          </div>
        )}
      </div>
      {status?.installing && (
        <div
          role="progressbar"
          aria-label={tr('settings.listening.listening')}
          aria-valuemin={0}
          aria-valuemax={100}
          aria-valuenow={percent}
          className="h-1.5 rounded-full bg-shodh-raised-2 overflow-hidden"
        >
          <div className="h-full bg-shodh-accent" style={{ width: `${percent}%` }} />
        </div>
      )}
      {problem && (
        <p role="alert" className="m-0 text-small text-shodh-error">
          {problem}
          {status === null && (
            <>
              {' '}
              <button type="button" onClick={load} className={cn('rounded underline', FOCUS_RING)}>{tr('settings.review.tryAgain')}</button>
            </>
          )}
        </p>
      )}
    </section>
  );
}
