/**
 * Desktop control in the window (src/features/desktopControl/controlModel.ts): what the
 * backend says is read strictly, the bar goes when the task ends, and the mode shown is
 * the one that holds. Run with Node 22.6+:
 *   node --experimental-strip-types --test app/tests/desktopControl.test.ts
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { CONTROL_STATE_EVENT, activeState, modeInForce, parseControlState, parseControlStatus, shownState } from '../src/features/desktopControl/controlModel.ts';

const state = { conversationId: 'c1', app: 'Notepad', step: 'Scrolling', mode: 'ask', always: false, phase: 'working' } as const;
const status = { supported: true, enabled: true, debugged: false, mode: 'auto', allowedApps: [{ key: 'c:\\n.exe', name: 'Notepad' }] } as const;

test('the state and the settings are read strictly', () => {
  assert.deepEqual(parseControlState(state), state);
  for (const bad of [null, 'on', {}, { ...state, mode: 'always' }, { ...state, always: undefined }, { ...state, phase: 'paused' }, { ...state, app: 1 }]) {
    assert.equal(parseControlState(bad), null, JSON.stringify(bad));
  }
  assert.deepEqual(parseControlStatus({ ...status, active: null }), status);
  for (const bad of [null, {}, { ...status, supported: 1 }, { ...status, debugged: undefined }, { ...status, mode: 'all' }, { ...status, allowedApps: ['Notepad'] }]) {
    assert.equal(parseControlStatus(bad), null, JSON.stringify(bad));
  }
});

test('the bar shows a task until it ends, a stopped one too', () => {
  assert.equal(shownState(state)?.phase, 'working');
  assert.equal(shownState({ ...state, phase: 'stopped' })?.phase, 'stopped');
  assert.equal(shownState({ ...state, phase: 'ended' }), null);
});

test('a window that opens late shows the task that is already working', () => {
  assert.deepEqual(activeState({ ...status, active: state }), state);
  assert.equal(activeState({ ...status, active: { ...state, phase: 'ended' } }), null);
  for (const none of [null, {}, status, { ...status, active: null }, { ...status, active: 'on' }]) {
    assert.equal(activeState(none), null, JSON.stringify(none));
  }
});

test('the mode shown is the one that holds in this app', () => {
  assert.equal(modeInForce({ mode: 'ask', always: false }), 'ask');
  assert.equal(modeInForce({ mode: 'ask', always: true }), 'always');
  assert.equal(modeInForce({ mode: 'auto', always: true }), 'auto');
});

test('both sides name the event alike', () => {
  const tools = readFileSync(new URL('../src-tauri/src/desktop_control/tools.rs', import.meta.url), 'utf8');
  assert.ok(tools.includes(`pub const STATE_EVENT: &str = "${CONTROL_STATE_EVENT}";`));
});
