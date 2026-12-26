/**
 * Shodh's personality as Settings shows it (Rust `personality/`). The words of the lines and
 * of the prompt are Rust's; here are only the choices.
 *
 * Pure (no React, no Tauri), so Node runs its tests (`app/tests/personality.test.ts`).
 */

/** `app_settings.rs::PersonalityLevel`, the least first. */
export const LEVELS = ['off', 'light', 'playful'] as const;
export type Level = (typeof LEVELS)[number];

/** `app_settings.rs::MAX_NAME_CHARS` and `MAX_CITY_CHARS`. */
export const MAX_NAME_CHARS = 24;
export const MAX_CITY_CHARS = 40;

/** The part of Settings → General, for the launch tour to scroll to. */
export const PERSONALITY_SETTINGS = 'personality-settings';

/** `personality/found.rs`: what Shodh found itself changed. */
export const PERSONALITY_CHANGED_EVENT = 'personality-changed';

/** `app_settings.rs::PersonalityPrefs`: what the user chose and typed. */
export interface PersonalityPrefs {
  level: Level;
  /** What Shodh calls the user; may be empty. */
  name: string;
  /** May be empty, and may be a place Shodh does not know. */
  city: string;
}

/** `personality/commands.rs::PersonalitySettings`. */
export interface PersonalitySettings {
  prefs: PersonalityPrefs;
  /** The cities to suggest. */
  cities: string[];
  /** The city is one whose festivals Shodh knows. */
  cityKnown: boolean;
  /** What Shodh found itself, used where nothing is typed; each may be empty. */
  foundName: string;
  foundCity: string;
  /** There is no city because location is off, and the system has a page to turn it on. */
  locationOff: boolean;
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

/** The command's answer, or null when it is not one. */
export function parsePersonality(value: unknown): PersonalitySettings | null {
  if (!isRecord(value) || !isRecord(value.prefs) || !Array.isArray(value.cities) || typeof value.cityKnown !== 'boolean') return null;
  const { level, name, city } = value.prefs;
  const known = LEVELS.find(l => l === level);
  if (!known || typeof name !== 'string' || typeof city !== 'string') return null;
  const { cityKnown, foundName, foundCity, locationOff } = value;
  if (typeof foundName !== 'string' || typeof foundCity !== 'string' || typeof locationOff !== 'boolean') return null;
  const cities = value.cities.filter((c): c is string => typeof c === 'string');
  return { prefs: { level: known, name, city }, cities, cityKnown, foundName, foundCity, locationOff };
}

/** The level an arrow key moves to from `level`, around the ends. */
export function nextLevel(level: Level, step: 1 | -1): Level {
  return LEVELS[(LEVELS.indexOf(level) + step + LEVELS.length) % LEVELS.length];
}
