/** The notices' commands (`app/src-tauri/src/notices/commands.rs`), by their literal names. */
import { invoke } from '@tauri-apps/api/core';
import { tr } from '../../i18n/tr';
import type { Draft } from '../automations/model';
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
  /** The user's Yes to a suggestion, as they changed it when they did. Returns the automation's id. */
  accept: (id: string, draft: Draft | null = null) => invoke<string>('notice_accept', { id, draft }),
  /** A result of the automation is before the user. Losing one costs a wrong offer at worst. */
  opened: (automationId: string): void => {
    invoke('notice_result_opened', { automationId }).catch(error => console.warn('An opened result was not noted:', error));
  },
  /** Takes every No to a suggestion back. */
  askAgain: async () => known(await invoke<unknown>('notice_ask_again')),
};
