/** Settings → Personality: what the page reads, its words, and that Rust means the same. */
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { LEVELS, MAX_CITY_CHARS, MAX_NAME_CHARS, nextLevel, parsePersonality, PERSONALITY_CHANGED_EVENT } from '../src/features/personality/model.ts';
import { en } from '../src/i18n/en.ts';

const source = (path: string) => readFileSync(new URL(`../${path}`, import.meta.url), 'utf8');

test('the answer of the command is read whole or not at all', () => {
  const answer = { prefs: { level: 'light', name: 'Asha', city: 'Pune' }, cities: ['Mumbai', 'Pune'], cityKnown: true, foundName: 'Ravi', foundCity: '', locationOff: false };
  assert.deepEqual(parsePersonality(answer), answer);
  assert.equal(parsePersonality({ ...answer, prefs: { ...answer.prefs, level: 'loud' } }), null);
  assert.equal(parsePersonality({ ...answer, prefs: { level: 'light' } }), null);
  assert.equal(parsePersonality({ ...answer, cityKnown: undefined }), null);
  assert.equal(parsePersonality({ prefs: answer.prefs }), null);
  for (const missing of ['foundName', 'foundCity', 'locationOff']) {
    assert.equal(parsePersonality({ ...answer, [missing]: undefined }), null, missing);
  }
  assert.equal(parsePersonality(null), null);
});

test('the arrows go round the three levels', () => {
  assert.equal(nextLevel('off', 1), 'light');
  assert.equal(nextLevel('playful', 1), 'off');
  assert.equal(nextLevel('off', -1), 'playful');
});

test('the levels and the lengths are those Rust keeps', () => {
  const settings = source('src-tauri/src/app_settings.rs');
  const levels = /pub enum PersonalityLevel \{([^}]*)\}/.exec(settings);
  assert.ok(levels);
  assert.deepEqual([...levels[1].matchAll(/^\s*(\w+),$/gm)].map(m => m[1].toLowerCase()), [...LEVELS]);
  assert.match(settings, new RegExp(`MAX_NAME_CHARS: usize = ${MAX_NAME_CHARS};`));
  assert.match(settings, new RegExp(`MAX_CITY_CHARS: usize = ${MAX_CITY_CHARS};`));
});

test('what was found is told by the event Rust sends, and never sent back', () => {
  assert.ok(source('src-tauri/src/personality/found.rs').includes(`"${PERSONALITY_CHANGED_EVENT}"`));
  const kept = /pub struct PersonalityPrefs \{([^}]*)\}/.exec(source('src-tauri/src/app_settings.rs'));
  assert.ok(kept);
  assert.doesNotMatch(kept[1], /found/i);
});

test('every word of the page is one to three words', () => {
  const words = Object.entries(en).filter(([key]) => key.startsWith('settings.personality.'));
  assert.ok(words.length >= 8);
  for (const [key, value] of words) assert.ok(value.split(' ').length <= 3, `${key}: ${value}`);
});
