/**
 * Settings → General → Screen, without React: the backend's status
 * (`screen_context/commands.rs::ScreenStatus`), the row's words and the
 * "never read" list's edits. `ScreenSettings.tsx` draws it;
 * `app/tests/screenSettings.test.ts` checks it.
 */
import { tr } from '../../i18n/tr.ts';
import type { DesktopPlatform } from '../../lib/startupText.ts';

/** Whether Shodh can read other windows on `platform` (`screen_context/platform/mod.rs`). */
export function screenReadable(platform: DesktopPlatform): boolean {
  return platform !== 'linux';
}

/** `screen_context::commands::ScreenStatus`. */
export interface ScreenStatus {
  enabled: boolean;
  shortcut: string;
  /** The shortcut is registered now. */
  registered: boolean;
  /** The last registration failed: another app or the system has it. */
  taken: boolean;
  /** The last registration failed for another reason (not usable, or the service did not start). */
  unavailable: boolean;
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
    || typeof v.unavailable !== 'boolean'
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
    unavailable: v.unavailable,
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

/**
 * What the shortcut field says beside it: "Taken" when another app has the shortcut,
 * "Couldn't set" when registering it failed for any other reason.
 */
export function shortcutNote(status: ScreenStatus): string | null {
  if (status.taken) return tr('settings.screenSettings.taken');
  if (status.unavailable) return tr('settings.screenSettings.couldNotSet');
  return null;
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
