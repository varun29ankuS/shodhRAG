import { useEffect, useId, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { X } from 'lucide-react';
import { notify } from '../lib/notify';
import { onAppSettingsChanged } from '../lib/appSettings';
import { SwitchRow } from './PrivacySettings';
import { cn } from '../lib/utils';
import { tr } from '../i18n/tr';
import {
  parseScreenStatus,
  screenLabels,
  shortcutHint,
  shortcutNote,
  withApp,
  withoutApp,
} from '../features/screen/screenSettingsModel';
import type { ScreenStatus } from '../features/screen/screenSettingsModel';

const FOCUS_RING =
  'focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2 focus-visible:ring-offset-shodh-surface';

const FIELD =
  'h-8 rounded-lg border border-shodh-border bg-shodh-ground px-2 text-small text-shodh-text disabled:opacity-50';

const BUTTON =
  'h-8 px-3 rounded-lg text-small font-medium bg-shodh-raised-2 text-shodh-text hover:bg-shodh-raised-3 disabled:opacity-50 disabled:cursor-not-allowed';

/** The part's root (the launch tour scrolls to it). */
export const SCREEN_SETTINGS = 'screen-settings';

/**
 * Settings → General → Screen: the shortcut that reads the window in front, and the
 * apps never read. Only the user can change these (the assistant has no tool for them).
 */
export default function ScreenSettings() {
  const [status, setStatus] = useState<ScreenStatus | null>(null);
  const [saving, setSaving] = useState(false);
  const [shortcut, setShortcut] = useState('');
  const [newApp, setNewApp] = useState('');
  const shortcutId = useId();
  const appId = useId();
  const labels = screenLabels();

  useEffect(() => {
    let cancelled = false;
    const load = () => {
      invoke<unknown>('screen_context_status')
        .then(next => {
          const parsed = parseScreenStatus(next);
          if (!cancelled && parsed) {
            setStatus(parsed);
            setShortcut(parsed.shortcut);
          }
        })
        .catch(err => notify.error('Screen settings could not be loaded', { description: String(err) }));
    };
    load();
    const unsubscribe = onAppSettingsChanged(load);
    return () => {
      cancelled = true;
      unsubscribe();
    };
  }, []);

  const save = async (run: () => Promise<unknown>, failure: string) => {
    setSaving(true);
    try {
      const parsed = parseScreenStatus(await run());
      if (parsed) {
        setStatus(parsed);
        setShortcut(parsed.shortcut);
      }
    } catch (err) {
      notify.error(failure, { description: String(err) });
    } finally {
      setSaving(false);
    }
  };

  if (!status) {
    return <p className="m-0 text-small text-shodh-text-muted">{tr('settings.screenSettings.loading')}</p>;
  }

  const note = shortcutNote(status);
  const shortcutChanged = shortcut.trim() !== '' && shortcut.trim() !== status.shortcut;
  const saveApps = (apps: string[]) =>
    void save(() => invoke('set_screen_blocked_apps', { apps }), 'The list was not saved');

  return (
    <div className="flex flex-col gap-4" data-testid={SCREEN_SETTINGS}>
      <p className="m-0 text-body font-semibold text-shodh-text">{labels.row}</p>
      <SwitchRow
        label={labels.toggle}
        description={shortcutHint(status)}
        checked={status.enabled}
        disabled={saving}
        onChange={enabled => void save(() => invoke('set_screen_context_enabled', { enabled }), 'The setting was not saved')}
      />
      <form
        className="flex flex-wrap items-center gap-2"
        onSubmit={e => {
          e.preventDefault();
          if (shortcutChanged) {
            void save(() => invoke('set_screen_context_shortcut', { shortcut: shortcut.trim() }), 'The shortcut was not saved');
          }
        }}
      >
        <label htmlFor={shortcutId} className="m-0 text-small font-medium text-shodh-text min-w-24">{labels.shortcut}</label>
        <input
          id={shortcutId}
          value={shortcut}
          disabled={saving}
          spellCheck={false}
          autoComplete="off"
          onChange={e => setShortcut(e.target.value)}
          className={cn(FIELD, 'w-48', FOCUS_RING)}
        />
        <button type="submit" disabled={saving || !shortcutChanged} className={cn(BUTTON, FOCUS_RING)}>
          {tr('settings.screenSettings.save')}
        </button>
        {note && (
          <span className="text-small font-medium text-shodh-warning" role="status">{note}</span>
        )}
      </form>
      <div className="flex flex-col gap-2">
        <label htmlFor={appId} className="m-0 text-small font-medium text-shodh-text">{labels.neverRead}</label>
        <p className="m-0 text-small text-shodh-text-muted">{tr('settings.screenSettings.passwordManagersAreNeverRead')}</p>
        {status.blockedApps.length > 0 && (
          <ul className="m-0 p-0 list-none flex flex-wrap gap-1.5">
            {status.blockedApps.map(app => (
              <li key={app} className="inline-flex items-center gap-1 h-7 ps-2.5 pe-1 rounded-full bg-shodh-raised-2 text-small text-shodh-text">
                {app}
                <button
                  type="button"
                  disabled={saving}
                  aria-label={tr('settings.screenSettings.removeApp', { app })}
                  onClick={() => saveApps(withoutApp(status.blockedApps, app))}
                  className={cn('target-24 inline-flex items-center justify-center w-5 h-5 rounded-full text-shodh-text-muted hover:text-shodh-text disabled:opacity-50', FOCUS_RING)}
                >
                  <X size={12} aria-hidden="true" />
                </button>
              </li>
            ))}
          </ul>
        )}
        <form
          className="flex flex-wrap items-center gap-2"
          onSubmit={e => {
            e.preventDefault();
            const next = withApp(status.blockedApps, newApp);
            if (next.length !== status.blockedApps.length) {
              saveApps(next);
              setNewApp('');
            }
          }}
        >
          <input
            id={appId}
            value={newApp}
            disabled={saving}
            placeholder={tr('settings.screenSettings.appName')}
            autoComplete="off"
            onChange={e => setNewApp(e.target.value)}
            className={cn(FIELD, 'w-48', FOCUS_RING)}
          />
          <button type="submit" disabled={saving || newApp.trim() === ''} className={cn(BUTTON, FOCUS_RING)}>
            {tr('settings.screenSettings.add')}
          </button>
        </form>
      </div>
    </div>
  );
}
