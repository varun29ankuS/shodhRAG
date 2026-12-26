import React, { useCallback, useEffect, useRef, useState } from 'react';
import { listen } from '@tauri-apps/api/event';
import { Download, Square, Trash2, Volume2 } from 'lucide-react';
import { cn } from '../../lib/utils';
import { tr } from '../../i18n/tr';
import { isInstallProgress } from '../setup/searchModels';
import type { InstallProgress } from '../setup/searchModels';
import { SwitchRow } from '../../components/PrivacySettings';
import {
  INSTALL_STOPPED, VOICE_PROGRESS_EVENT, installVoice, refreshVoiceStatus, removeVoice, setVoicePreferences, speech,
  stopVoiceInstall, takeVoiceSettingsRequest, toggleSpeech, useSpeech, useVoiceStatus,
} from './voice';
import type { VoiceId } from './speech';

const FOCUS_RING =
  'focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2 focus-visible:ring-offset-shodh-surface';
const BUTTON = cn(
  'shrink-0 h-8 px-3 inline-flex items-center gap-1.5 rounded-lg border border-shodh-border bg-shodh-surface text-small text-shodh-text',
  'hover:bg-shodh-raised disabled:opacity-50 disabled:cursor-not-allowed transition-colors duration-micro',
  FOCUS_RING,
);

/** The people the voices are named after. */
const VOICES: readonly { id: VoiceId; name: string }[] = [{ id: 'priya', name: 'Priya' }, { id: 'aditya', name: 'Aditya' }];
const TRY = 'try:';

/** Settings → General → Voice: the optional download, who speaks, and "Speak answers". */
export default function VoiceSettings() {
  const status = useVoiceStatus();
  const saying = useSpeech();
  const [progress, setProgress] = useState<InstallProgress | null>(null);
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const section = useRef<HTMLElement>(null);

  const load = useCallback(() => {
    refreshVoiceStatus()
      .then(() => setProblem(null))
      .catch(error => {
        console.error('The voice was not read:', error);
        setProblem(tr('settings.voice.couldNotLoad'));
      });
  }, []);

  useEffect(() => {
    load();
    if (takeVoiceSettingsRequest()) section.current?.scrollIntoView({ block: 'center' });
    const heard = listen<unknown>(VOICE_PROGRESS_EVENT, event => {
      if (isInstallProgress(event.payload)) setProgress(event.payload);
    });
    heard.catch(error => console.error('The voice download is not followed:', error));
    return () => {
      heard.then(stop => stop()).catch(() => undefined);
      // A sample ends with the page that plays it.
      if (speech.get().key?.startsWith(TRY)) speech.quiet();
    };
  }, [load]);

  const act = async (what: string, failed: string, run: () => Promise<unknown>) => {
    setProblem(null);
    setBusy(true);
    try {
      await run();
    } catch (error) {
      if (String(error) !== INSTALL_STOPPED) {
        console.error(`${what} failed:`, error);
        setProblem(failed);
      }
    } finally {
      setBusy(false);
    }
  };

  const install = async () => {
    setProgress(null);
    await act('Downloading the voice', tr('settings.voice.couldNotDownload'), installVoice);
    setProgress(null);
  };
  const stop = () => {
    stopVoiceInstall().catch(error => console.error('The voice download could not be stopped:', error));
  };
  const prefer = (speakAnswers: boolean, voice: VoiceId) =>
    void act('Saving the voice', tr('settings.voice.couldNotSave'), () => setVoicePreferences(speakAnswers, voice));

  const total = progress?.overallTotal || status?.totalBytes || 0;
  const present = progress?.overallBytes ?? status?.presentBytes ?? 0;
  const percent = total > 0 ? Math.min(100, Math.floor((present / total) * 100)) : 0;
  const size = Math.round((status?.totalBytes ?? 0) / 1_000_000);

  return (
    <section ref={section} aria-labelledby="voice-settings-title" className="flex flex-col gap-4">
      <div className="flex items-start justify-between gap-6">
        <div className="min-w-0">
          <h3 id="voice-settings-title" className="m-0 text-body font-semibold text-shodh-text">{tr('settings.voice.voice')}</h3>
          {status && (
            <p className="m-0 mt-0.5 text-small text-shodh-text-muted tabular-nums" role="status">
              {status.installing
                ? progress?.phase === 'waiting' ? tr('settings.voice.reconnecting', { percent }) : tr('settings.voice.downloading', { percent })
                : tr('settings.voice.about', { size })}
            </p>
          )}
        </div>
        {status?.installing ? (
          <button type="button" onClick={stop} className={BUTTON}>
            <Square className="w-3.5 h-3.5" aria-hidden="true" />
            {tr('settings.voice.stop')}
          </button>
        ) : (
          <div className="flex items-center gap-2">
            {status !== null && !status.installed && (
              <button type="button" disabled={busy} onClick={() => void install()} className={BUTTON}>
                <Download className="w-3.5 h-3.5" aria-hidden="true" />
                {status.presentBytes > 0 ? tr('settings.voice.resume') : tr('settings.voice.download')}
              </button>
            )}
            {status !== null && status.presentBytes > 0 && (
              <button
                type="button"
                disabled={busy}
                onClick={() => void act('Removing the voice', tr('settings.voice.couldNotRemove'), removeVoice)}
                className={BUTTON}
              >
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
          aria-label={tr('settings.voice.voice')}
          aria-valuemin={0}
          aria-valuemax={100}
          aria-valuenow={percent}
          className="h-1.5 rounded-full bg-shodh-raised-2 overflow-hidden"
        >
          <div className="h-full bg-shodh-accent" style={{ width: `${percent}%` }} />
        </div>
      )}

      {status?.installed && (
        <>
          <fieldset disabled={busy} className="m-0 p-0 border-0 flex flex-col gap-2">
            <legend className="sr-only">{tr('settings.voice.voice')}</legend>
            {VOICES.map(({ id, name }) => {
              const trying = saying.key === `${TRY}${id}`;
              return (
                <div key={id} className="flex items-center justify-between gap-6">
                  <label className="inline-flex items-center gap-2 text-body text-shodh-text">
                    <input
                      type="radio"
                      name="shodh-voice"
                      checked={status.voice === id}
                      onChange={() => prefer(status.speakAnswers, id)}
                      className={cn('w-4 h-4 accent-shodh-accent', FOCUS_RING)}
                    />
                    {name}
                  </label>
                  <button
                    type="button"
                    onClick={() => toggleSpeech(`${TRY}${id}`, tr('settings.voice.sample', { name }), id)}
                    aria-label={trying ? tr('settings.voice.stopVoice', { name }) : tr('settings.voice.tryVoice', { name })}
                    className={BUTTON}
                  >
                    {trying ? <Square className="w-3.5 h-3.5" aria-hidden="true" /> : <Volume2 className="w-3.5 h-3.5" aria-hidden="true" />}
                    {trying ? tr('settings.voice.stop') : tr('settings.voice.try')}
                  </button>
                </div>
              );
            })}
          </fieldset>
          <SwitchRow
            label={tr('settings.voice.speakAnswers')}
            description={tr('settings.voice.speakAnswersNote')}
            checked={status.speakAnswers}
            disabled={busy}
            onChange={on => prefer(on, status.voice)}
          />
        </>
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
