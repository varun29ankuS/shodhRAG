/** The personality's commands (`app/src-tauri/src/personality/commands.rs`), by their literal names. */
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { tr } from '../../i18n/tr';
import { parsePersonality, PERSONALITY_CHANGED_EVENT } from './model';
import type { PersonalityPrefs, PersonalitySettings } from './model';

function known(value: unknown): PersonalitySettings {
  const settings = parsePersonality(value);
  if (!settings) throw new Error(tr('settings.personality.couldNotLoad'));
  return settings;
}

export const personalityApi = {
  get: async () => known(await invoke<unknown>('personality_get')),
  set: async (prefs: PersonalityPrefs) => known(await invoke<unknown>('personality_set', { prefs })),
  /** The system's own page; which one is Rust's to say. */
  openLocationSettings: () => invoke<void>('open_location_settings'),
};

/** Calls `handler` when Shodh found something new itself; returns the unsubscribe. */
export function onPersonalityFound(handler: () => void): () => void {
  let disposed = false;
  let unlisten: (() => void) | null = null;
  listen(PERSONALITY_CHANGED_EVENT, () => handler())
    .then(fn => {
      if (disposed) fn();
      else unlisten = fn;
    })
    .catch(error => console.error(`Failed to listen for ${PERSONALITY_CHANGED_EVENT}:`, error));
  return () => {
    disposed = true;
    if (unlisten) unlisten();
  };
}
