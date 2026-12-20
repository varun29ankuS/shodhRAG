/**
 * Settings → General → Screen, without React: the backend's status
 * (`screen_context/commands.rs::ScreenStatus`), the row's words and the
 * "never read" list's edits. `ScreenSettings.tsx` draws it;
 * `app/tests/screenSettings.test.ts` checks it.
 */
import { tr } from '../../i18n/tr.ts';

/** `screen_context::commands::ScreenStatus`. */
export interface ScreenStatus {
  enabled: boolean;
  shortcut: string;
  /** The shortcut is registered now. */
  registered: boolean;
  /** The last registration failed: another app or the system has it. */
  taken: boolean;
  /** Apps the user never wants read (password managers are never read anyway). */
  blockedApps: string[];
}

export function parseScreenStatus(value: unknown): ScreenStatus | null {
  if (typeof value !== 'object' || value === null) return null;
  const v = value as Record<string, unknown>;
  if (
    typeof v.enabled !== 'boolean'
    || typeof v.shortcut !== 'string'
    || typeof v.registered !== 'boolean'
    || typeof v.taken !== 'boolean'
    || !Array.isArray(v.blockedApps)
    || !v.blockedApps.every(app => typeof app === 'string')
  ) {
    return null;
  }
  return {
    enabled: v.enabled,
    shortcut: v.shortcut,
    registered: v.registered,
    taken: v.taken,
    blockedApps: v.blockedApps as string[],
  };
}

/** The row's words. */
export function screenLabels() {
  return {
    row: tr('settings.screenSettings.screen'),
    toggle: tr('settings.screenSettings.askAboutAnyWindow'),
    shortcut: tr('settings.screenSettings.shortcut'),
    neverRead: tr('settings.screenSettings.neverRead'),
  };
}

/** The line under the switch: how to use it. */
export function shortcutHint(status: ScreenStatus): string {
  return tr('settings.screenSettings.pressShortcutInAnyApp', { shortcut: status.shortcut });
}

/** What the shortcut field says beside it: "Taken" when registering it failed. */
export function shortcutNote(status: ScreenStatus): string | null {
  return status.taken ? tr('settings.screenSettings.taken') : null;
}

/** `list` with `name` added (trimmed; a name already there, in any case, is not added twice). */
export function withApp(list: readonly string[], name: string): string[] {
  const app = name.trim();
  if (!app || list.some(kept => kept.toLowerCase() === app.toLowerCase())) return [...list];
  return [...list, app];
}

/** `list` without `name`. */
export function withoutApp(list: readonly string[], name: string): string[] {
  return list.filter(kept => kept !== name);
}
