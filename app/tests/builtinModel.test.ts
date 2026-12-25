/**
 * The built-in model card: which model it is about, and the state it shows, for each status
 * the backend sends (`builtin_model_commands.rs`). Run with Node 22.6+:
 *   node --experimental-strip-types --test app/tests/builtinModel.test.ts
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import type { BuiltInRequest, BuiltInStatus, OfferedModel } from '../src/features/builtinModel/builtinCard.ts';
import { NO_REQUEST, cardView, chatWait, gigabytes, percent, settled } from '../src/features/builtinModel/builtinCard.ts';

const offered = (id: string, more: Partial<OfferedModel> = {}): OfferedModel => ({
  id, name: id.toUpperCase(), license: 'Apache-2.0', page: 'https://huggingface.co/x', sizeBytes: 3e9, memoryGb: 8, fits: true, onDisk: { kind: 'no' }, ...more,
});
const status = (more: Partial<BuiltInStatus> = {}): BuiltInStatus => ({
  supported: true,
  engineInstalled: true,
  recommended: 'small',
  models: [offered('small'), offered('large', { fits: false })],
  own: [],
  download: null,
  run: { kind: 'stopped' },
  reading: null,
  chosen: null,
  graphicsFailure: null,
  settingUp: null,
  measured: [],
  ...more,
});
const request = (more: Partial<BuiltInRequest>): BuiltInRequest => ({ ...NO_REQUEST, ...more });
const yes = { kind: 'yes' } as const;

test('a new install is offered the recommended model, the others below it', () => {
  const view = cardView(status());
  assert.equal(view.main?.id, 'small');
  assert.equal(view.main?.recommended, true);
  assert.deepEqual(view.main?.state, { kind: 'absent' });
  assert.deepEqual(view.others.map(o => o.id), ['large']);
  assert.equal(view.busy, false);
  assert.equal(cardView(status({ recommended: null })).main, null, 'too little memory: no model is the card\'s');
});

test('every step of getting a model ready is a state of its own', () => {
  const progress = { step: 'downloading' as const, bytes: 1e9, total: 3e9 };
  const asked = request({ using: 'small' });
  const states = [
    cardView(status(), asked),
    cardView(status({ download: { model: 'small', progress } }), asked),
    cardView(status({ download: { model: 'small', progress } }), request({ using: 'small', stopping: true })),
    cardView(status({ models: [offered('small', { onDisk: yes })], run: { kind: 'starting', model: 'small', step: 'loading' } }), asked),
    cardView(status({ models: [offered('small', { onDisk: yes })], run: { kind: 'starting', model: 'small', step: 'comparing' } }), asked),
    cardView(status({ models: [offered('small', { onDisk: yes })], run: { kind: 'starting', model: 'small', step: 'loading' } }), request({ using: 'small', stopping: true })),
    cardView(status({ models: [offered('small', { onDisk: yes })], run: { kind: 'ready', model: 'small', processor: 'cpu' }, chosen: 'small' })),
    cardView(status({ models: [offered('small', { onDisk: yes })], chosen: 'small' })),
    cardView(status({ models: [offered('small', { onDisk: yes })], run: { kind: 'failed', model: 'small', reason: 'Out of memory' } })),
  ];
  assert.deepEqual(states.map(v => v.main?.state), [
    { kind: 'starting', step: 'loading', stopping: false },
    { kind: 'downloading', progress, stopping: false },
    { kind: 'downloading', progress, stopping: true },
    { kind: 'starting', step: 'loading', stopping: false },
    { kind: 'starting', step: 'comparing', stopping: false },
    { kind: 'starting', step: 'loading', stopping: true },
    { kind: 'ready', processor: 'cpu' },
    { kind: 'ready', processor: null },
    { kind: 'failed', reason: 'Out of memory' },
  ]);
  assert.deepEqual(states.map(v => v.busy), [true, true, true, true, true, true, false, false, false]);
});

test('the agent runtime comes with the model, as a step of its own', () => {
  const view = cardView(status(), request({ using: 'small', runtime: { bytes: 1, total: 4, waiting: true } }));
  assert.deepEqual(view.main?.state, { kind: 'runtime', bytes: 1, total: 4, waiting: true, stopping: false });
  assert.equal(view.busy, true);
});

test('without its engine the chosen model is not ready: it asks to download it', () => {
  const models = [offered('small', { onDisk: yes }), offered('large')];
  assert.deepEqual(cardView(status({ models, chosen: 'small', engineInstalled: false })).main?.state, { kind: 'engineMissing' });
  const own = [{ id: 'own-1', name: 'Mine', path: 'D:/mine.gguf', found: true }];
  assert.deepEqual(cardView(status({ own, chosen: 'own-1', engineInstalled: false })).main?.state, { kind: 'engineMissing' });
  assert.deepEqual(cardView(status({ models, engineInstalled: false })).main?.state, { kind: 'downloaded' });
});

test('a stopped download goes on from where it was', () => {
  const view = cardView(status({ models: [offered('small', { onDisk: { kind: 'part', bytes: 5 } })] }));
  assert.deepEqual(view.main?.state, { kind: 'partial', bytes: 5 });
});

test('the model that answers stays visible; another one\'s progress or failure is its own', () => {
  const both = [offered('small', { onDisk: yes }), offered('large')];
  const chosen = status({ models: both, chosen: 'small' });
  assert.equal(cardView(chosen).main?.id, 'small');
  const settingUp = cardView(chosen, request({ using: 'large' }));
  assert.equal(settingUp.main?.id, 'large');
  assert.deepEqual(settingUp.shown.map(e => [e.id, e.state.kind]), [['small', 'ready']]);
  const failed = cardView(chosen, request({ failure: { model: 'large', reason: 'Not enough disk space' } }));
  assert.equal(failed.main?.id, 'small');
  assert.equal(failed.main?.state.kind, 'ready');
  assert.deepEqual(failed.shown.map(e => [e.id, e.state]), [['large', { kind: 'failed', reason: 'Not enough disk space' }]]);
  assert.deepEqual(failed.others, []);
  assert.equal(failed.failure, null, 'said once, by the model');
  // Nothing chosen yet: the failed one is the card's.
  assert.equal(cardView(status({ models: both }), request({ failure: { model: 'large', reason: 'Not enough disk space' } })).main?.id, 'large');
});

test('a failure ends when the model starts after all, and not before', () => {
  const failed = request({ failure: { model: 'small', reason: 'Out of memory' } });
  const run = { kind: 'ready', model: 'small', processor: 'cpu' } as const;
  const started = status({ models: [offered('small', { onDisk: yes })], chosen: 'small', run });
  assert.equal(settled(started, failed).failure, null);
  assert.deepEqual(cardView(started, settled(started, failed)).main?.state, { kind: 'ready', processor: 'cpu' });
  assert.equal(settled(status(), failed), failed);
  assert.equal(settled({ ...started, chosen: null }, failed), failed, 'it runs, but could not be made the one that answers');
  assert.equal(settled(status({ run: { ...run, model: 'large' } }), failed), failed, 'another model says nothing of it');
});

test('an engine download from before a reload still shows, with its progress', () => {
  const progress = { step: 'downloading' as const, bytes: 1, total: 3 };
  const download = { model: null, progress };
  const own = [{ id: 'own-1', name: 'Mine', path: 'D:/mine.gguf', found: true }];
  const reloaded = cardView(status({ own, download }));
  assert.deepEqual(reloaded.engine, { progress, stopping: false });
  assert.equal(reloaded.busy, true);
  assert.equal(cardView(status({ own, download }), request({ using: 'own-1' })).engine, null, 'it is on the model that asked');
  assert.equal(cardView(status()).engine, null);
});

test('an own file is a model like the others, and says when it is gone', () => {
  const own = [{ id: 'own-1', name: 'Mine', path: 'D:/mine.gguf', found: true }];
  assert.deepEqual(cardView(status({ own, chosen: 'own-1' })).main?.state, { kind: 'ready', processor: null });
  assert.deepEqual(cardView(status({ own: [{ ...own[0], found: false }], chosen: 'own-1' })).main?.state, { kind: 'missing' });
  // The engine alone is downloaded for it.
  assert.equal(cardView(status({ own, download: { model: null, progress: null } }), request({ using: 'own-1' })).main?.state.kind, 'downloading');
});

test('a failure that belongs to no model is still shown', () => {
  assert.equal(cardView(status(), request({ failure: { model: null, reason: 'Not a GGUF file' } })).failure, 'Not a GGUF file');
  assert.equal(cardView(status(), request({ failure: { model: 'gone', reason: 'Deleted' } })).failure, 'Deleted');
});

test('sizes and progress', () => {
  assert.equal(gigabytes(3_032_091_584, String), '3 GB');
  assert.equal(gigabytes(5_680_522_464, String), '5.7 GB');
  assert.equal(percent(null), 0);
  assert.equal(percent({ step: 'checking', bytes: 0, total: 0 }), 0);
  assert.equal(percent({ step: 'downloading', bytes: 2, total: 3 }), 66);
});

test('a model that reads for the first time shows how far it is, and a chat that reads does not', () => {
  const models = [offered('small', { onDisk: yes })];
  const run = { kind: 'starting', model: 'small', step: 'reading' } as const;
  const ahead = cardView(status({ models, run, reading: { progress: 0.42, ahead: true } }));
  assert.deepEqual(ahead.main?.state, { kind: 'reading', progress: 0.42, stopping: false });
  assert.equal(ahead.busy, true);
  assert.deepEqual(cardView(status({ models, run })).main?.state, { kind: 'reading', progress: 0, stopping: false });
  const ready = { kind: 'ready', model: 'small', processor: 'cpu' } as const;
  for (const ahead of [true, false]) {
    assert.equal(cardView(status({ models, chosen: 'small', run: ready, reading: { progress: 0.42, ahead } })).main?.state.kind, 'ready');
  }
});

test('a card stops only what a card asked for', () => {
  const run = { kind: 'starting', model: 'small', step: 'loading' } as const;
  const models = [offered('small', { onDisk: yes })];
  assert.equal(cardView(status({ models, run })).main?.stoppable, false, 'a chat started it');
  assert.equal(cardView(status({ models, run, settingUp: 'small' })).main?.stoppable, true, 'before a reload, or in another window');
  assert.equal(cardView(status({ models, run }), request({ using: 'small' })).main?.stoppable, true);
});

test('a model whose speed was compared can be measured again', () => {
  const view = cardView(status({ chosen: 'small', measured: ['small'], models: [offered('small', { onDisk: yes }), offered('large', { onDisk: yes })] }));
  assert.equal(view.main?.measured, true);
  assert.equal(view.others[0].measured, false);
});

test('a chat shows what its own model does, and only a built-in one', () => {
  const reading = { progress: 0.426, ahead: false };
  const comparing = { kind: 'starting', model: 'qwen3.5-2b', step: 'comparing' } as const;
  const ready = { kind: 'ready', model: 'qwen3.5-2b', processor: 'cpu' } as const;
  const model = 'shodh-builtin/qwen3.5-2b';
  assert.deepEqual(chatWait(ready, reading, model), { kind: 'reading', percent: 42 });
  assert.deepEqual(chatWait(null, reading, model), { kind: 'reading', percent: 42 });
  assert.deepEqual(chatWait(comparing, null, model), { kind: 'comparing' });
  assert.equal(chatWait(ready, null, model), null);
  for (const other of [null, 'openrouter/x']) {
    assert.equal(chatWait(comparing, reading, other), null, 'another chat, or a model not known yet');
  }
});
