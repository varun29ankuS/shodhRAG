import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { mayDictate } from '../src/features/ask/dictationGate.ts';

const settings = (localOnly: boolean) => async () => ({ policy: { localOnly, webAccess: true } });

test('the microphone opens only when Local-only mode is known to be off', async () => {
  assert.equal(await mayDictate(settings(false)), 'yes');
  assert.equal(await mayDictate(settings(true)), 'local-only');
  assert.equal(await mayDictate(async () => null), 'unknown');
  assert.equal(await mayDictate(async () => { throw new Error('no backend'); }), 'unknown');
});

test('dictation asks first, and stops when Local-only mode is turned on', () => {
  const hook = readFileSync(new URL('../src/features/ask/useVoiceInput.ts', import.meta.url), 'utf8');
  const asked = hook.indexOf('await mayDictate(getAppSettings)');
  const started = hook.indexOf('recognition.start()');
  assert.ok(asked > 0 && started > asked, 'the answer comes before the microphone opens');
  assert.equal(hook.split('recognition.start()').length, 2, 'it is opened in one place');
  assert.match(hook, /onAppSettingsChanged\(settings => \{\s*if \(settings\.policy\.localOnly\) recognitionRef\.current\?\.stop\(\);/);
});
