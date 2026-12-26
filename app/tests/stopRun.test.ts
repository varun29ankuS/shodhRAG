/**
 * Stop while a question is on its way: before its session has an id, what is starting for
 * it (a built-in model, perhaps) is stopped and the answer ends at once.
 *   node --experimental-strip-types --test app/tests/stopRun.test.ts
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { stopTarget } from '../src/features/agent/stopRun.ts';
import { initialTranscript, reduceAll } from '../src/features/agent/reducer.ts';

test('before there is a session id, the start is stopped by the chat it is for', () => {
  assert.deepEqual(stopTarget({ sessionId: null, startKey: 'conv-1', sent: false }), { kind: 'start', key: 'conv-1' });
});

test('nothing was asked for yet: there is nothing to stop', () => {
  assert.deepEqual(stopTarget({ sessionId: null, startKey: null, sent: false }), { kind: 'nothing' });
});

test('a session that has not been sent the question has no run to stop', () => {
  assert.deepEqual(stopTarget({ sessionId: 's1', startKey: 'conv-1', sent: false }), { kind: 'nothing' });
});

test('a run is stopped in its session, not by its start', () => {
  assert.deepEqual(stopTarget({ sessionId: 's1', startKey: 'conv-1', sent: true }), { kind: 'run', sessionId: 's1' });
});

test('an answer stopped while the model starts ends as stopped, not as failed', () => {
  const waiting = reduceAll(initialTranscript('run-1', 1_000), [{ type: 'local_model', model: 'Qwen3.5 2B' }]);
  const stopped = reduceAll(waiting, [{ type: 'local_interrupted', atMs: 5_000 }]);
  assert.equal(stopped.status, 'aborted');
  assert.equal(stopped.durationMs, 4_000);
  assert.equal(stopped.error, waiting.error);
});
