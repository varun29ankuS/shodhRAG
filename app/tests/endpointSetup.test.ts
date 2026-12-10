/**
 * Settings → Model → Your own API: what the Sarvam and OpenAI-compatible cards and
 * their setups show in every state, the "Not encrypted" and Local-only rules, the
 * names models go by, removal, and reading saved endpoints. Run with Node 22.6+:
 *   node --experimental-strip-types --test app/tests/endpointSetup.test.ts
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import {
  IDLE,
  addressHost,
  allowedInLocalOnly,
  cardSummary,
  endpointModels,
  endpointTitle,
  filterModels,
  isLoopbackUrl,
  isNotEncrypted,
  providerLabel,
  removalImpact,
  removalWarning,
  setupStatus,
} from '../src/features/modelPicker/endpointSetup.ts';
import type { SetupInput, SetupPhase } from '../src/features/modelPicker/endpointSetup.ts';
import { CONNECT_CODES, EMPTY_MODEL_PREFS, readEndpoint, readModelPrefs } from '../src/features/modelPicker/modelTypes.ts';
import type { ConnectError, ConnectErrorCode, Endpoint, EndpointConnected } from '../src/features/modelPicker/modelTypes.ts';

const SARVAM: Endpoint = {
  provider: 'sarvam',
  url: 'https://api.sarvam.ai/v2',
  name: null,
  models: [{ id: 'sarvam-m', context: 131072, access: 'public' }, { id: 'sarvam-105b' }],
  byId: [],
  listedAtMs: 1_765_000_000_000,
  keyRequired: true,
};

const LAB: Endpoint = {
  provider: 'custom',
  url: 'http://192.168.1.20:8000/v1',
  name: 'Lab vLLM',
  models: [{ id: 'qwen3-32b' }],
  byId: ['llama-3.3-70b'],
  listedAtMs: 1_765_000_000_000,
  keyRequired: false,
};

const LOCAL: Endpoint = { ...LAB, url: 'http://127.0.0.1:8000/v1', name: null };

function input(overrides: Partial<SetupInput>): SetupInput {
  return { provider: 'custom', saved: null, keyOk: false, localOnly: false, phase: IDLE, ...overrides };
}

function failed(code: ConnectErrorCode, message = 'The provider said no.'): SetupPhase {
  const error: ConnectError = { code, message, candidates: [] };
  return { kind: 'failed', error };
}

function done(endpoint: Endpoint, state: EndpointConnected['state'], extra: Partial<EndpointConnected> = {}): SetupPhase {
  return {
    kind: 'done',
    result: { endpoint, label: 'x', state, tryV1: false, encrypted: !isNotEncrypted(endpoint.url), onDevice: false, ...extra },
  };
}

test('not connected: the form, with Connect as its one action', () => {
  const status = setupStatus(input({ provider: 'sarvam' }));
  assert.deepEqual(status, { state: 'not_connected', label: 'Not connected', detail: null, tone: 'neutral', action: 'connect' });
  assert.equal(setupStatus(input({})).action, 'connect');
});

test('checking: a busy line and no action while the one model-list request runs', () => {
  const status = setupStatus(input({ provider: 'sarvam', phase: { kind: 'checking' } }));
  assert.equal(status.state, 'checking');
  assert.equal(status.tone, 'busy');
  assert.equal(status.action, null);
  // A refresh of a connected endpoint shows the same state.
  assert.equal(setupStatus(input({ saved: LAB, keyOk: true, phase: { kind: 'checking' } })).state, 'checking');
});

test('connected: the model count, and picking a model from the list', () => {
  const status = setupStatus(input({ saved: SARVAM, provider: 'sarvam', keyOk: true, phase: done(SARVAM, 'listed') }));
  assert.equal(status.state, 'connected');
  assert.equal(status.label, 'Connected · 2 models');
  assert.equal(status.tone, 'ok');
  assert.equal(status.action, 'pick_model');
  // Read back from the settings later (no check this session), the same.
  assert.equal(setupStatus(input({ saved: LAB, keyOk: true })).label, 'Connected · 2 models');
  assert.equal(setupStatus(input({ saved: { ...LAB, byId: [] }, keyOk: true })).label, 'Connected · 1 model');
});

test('every refusal has its own label, its message, and the one action that fixes it', () => {
  const cases: [ConnectErrorCode, string, string, string | null][] = [
    ['rejected', 'rejected', 'Key rejected', 'fix_key'],
    ['needs_key', 'needs_key', 'Key needed', 'fix_key'],
    ['missing_key', 'key_missing', 'Key missing', 'fix_key'],
    ['not_openai', 'not_openai', 'Not an OpenAI API', 'fix_address'],
    ['redirect', 'redirect', 'Redirected', 'fix_address'],
    ['insecure', 'insecure', 'Plain http refused', 'fix_address'],
    ['unreachable', 'unreachable', "Can't reach", 'check_again'],
    ['local_only', 'local_only', 'Local-only on', null],
    ['invalid', 'invalid', 'Not valid', null],
    ['failed', 'failed', 'Not connected', 'check_again'],
  ];
  for (const [code, state, label, action] of cases) {
    const status = setupStatus(input({ phase: failed(code, `message for ${code}`) }));
    assert.equal(status.state, state, code);
    assert.equal(status.label, label, code);
    assert.equal(status.action, action, code);
    // The backend's own line is shown, never swallowed.
    assert.equal(status.detail, `message for ${code}`, code);
    assert.ok(status.label.split(' ').length <= 4, `${code}: a short label`);
  }
  // The address rule's refusal of plain http to a host name says what to do.
  const hostname = setupStatus(input({ phase: failed('insecure', 'Plain http works only with an IP address. Use the IP address, or https.') }));
  assert.match(hostname.detail ?? '', /Use the IP address, or https\.$/);
  assert.equal(hostname.tone, 'error');
});

test('rate limited or out of credit: the key is right, and Check again', () => {
  const status = setupStatus(input({ saved: SARVAM, provider: 'sarvam', keyOk: true, phase: done(SARVAM, 'limited', { message: 'Rate limit exceeded' }) }));
  assert.deepEqual(status, { state: 'limited', label: 'Key OK · limited', detail: 'Rate limit exceeded', tone: 'warn', action: 'check_again' });
  assert.equal(setupStatus(input({ saved: SARVAM, provider: 'sarvam', keyOk: true, phase: done(SARVAM, 'limited') })).detail, 'Out of credit or rate-limited.');
});

test('no model list: connected, add a model by id, and the /v1 hint when the server gave it', () => {
  const unlisted: Endpoint = { ...LAB, models: [], byId: [], listedAtMs: null };
  const status = setupStatus(input({ saved: unlisted, keyOk: true, phase: done(unlisted, 'no_list', { tryV1: true }) }));
  assert.equal(status.state, 'no_list');
  assert.equal(status.label, 'Connected · no list');
  assert.equal(status.action, 'add_model');
  assert.match(status.detail ?? '', /Try adding \/v1/);
  assert.equal(setupStatus(input({ saved: unlisted, keyOk: true, phase: done(unlisted, 'no_list') })).detail, 'Add a model by id.');
  // Read back later from the settings: still no list.
  assert.equal(setupStatus(input({ saved: unlisted, keyOk: true })).state, 'no_list');
});

test('a list with no models: said, with Check again', () => {
  const empty: Endpoint = { ...LAB, models: [], byId: [] };
  const status = setupStatus(input({ saved: empty, keyOk: true }));
  assert.equal(status.state, 'no_models');
  assert.equal(status.action, 'check_again');
});

test('a saved endpoint whose key is gone asks for the key', () => {
  const status = setupStatus(input({ saved: SARVAM, provider: 'sarvam', keyOk: false }));
  assert.equal(status.state, 'key_missing');
  assert.equal(status.action, 'fix_key');
});

test('Local-only: Sarvam and a server on the network are off, with the reason; a loopback server works', () => {
  const sarvam = setupStatus(input({ provider: 'sarvam', localOnly: true }));
  assert.equal(sarvam.state, 'local_only');
  assert.equal(sarvam.action, null);
  assert.ok(sarvam.detail);
  assert.equal(cardSummary({ provider: 'sarvam', saved: null, keyOk: false, localOnly: true }).disabled, true);
  assert.ok(cardSummary({ provider: 'sarvam', saved: null, keyOk: false, localOnly: true }).reason);

  // The own server can still be set up, for an address on this computer.
  const custom = setupStatus(input({ localOnly: true }));
  assert.equal(custom.action, 'connect');
  assert.equal(cardSummary({ provider: 'custom', saved: null, keyOk: false, localOnly: true }).disabled, false);

  assert.equal(setupStatus(input({ saved: LAB, keyOk: true, localOnly: true })).state, 'local_only');
  assert.equal(cardSummary({ provider: 'custom', saved: LAB, keyOk: true, localOnly: true }).label, 'Off in Local-only');
  assert.equal(setupStatus(input({ saved: LOCAL, keyOk: true, localOnly: true })).state, 'connected');
  assert.equal(cardSummary({ provider: 'custom', saved: LOCAL, keyOk: true, localOnly: true }).label, 'Connected');

  assert.equal(allowedInLocalOnly(SARVAM), false);
  assert.equal(allowedInLocalOnly(LAB), false);
  assert.equal(allowedInLocalOnly(LOCAL), true);
  // Sarvam is never on this computer, whatever its address says.
  assert.equal(allowedInLocalOnly({ provider: 'sarvam', url: 'http://127.0.0.1:1/v2' }), false);
});

test('loopback is decided as catalog_fetch::is_loopback_url decides it', () => {
  assert.ok(isLoopbackUrl('http://127.0.0.1:11434'));
  assert.ok(isLoopbackUrl('http://localhost:11434'));
  assert.ok(isLoopbackUrl('http://[::1]:11434'));
  assert.ok(isLoopbackUrl('https://127.8.9.10/v1'));
  assert.ok(isLoopbackUrl('http://LOCALHOST:8000/v1'));
  assert.ok(!isLoopbackUrl('http://10.0.0.5:11434'));
  assert.ok(!isLoopbackUrl('http://ollama.example.com'));
  assert.ok(!isLoopbackUrl('file:///etc/passwd'));
  assert.ok(!isLoopbackUrl('127.0.0.1:11434'));
  assert.ok(!isLoopbackUrl('http://localhost.example.com/v1'));
  assert.ok(!isLoopbackUrl('not a url'));
});

test('"Not encrypted" is plain http, exactly as model_choice::is_encrypted says', () => {
  assert.equal(isNotEncrypted('http://192.168.1.20:8000/v1'), true);
  assert.equal(isNotEncrypted('http://[fd00::5]:8000/v1'), true);
  assert.equal(isNotEncrypted('http://127.0.0.1:8000/v1'), true);
  assert.equal(isNotEncrypted('https://api.sarvam.ai/v2'), false);
  assert.equal(isNotEncrypted('https://10.0.0.5/v1'), false);
  assert.equal(isNotEncrypted('garbage'), false);
});

test('cards: a short line under the name, and Connect or Manage', () => {
  assert.deepEqual(cardSummary({ provider: 'sarvam', saved: null, keyOk: false, localOnly: false }), {
    label: 'Indian models',
    tone: 'neutral',
    action: 'Connect',
    disabled: false,
    reason: null,
  });
  assert.equal(cardSummary({ provider: 'custom', saved: null, keyOk: false, localOnly: false }).label, 'vLLM, gateways');
  assert.equal(cardSummary({ provider: 'sarvam', saved: SARVAM, keyOk: true, localOnly: false }).action, 'Manage');
  assert.equal(cardSummary({ provider: 'sarvam', saved: SARVAM, keyOk: false, localOnly: false }).label, 'Key missing');
});

test('the names models go by: Sarvam, the server\'s name, else its host', () => {
  assert.equal(endpointTitle(SARVAM), 'Sarvam');
  assert.equal(endpointTitle(LAB), 'Lab vLLM');
  assert.equal(endpointTitle({ ...LAB, name: null }), '192.168.1.20:8000');
  assert.equal(endpointTitle({ ...LAB, name: '  ' }), '192.168.1.20:8000');
  assert.equal(addressHost('https://gw.example.com/v1'), 'gw.example.com');
  assert.equal(providerLabel('custom', [LAB]), 'Lab vLLM');
  assert.equal(providerLabel('custom', []), 'OpenAI-compatible');
  assert.equal(providerLabel('openrouter', [LAB]), 'OpenRouter');
});

test('models: the listed ones, then those added by id, searchable', () => {
  assert.deepEqual(endpointModels(LAB).map(m => m.id), ['qwen3-32b', 'llama-3.3-70b']);
  assert.deepEqual(endpointModels({ ...LAB, byId: ['qwen3-32b'] }).map(m => m.id), ['qwen3-32b']);
  assert.deepEqual(filterModels(endpointModels(SARVAM), 'PUBLIC').map(m => m.id), ['sarvam-m']);
  assert.deepEqual(filterModels(endpointModels(SARVAM), '105').map(m => m.id), ['sarvam-105b']);
  assert.equal(filterModels(endpointModels(SARVAM), '  ').length, 2);
});

test('removing says plainly when the model in use, or the backup, was on it', () => {
  const prefs = { ...EMPTY_MODEL_PREFS };
  const none = removalImpact('sarvam', { provider: 'openrouter', model: 'a/b' }, prefs);
  assert.deepEqual(none, { current: false, backup: false });
  assert.equal(removalWarning('sarvam', 'Sarvam', none), 'Answers stop using Sarvam.');

  const current = removalImpact('sarvam', { provider: 'sarvam', model: 'sarvam-m' }, prefs);
  assert.equal(current.current, true);
  assert.equal(removalWarning('sarvam', 'Sarvam', current), 'Your current model uses Sarvam.');
  // The saved choice counts even when another model answers this session.
  assert.equal(removalImpact('custom', null, { ...prefs, chosen: { provider: 'custom', model: 'qwen3-32b' } }).current, true);

  const backup = removalImpact('custom', null, { ...prefs, fallback: { provider: 'custom', model: 'qwen3-32b' } });
  assert.deepEqual(backup, { current: false, backup: true });
  assert.equal(removalWarning('custom', 'Lab vLLM', backup), 'Your backup model uses Lab vLLM.');
  assert.equal(removalWarning('custom', 'Lab vLLM', { current: true, backup: true }), 'Your model and backup use Lab vLLM.');
});

test('saved endpoints are read from the settings, and anything else is dropped', () => {
  const prefs = readModelPrefs({
    endpoints: [
      { ...LAB, models: [{ id: 'qwen3-32b', context: 32768, maxOutput: -1, access: ' ' }, { id: '' }, 7] },
      { provider: 'openrouter', url: 'https://x' },
      { provider: 'sarvam' },
      { provider: 'sarvam', url: 'https://api.sarvam.ai/v2', keyRequired: 'no' },
    ],
  });
  assert.equal(prefs.endpoints.length, 2);
  assert.deepEqual(prefs.endpoints[0].models, [{ id: 'qwen3-32b', context: 32768 }]);
  assert.deepEqual(prefs.endpoints[0].byId, ['llama-3.3-70b']);
  assert.equal(prefs.endpoints[0].keyRequired, false);
  // A key is assumed needed unless the settings say otherwise (the backend's default).
  assert.equal(prefs.endpoints[1].keyRequired, true);
  assert.equal(prefs.endpoints[1].listedAtMs, null);
  assert.deepEqual(readModelPrefs({}).endpoints, []);
  assert.equal(readEndpoint(null), null);
});

test('every refusal code the connect commands send is known (none folds into "failed")', () => {
  const rust = readFileSync(new URL('../src-tauri/src/connect_commands.rs', import.meta.url), 'utf8');
  const sent = new Set([
    ...[...rust.matchAll(/(?:ConnectError|Self)::new\(\s*"([a-z_]+)"/g)].map(m => m[1]),
    ...[...rust.matchAll(/code: "([a-z_]+)"/g)].map(m => m[1]),
    // The address rule's refusals (`let code = match e { … => "insecure", … => "invalid" }`).
    ...[...rust.matchAll(/BaseUrlError::[A-Za-z|:_() ]+=> "([a-z_]+)",/g)].map(m => m[1]),
  ]);
  for (const code of ['needs_key', 'not_openai', 'redirect', 'insecure', 'local_only', 'runtime_missing', 'ambiguous']) {
    assert.ok(sent.has(code), `the reader sees ${code}`);
  }
  for (const code of sent) assert.ok((CONNECT_CODES as readonly string[]).includes(code), code);
});
