/**
 * Settings → Tools & connections, "Library sharing". Run with Node 22.6+:
 *   node --experimental-strip-types --test app/tests/libraryShare.test.ts
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { LIBRARY_SHARING_CHANGED, shareState, withWorkspace } from '../src/features/libraryShare/shareModel.ts';
import type { LibrarySharingStatus } from '../src/features/libraryShare/shareModel.ts';

const rust = readFileSync(new URL('../src-tauri/src/library_share.rs', import.meta.url), 'utf8');

const ON: LibrarySharingStatus = { enabled: true, workspaces: ['a'], localOnly: false, running: true, error: null, apps: [], connect: [] };

test('the card says what sharing does now, Local-only mode first', () => {
  assert.equal(shareState(ON, ['a', 'b']), 'on');
  assert.equal(shareState({ ...ON, enabled: false, running: false }, ['a']), 'off');
  assert.equal(shareState({ ...ON, localOnly: true, running: false }, ['a']), 'localOnly');
  assert.equal(shareState({ ...ON, running: false }, ['a']), 'starting');
  assert.equal(shareState({ ...ON, running: false, error: 'busy' }, ['a']), 'error');
  // Nothing picked, or only a workspace that is gone.
  assert.equal(shareState({ ...ON, workspaces: [] }, ['a']), 'nothingPicked');
  assert.equal(shareState(ON, ['b']), 'nothingPicked');
});

test('picking and unpicking a workspace keeps the others, each once', () => {
  assert.deepEqual(withWorkspace(['a'], 'b', true), ['a', 'b']);
  assert.deepEqual(withWorkspace(['a', 'b'], 'b', true), ['a', 'b']);
  assert.deepEqual(withWorkspace(['a', 'b'], 'a', false), ['b']);
});

test('the window and the app name the same event', () => {
  assert.ok(rust.includes(`LIBRARY_SHARING_EVENT: &str = "${LIBRARY_SHARING_CHANGED}"`));
});
