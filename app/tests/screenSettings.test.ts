/**
 * Settings → General → Screen (src/features/screen/screenSettingsModel.ts): the row's
 * words, "Taken" when the shortcut could not be registered, the backend's status read
 * strictly, and the "never read" list's edits. Run with Node 22.6+:
 *   node --experimental-strip-types --test app/tests/screenSettings.test.ts
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  parseScreenStatus,
  screenLabels,
  screenReadable,
  shortcutHint,
  shortcutNote,
  withApp,
  withoutApp,
} from '../src/features/screen/screenSettingsModel.ts';
import type { ScreenStatus } from '../src/features/screen/screenSettingsModel.ts';

const status: ScreenStatus = {
  enabled: false,
  shortcut: 'Ctrl+Alt+Space',
  registered: false,
  taken: false,
  unavailable: false,
  blockedApps: [],
};

test('the row shows only where Shodh can read windows', () => {
  assert.equal(screenReadable('windows'), true);
  assert.equal(screenReadable('macos'), true);
  assert.equal(screenReadable('linux'), false);
});

test('the row reads exactly as designed', () => {
  assert.deepEqual(screenLabels(), {
    row: 'Screen',
    toggle: 'Ask about any window',
    shortcut: 'Shortcut',
    neverRead: 'Never read',
  });
  assert.equal(shortcutHint(status), 'Press Ctrl+Alt+Space in any app.');
});

test('a shortcut another app has reads as Taken; any other failure as Couldn\'t set', () => {
  assert.equal(shortcutNote({ ...status, taken: true }), 'Taken');
  assert.equal(shortcutNote({ ...status, unavailable: true }), "Couldn't set");
  assert.equal(shortcutNote({ ...status, enabled: true, registered: true }), null);
  assert.equal(shortcutNote(status), null);
});

test('the status is read strictly', () => {
  assert.deepEqual(
    parseScreenStatus({ enabled: true, shortcut: 'Option+Shift+Space', registered: true, taken: false, unavailable: false, blockedApps: ['Slack'] }),
    { enabled: true, shortcut: 'Option+Shift+Space', registered: true, taken: false, unavailable: false, blockedApps: ['Slack'] },
  );
  for (const bad of [null, 'on', {}, { ...status, taken: 'yes' }, { ...status, unavailable: undefined }, { ...status, blockedApps: [1] }, { ...status, shortcut: 7 }]) {
    assert.equal(parseScreenStatus(bad), null, JSON.stringify(bad));
  }
});

test('the never-read list adds each app once and removes the one asked', () => {
  assert.deepEqual(withApp([], '  Slack '), ['Slack']);
  assert.deepEqual(withApp(['Slack'], 'slack'), ['Slack']);
  assert.deepEqual(withApp(['Slack'], '   '), ['Slack']);
  assert.deepEqual(withApp(['Slack'], 'Microsoft Teams'), ['Slack', 'Microsoft Teams']);
  assert.deepEqual(withoutApp(['Slack', 'Microsoft Teams'], 'Slack'), ['Microsoft Teams']);
});
