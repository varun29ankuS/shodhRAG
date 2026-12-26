import React, { useEffect, useId, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { notify } from '../lib/notify';
import { onAppSettingsChanged } from '../lib/appSettings';
import { SwitchRow } from './PrivacySettings';
import { cn } from '../lib/utils';
import { THIS_PLATFORM, startupText } from '../lib/startupText';
import { tr } from '../i18n/tr';

/** The start-at-login switch's wording on this system. */
const STARTUP_TEXT = startupText(THIS_PLATFORM);

/** `background.rs::BackgroundStatus`. */
interface BackgroundStatus {
  closeToTray: boolean;
  startWithWindows: boolean;
  paused: boolean;
  /** Whether this desktop shows tray icons now; without one, closing quits. */
  trayAvailable: boolean;
  /** Minutes an idle agent runtime is kept; 0 keeps it running. */
  agentIdleMinutes: number;
}

/** Choices for how long an idle agent runtime is kept (minutes; 0 = until Shodh quits). */
const AGENT_IDLE_CHOICES: readonly { minutes: number; label: string }[] = [
  { minutes: 1, label: '1 minute' },
  { minutes: 5, label: '5 minutes' },
  { minutes: 15, label: '15 minutes' },
  { minutes: 60, label: '1 hour' },
  { minutes: 0, label: 'Until Shodh quits' },
];

const FOCUS_RING =
  'focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2 focus-visible:ring-offset-shodh-surface';

function isStatus(value: unknown): value is BackgroundStatus {
  if (typeof value !== 'object' || value === null) return false;
  const v = value as Record<string, unknown>;
  return typeof v.closeToTray === 'boolean' && typeof v.startWithWindows === 'boolean' && typeof v.paused === 'boolean'
    && typeof v.trayAvailable === 'boolean' && typeof v.agentIdleMinutes === 'number';
}

/**
 * Settings → General: how Shodh runs when its window is closed. Only the
 * user can change these (the assistant has no tool for them).
 */
/** The part's root (the launch tour scrolls to it). */
export const BACKGROUND_SETTINGS = 'background-settings';

export default function BackgroundSettings() {
  const [status, setStatus] = useState<BackgroundStatus | null>(null);
  const [saving, setSaving] = useState(false);
  const idleId = useId();

  useEffect(() => {
    let cancelled = false;
    const load = () => {
      invoke<unknown>('get_background_status')
        .then(next => { if (!cancelled && isStatus(next)) setStatus(next); })
        .catch(err => notify.error('Background settings could not be loaded', { description: String(err) }));
    };
    load();
    // Closing the window the first time records that it was explained.
    const unsubscribe = onAppSettingsChanged(load);
    return () => {
      cancelled = true;
      unsubscribe();
    };
  }, []);

  const save = async (run: () => Promise<unknown>, failure: string) => {
    setSaving(true);
    try {
      const next = await run();
      if (isStatus(next)) setStatus(next);
    } catch (err) {
      notify.error(failure, { description: String(err) });
    } finally {
      setSaving(false);
    }
  };

  if (!status) {
    return <p className="m-0 text-small text-shodh-text-muted">{tr('settings.backgroundSettings.loading')}</p>;
  }

  return (
    <div className="flex flex-col gap-5" data-testid={BACKGROUND_SETTINGS}>
      <SwitchRow
        label="Keep running in the tray when the window is closed"
        description={status.trayAvailable
          ? 'Closing hides to the tray, so reminders still ring.'
          : 'This desktop shows no tray icons, so closing quits Shodh.'}
        checked={status.closeToTray && status.trayAvailable}
        disabled={saving || !status.trayAvailable}
        onChange={enabled => void save(() => invoke('set_close_to_tray', { enabled }), 'The setting was not saved')}
      />
      <SwitchRow
        label={STARTUP_TEXT.label}
        description={STARTUP_TEXT.description}
        checked={status.startWithWindows}
        disabled={saving}
        onChange={enabled => void save(() => invoke('set_start_with_windows', { enabled }), 'The startup setting was not changed')}
      />
      <div className="flex items-start justify-between gap-6">
        <div className="min-w-0">
          <label htmlFor={idleId} className="m-0 text-body font-semibold text-shodh-text">{tr('settings.backgroundSettings.stopTheAssistantSRuntime')}</label>
          <p className="m-0 mt-0.5 text-small text-shodh-text-muted">
            {tr('settings.backgroundSettings.theRuntimeThatAnswersQuestions')}
          </p>
        </div>
        <select
          id={idleId}
          value={AGENT_IDLE_CHOICES.some(c => c.minutes === status.agentIdleMinutes) ? status.agentIdleMinutes : ''}
          disabled={saving}
          onChange={e => {
            const minutes = Number(e.target.value);
            void save(() => invoke('set_agent_idle_minutes', { minutes }), 'The setting was not saved');
          }}
          className={cn('shrink-0 h-8 rounded-lg border border-shodh-border bg-shodh-ground px-2 text-small text-shodh-text disabled:opacity-50', FOCUS_RING)}
        >
          {!AGENT_IDLE_CHOICES.some(c => c.minutes === status.agentIdleMinutes) && (
            <option value="" disabled>{`${status.agentIdleMinutes} minutes`}</option>
          )}
          {AGENT_IDLE_CHOICES.map(choice => (
            <option key={choice.minutes} value={choice.minutes}>{choice.label}</option>
          ))}
        </select>
      </div>
      <p className="m-0 text-small text-shodh-text-muted">{tr('settings.backgroundSettings.scheduledWorkRunsWhileShodh')}</p>
      {status.paused && (
        <p className="m-0 text-small text-shodh-warning" role="status">
          {tr('settings.backgroundSettings.backgroundWorkIsPausedFrom')}
        </p>
      )}
    </div>
  );
}
