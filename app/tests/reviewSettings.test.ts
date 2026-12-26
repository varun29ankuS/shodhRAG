/**
 * Settings → General → Daily review (src/features/issues/reviewSettings.ts): each state of the
 * model help's switch, where the issues' titles go, and when the review runs and ran.
 *   node --experimental-strip-types --test app/tests/reviewSettings.test.ts
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { setFormatLocale } from '../src/i18n/format.ts';
import { checksTasks, helpSwitch, lastReview, parseReviewSettings } from '../src/features/issues/reviewSettings.ts';
import type { ReviewSettings } from '../src/features/issues/reviewSettings.ts';
import type { ReviewToday } from '../src/features/issues/review.ts';
import { source, withoutComments } from './moduleGraph.ts';

setFormatLocale('en-GB');

const settings = (fields: Partial<ReviewSettings> = {}): ReviewSettings => ({
  modelPass: false, model: 'Gemini 2.5 Flash', sharesChat: true, sentTo: 'Google', blocked: null, ...fields,
});

test('off, on and saving', () => {
  const off = helpSwitch(settings(), 'ready');
  assert.deepEqual([off.checked, off.disabled, off.line, off.toModels, off.saving, off.problem], [false, false, '1 model call a day', false, false, null]);
  const on = helpSwitch(settings({ modelPass: true }), 'ready');
  assert.deepEqual([on.checked, on.disabled], [true, false]);
  const saving = helpSwitch(settings(), 'saving');
  assert.deepEqual([saving.disabled, saving.saving], [true, true]);
});

test('where the titles go is said before it is turned on, the model once it is', () => {
  const off = helpSwitch(settings(), 'ready');
  assert.deepEqual([off.model, off.sends], [null, 'Sends issue titles and details to Google']);
  const cloud = helpSwitch(settings({ modelPass: true }), 'ready');
  assert.equal(cloud.model, 'Gemini 2.5 Flash · shares chat’s limit');
  assert.equal(cloud.sends, 'Sends issue titles and details to Google');
  const own = helpSwitch(settings({ modelPass: true, sharesChat: false, model: 'Qwen3 8B', sentTo: null }), 'ready');
  assert.equal(own.model, 'Qwen3 8B');
  assert.equal(own.sends, null, 'they stay on this computer');
});

test('a switch that cannot run says why; one left on can still be turned off', () => {
  const local = helpSwitch(settings({ blocked: 'local_only' }), 'ready');
  assert.deepEqual([local.disabled, local.line, local.toModels, local.model, local.sends], [true, 'Off while Local-only is on', false, null, null]);
  const none = helpSwitch(settings({ blocked: 'no_model', model: null, sentTo: null }), 'ready');
  assert.deepEqual([none.disabled, none.line, none.toModels], [true, 'Needs a model', true]);
  const unusable = helpSwitch(settings({ blocked: 'unusable' }), 'ready');
  assert.deepEqual([unusable.line, unusable.toModels], ['Its model can’t be used now', true]);
  const left = helpSwitch(settings({ modelPass: true, blocked: 'local_only' }), 'ready');
  assert.deepEqual([left.checked, left.disabled], [true, false]);
});

test('a save that failed says so, and the switch works again', () => {
  const failed = helpSwitch(settings(), 'failed');
  assert.deepEqual([failed.checked, failed.disabled, failed.problem], [false, false, 'Couldn’t save. Try again.']);
});

test('the answer is read field by field', () => {
  assert.deepEqual(parseReviewSettings({ modelPass: true, model: 'M', sharesChat: false, sentTo: null, blocked: null }),
    { modelPass: true, model: 'M', sharesChat: false, sentTo: null, blocked: null });
  assert.equal(parseReviewSettings({ modelPass: true, sharesChat: false, blocked: 'a_newer_one' })?.blocked, 'unusable');
  assert.equal(parseReviewSettings({ sharesChat: false }), null);
  assert.equal(parseReviewSettings(null), null);
});

// Thursday 11 December 2025, 10:30 local.
const NOW = new Date(2025, 11, 11, 10, 30);
const at = (day: number) => new Date(2025, 11, day, 9, 0).toISOString();
const today = (fields: Partial<ReviewToday>): ReviewToday => ({
  state: 'done', runId: 'run-1', finishedAt: at(11), summary: null, error: null, findings: [], total: 4, decided: 0,
  more: 0, nextAt: at(12), ...fields,
});

test('when the first review runs, and when the last one ran', () => {
  assert.equal(checksTasks(), 'Checks your tasks at 09:00');
  const never = { state: 'never', runId: null, finishedAt: null, total: 0 } as const;
  assert.equal(lastReview(today(never), NOW), 'First review at 09:00');
  assert.match(lastReview(today({ ...never, nextAt: at(14) }), NOW) ?? '', /^First review at .*14 Dec, 09:00$/);
  assert.equal(lastReview(today({ ...never, nextAt: null }), NOW), null);
  assert.equal(lastReview(today({}), NOW), 'Last review 09:00 · 4 suggestions');
  assert.equal(lastReview(today({ total: 1 }), NOW), 'Last review 09:00 · 1 suggestion');
  assert.equal(lastReview(today({ total: 0 }), NOW), 'Last review 09:00 · nothing to fix');
  assert.match(lastReview(today({ finishedAt: at(10) }), NOW) ?? '', /^Last review .*10 Dec, 09:00 · 4 suggestions$/);
  assert.equal(lastReview(today({ state: 'skipped', total: 0 }), NOW), 'Last review 09:00 · nothing to review');
  assert.equal(lastReview(today({ state: 'running' }), NOW), 'Checking your tasks…');
  assert.equal(lastReview(today({ state: 'failed' }), NOW), 'Review couldn’t run');
});

test('the switch calls its own commands, by their literal names, and sits after Background', () => {
  const api = withoutComments(source('features/issues/reviewApi.ts'));
  assert.match(api, /invoke<unknown>\('review_settings_get'\)/);
  assert.match(api, /invoke<unknown>\('review_settings_set', \{ modelPass \}\)/);
  assert.match(withoutComments(source('components/shell/SettingsView.tsx')), /<BackgroundSettings \/>\s*<ReviewSettings \/>/);
});
