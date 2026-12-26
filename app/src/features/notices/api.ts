/** The notices' commands (`app/src-tauri/src/notices/commands.rs`), by their literal names. */
import { invoke } from '@tauri-apps/api/core';
import { tr } from '../../i18n/tr';
import { parseNoticeSettings } from './model';
import type { NoticePrefs, NoticeSettings } from './model';

function known(value: unknown): NoticeSettings {
  const settings = parseNoticeSettings(value);
  if (!settings) throw new Error(tr('settings.notices.couldNotLoad'));
  return settings;
}

export const noticesApi = {
  settings: async () => known(await invoke<unknown>('notice_settings_get')),
  save: async (prefs: NoticePrefs) => known(await invoke<unknown>('notice_settings_set', { prefs })),
  /** The user's No: final for what the notice is about. */
  dismiss: (id: string) => invoke<boolean>('notice_dismiss', { id }),
  /** Takes every No to a suggestion back. */
  askAgain: async () => known(await invoke<unknown>('notice_ask_again')),
};
