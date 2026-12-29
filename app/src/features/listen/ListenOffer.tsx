import React, { useEffect, useState, useSyncExternalStore } from 'react';
import { listen } from '@tauri-apps/api/event';
import { X } from 'lucide-react';
import { tr } from '../../i18n/tr';
import { cn } from '../../lib/utils';
import { isInstallProgress } from '../setup/searchModels';
import { VOICE_PROGRESS_EVENT, installVoice, refreshVoiceStatus, stopVoiceInstall, useVoiceStatus } from '../voice/voice';
import { Download, megabytes, percentOf } from './download';
import type { Part } from './download';
import { LISTENING_PROGRESS_EVENT, installListening, refreshListeningStatus, stopListeningInstall, useListeningStatus } from './listen';

const FOCUS_RING =
  'focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-1 focus-visible:ring-offset-shodh-surface';
const BUTTON = 'inline-flex items-center h-8 px-3 rounded-lg text-small transition-colors duration-micro disabled:opacity-50';
const MAIN = 'font-semibold bg-shodh-accent text-shodh-on-accent hover:bg-shodh-accent-hover';
const OTHER = 'font-medium bg-shodh-raised-2 text-shodh-text hover:bg-shodh-pressed';
const QUIET = 'font-medium text-shodh-text-muted hover:bg-shodh-raised hover:text-shodh-text';

/** Goes on when the offer is closed. */
const download = new Download({
  listening: { install: installListening, stop: stopListeningInstall },
  voice: { install: installVoice, stop: stopVoiceInstall },
});

/**
 * Offered when the user first presses the microphone: what listens and, if it is missing, what
 * answers aloud, with their sizes. A conversation (`conversation`) needs both. Nothing is downloaded before "Download".
 */
export default function ListenOffer({ conversation = false, onClose }: { conversation?: boolean; onClose: () => void }) {
  const listening = useListeningStatus();
  const voice = useVoiceStatus();
  const { part, parts, problem } = useSyncExternalStore(download.subscribe, download.get);
  const [here, setHere] = useState<Partial<Record<Part, number>>>({});
  const [unread, setUnread] = useState(false);

  useEffect(() => {
    let gone = false;
    // Without the voice the answers stay unspoken, and listening is offered all the same.
    refreshVoiceStatus().catch(error => console.error('The voice was not read:', error));
    refreshListeningStatus().catch(error => {
      console.error('What listens was not read:', error);
      if (!gone) setUnread(true);
    });
    const follow = (event: string, of: Part) => listen<unknown>(event, ({ payload }) => {
      if (isInstallProgress(payload)) setHere(now => ({ ...now, [of]: payload.overallBytes }));
    });
    const heard = [follow(LISTENING_PROGRESS_EVENT, 'listening'), follow(VOICE_PROGRESS_EVENT, 'voice')];
    for (const one of heard) one.catch(error => console.error('The download is not followed:', error));
    return () => {
      gone = true;
      for (const one of heard) one.then(stop => stop()).catch(() => undefined);
    };
  }, []);

  if (!listening) {
    if (!unread) return null;
    return <p role="alert" className="m-0 text-small text-shodh-error">{tr('settings.voice.couldNotLoad')}</p>;
  }
  const running = part !== null || listening.installing;
  // While it runs, what was asked for; else what is missing.
  const wanted: Part[] = parts.length > 0 && running ? [...parts] : [...(conversation && listening.installed ? [] : ['listening' as const]), ...(voice && !voice.installed ? ['voice' as const] : [])];
  const sizes = wanted.flatMap(one => {
    const status = one === 'voice' ? voice : listening;
    return status ? [{ part: one, installed: status.installed, presentBytes: here[one] ?? status.presentBytes, totalBytes: status.totalBytes }] : [];
  });
  const percent = percentOf(sizes);
  const ready = listening.installed && (!conversation || voice?.installed === true) && !running;
  const words = {
    listening: megabytes(listening.totalBytes),
    voice: megabytes(voice?.totalBytes ?? 0),
  };
  const stop = () => {
    const stopping = part !== null ? download.stop() : stopListeningInstall();
    stopping.catch(error => console.error('The download could not be stopped:', error));
  };
  return (
    <section aria-label={tr('shell.beside.call')} data-testid="listen-offer" className="flex flex-col gap-2 rounded-xl border border-shodh-border bg-shodh-ground p-3">
      <div className="flex items-start gap-2">
        <div className="min-w-0 flex-1">
          <p className="m-0 text-small font-semibold text-shodh-text">{ready ? tr('ask.listen.ready') : tr('shell.beside.call')}</p>
          <p role="status" className="m-0 mt-0.5 text-caption text-shodh-text-muted tabular-nums">
            {ready ? conversation ? tr('ask.talk.readyHint') : tr('ask.listen.readyHint')
              : running ? tr('settings.voice.downloading', { percent })
                : !wanted.includes('voice') ? tr('ask.listen.one', words) : wanted.includes('listening') ? tr('ask.listen.both', words) : tr('ask.talk.voice', words)}
          </p>
        </div>
        {(running || ready) && (
          <button type="button" onClick={onClose} aria-label={tr('shell.beside.close')} title={tr('shell.beside.close')} className={cn('shrink-0 -me-1 -mt-1 w-7 h-7 inline-flex items-center justify-center rounded-lg text-shodh-text-muted hover:bg-shodh-raised hover:text-shodh-text transition-colors duration-micro', FOCUS_RING)}>
            <X className="w-3.5 h-3.5" aria-hidden="true" />
          </button>
        )}
      </div>
      {running && (
        <div role="progressbar" aria-label={tr('shell.beside.call')} aria-valuemin={0} aria-valuemax={100} aria-valuenow={percent} className="h-1.5 rounded-full bg-shodh-raised-2 overflow-hidden">
          <div className="h-full bg-shodh-accent" style={{ width: `${percent}%` }} />
        </div>
      )}
      {problem && !running && (
        <p role="alert" className="m-0 text-caption text-shodh-error">{problem === 'localOnly' ? tr('ask.listen.localOnly') : tr('settings.voice.couldNotDownload')}</p>
      )}
      {running ? (
        <button type="button" onClick={stop} className={cn(BUTTON, OTHER, 'self-start', FOCUS_RING)}>{tr('settings.voice.stop')}</button>
      ) : !ready && (
        <div className="flex items-center gap-1.5">
          <button type="button" onClick={() => void download.run(wanted)} className={cn(BUTTON, MAIN, FOCUS_RING)}>
            {((wanted.includes('listening') ? listening : voice)?.presentBytes ?? 0) > 0 ? tr('settings.voice.resume') : tr('settings.voice.download')}
          </button>
          <button type="button" onClick={onClose} className={cn(BUTTON, QUIET, FOCUS_RING)}>{tr('shell.beside.notNow')}</button>
        </div>
      )}
    </section>
  );
}
