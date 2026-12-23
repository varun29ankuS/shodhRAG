/**
 * The built-in model card: which model it is about, and the state it shows, for each status
 * the backend sends (`builtin_model_commands.rs`). Run with Node 22.6+:
 *   node --experimental-strip-types --test app/tests/builtinModel.test.ts
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import type { BuiltInRequest, BuiltInStatus, OfferedModel } from '../src/features/builtinModel/builtinCard.ts';
import { NO_REQUEST, cardView, gigabytes, percent } from '../src/features/builtinModel/builtinCard.ts';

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
  chosen: null,
  graphicsFailure: null,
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
    cardView(status({ models: [offered('small', { onDisk: yes })], run: { kind: 'starting', model: 'small' } }), asked),
    cardView(status({ models: [offered('small', { onDisk: yes })], run: { kind: 'ready', model: 'small', processor: 'cpu' }, chosen: 'small' })),
    cardView(status({ models: [offered('small', { onDisk: yes })], chosen: 'small' })),
    cardView(status({ models: [offered('small', { onDisk: yes })], run: { kind: 'failed', model: 'small', reason: 'Out of memory' } })),
  ];
  assert.deepEqual(states.map(v => v.main?.state), [
    { kind: 'starting' },
    { kind: 'downloading', progress, stopping: false },
    { kind: 'downloading', progress, stopping: true },
    { kind: 'starting' },
    { kind: 'ready', processor: 'cpu' },
    { kind: 'ready', processor: null },
    { kind: 'failed', reason: 'Out of memory' },
  ]);
  assert.deepEqual(states.map(v => v.busy), [true, true, true, true, false, false, false]);
});

test('the agent runtime comes with the model, as a step of its own', () => {
  const view = cardView(status(), request({ using: 'small', runtime: { bytes: 1, total: 4 } }));
  assert.deepEqual(view.main?.state, { kind: 'runtime', bytes: 1, total: 4 });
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

test('the model being set up, or the one that failed, is the card\'s, whichever was chosen', () => {
  const both = [offered('small', { onDisk: yes }), offered('large')];
  const chosen = status({ models: both, chosen: 'small' });
  assert.equal(cardView(chosen).main?.id, 'small');
  assert.equal(cardView(chosen, request({ using: 'large' })).main?.id, 'large');
  const failed = cardView(chosen, request({ failure: { model: 'large', reason: 'Not enough disk space' } }));
  assert.equal(failed.main?.id, 'large');
  assert.deepEqual(failed.main?.state, { kind: 'failed', reason: 'Not enough disk space' });
  assert.equal(failed.failure, null, 'said once, by the model');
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
