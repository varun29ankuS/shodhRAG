import { useEffect, useId, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { X } from 'lucide-react';
import { notify } from '../lib/notify';
import { onAppSettingsChanged } from '../lib/appSettings';
import { SwitchRow } from './PrivacySettings';
import { cn } from '../lib/utils';
import { tr } from '../i18n/tr';
import { parseControlStatus } from '../features/desktopControl/controlModel';
import type { ControlMode, ControlStatus } from '../features/desktopControl/controlModel';

const FOCUS_RING =
  'focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2 focus-visible:ring-offset-shodh-surface';

const MODES: readonly ControlMode[] = ['ask', 'auto'];

/** The part's root (the launch tour scrolls to it). */
export const CONTROL_SETTINGS = 'control-settings';

/**
 * Settings → General → Desktop control: on or off, its mode, and the apps always allowed.
 * What widens it (on, Auto) is asked again on the system's own prompt, which only a person
 * can answer. Nothing is shown where the system has no desktop control.
 */
export default function DesktopControlSettings() {
  const [status, setStatus] = useState<ControlStatus | null>(null);
  const [saving, setSaving] = useState(false);
  /** A prompt of the system's waits for the answer. */
  const [asking, setAsking] = useState(false);
  const modeId = useId();

  useEffect(() => {
    let cancelled = false;
    const load = () => {
      invoke<unknown>('desktop_control_status')
        .then(next => {
          const parsed = parseControlStatus(next);
          if (!cancelled && parsed) setStatus(parsed);
        })
        .catch(err => notify.error('Desktop control settings could not be loaded', { description: String(err) }));
    };
    load();
    const unsubscribe = onAppSettingsChanged(load);
    return () => {
      cancelled = true;
      unsubscribe();
    };
  }, []);

  const save = async (run: () => Promise<unknown>, asks: boolean) => {
    setSaving(true);
    setAsking(asks);
    try {
      const parsed = parseControlStatus(await run());
      if (parsed) setStatus(parsed);
    } catch (err) {
      notify.error('The setting was not saved', { description: String(err) });
    } finally {
      setSaving(false);
      setAsking(false);
    }
  };

  if (!status?.supported) return null;

  const chooseMode = (mode: ControlMode) => {
    if (mode !== status.mode) void save(() => invoke('set_desktop_control_mode', { mode }), mode === 'auto');
  };

  return (
    <div className="flex flex-col gap-4" data-testid={CONTROL_SETTINGS}>
      <p className="m-0 text-body font-semibold text-shodh-text">{tr('settings.desktopControlSettings.desktopControl')}</p>
      <SwitchRow
        label={tr('settings.desktopControlSettings.letShodhUseYourApps')}
        description={tr('settings.desktopControlSettings.yourMouseOrEscStops')}
        checked={status.enabled}
        disabled={saving}
        onChange={enabled => void save(() => invoke('set_desktop_control_enabled', { enabled }), enabled)}
      />
      {asking && (
        <p role="status" className="m-0 text-small font-medium text-shodh-warning">{tr('settings.desktopControlSettings.answerThePrompt')}</p>
      )}
      {status.debugged && (
        <p role="status" className="m-0 text-small font-medium text-shodh-warning">{tr('settings.desktopControlSettings.debugged')}</p>
      )}
      {status.enabled && (
        <div className="flex flex-col gap-2">
          <p id={modeId} className="m-0 text-small font-medium text-shodh-text">{tr('settings.desktopControlSettings.mode')}</p>
          <div
            role="radiogroup"
            aria-labelledby={modeId}
            className="inline-flex w-fit gap-1 rounded-xl bg-shodh-raised-2 p-1"
          >
            {MODES.map(mode => {
              const selected = mode === status.mode;
              return (
                <button
                  key={mode}
                  type="button"
                  role="radio"
                  aria-checked={selected}
                  disabled={saving}
                  onClick={() => chooseMode(mode)}
                  className={cn(
                    'h-8 rounded-lg px-3 text-small font-medium disabled:opacity-50',
                    selected ? 'bg-shodh-surface text-shodh-text shadow-sm' : 'text-shodh-text-secondary hover:text-shodh-text',
                    FOCUS_RING,
                  )}
                >
                  {mode === 'auto' ? tr('settings.desktopControlSettings.auto') : tr('settings.desktopControlSettings.ask')}
                </button>
              );
            })}
          </div>
          <p className="m-0 text-small text-shodh-text-muted">
            {status.mode === 'auto' ? tr('settings.desktopControlSettings.autoLine') : tr('settings.desktopControlSettings.askLine')}
          </p>
          <p className="m-0 text-small text-shodh-text-muted">{tr('settings.desktopControlSettings.notBuiltIn')}</p>
        </div>
      )}
      {(status.enabled || status.allowedApps.length > 0) && (
        <div className="flex flex-col gap-2">
          <p className="m-0 text-small font-medium text-shodh-text">{tr('settings.desktopControlSettings.alwaysAllowed')}</p>
          {status.allowedApps.length === 0 ? (
            <p className="m-0 text-small text-shodh-text-muted">{tr('settings.desktopControlSettings.noApps')}</p>
          ) : (
            <ul className="m-0 p-0 list-none flex flex-wrap gap-1.5">
              {status.allowedApps.map(app => (
                <li key={app.key} title={app.key} className="inline-flex items-center gap-1 h-7 ps-2.5 pe-1 rounded-full bg-shodh-raised-2 text-small text-shodh-text">
                  {app.name}
                  <button
                    type="button"
                    disabled={saving}
                    aria-label={tr('settings.desktopControlSettings.removeApp', { app: app.name })}
                    onClick={() => void save(() => invoke('forget_desktop_control_app', { key: app.key }), false)}
                    className={cn('target-24 inline-flex items-center justify-center w-5 h-5 rounded-full text-shodh-text-muted hover:text-shodh-text disabled:opacity-50', FOCUS_RING)}
                  >
                    <X size={12} aria-hidden="true" />
                  </button>
                </li>
              ))}
            </ul>
          )}
        </div>
      )}
    </div>
  );
}
