/** The personality's commands (`app/src-tauri/src/personality/commands.rs`), by their literal names. */
import { invoke } from '@tauri-apps/api/core';
import { tr } from '../../i18n/tr';
import { parsePersonality } from './model';
import type { PersonalityPrefs, PersonalitySettings } from './model';

function known(value: unknown): PersonalitySettings {
  const settings = parsePersonality(value);
  if (!settings) throw new Error(tr('settings.personality.couldNotLoad'));
  return settings;
}

export const personalityApi = {
  get: async () => known(await invoke<unknown>('personality_get')),
  set: async (prefs: PersonalityPrefs) => known(await invoke<unknown>('personality_set', { prefs })),
};
