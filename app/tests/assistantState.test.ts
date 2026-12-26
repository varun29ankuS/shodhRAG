/**
 * What the floating chat says the assistant is doing. Run with Node 22.6+:
 *   node --experimental-strip-types --test app/tests/assistantState.test.ts
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { assistantState } from '../src/features/agent/assistantState.ts';
import { initialTranscript, reduceAll } from '../src/features/agent/reducer.ts';
import type { TranscriptAction } from '../src/features/agent/reducer.ts';

const RUN = 'run-1';
const after = (...actions: object[]) => assistantState(reduceAll(initialTranscript(RUN, 0), actions as TranscriptAction[]));
const started = { type: 'run_started', runId: RUN, sessionId: 's', model: 'm', atMs: 1, warning: null };
const step = (tool: string, stepId = 'a') => ({ type: 'step_started', runId: RUN, stepId, parentStepId: null, tool, label: tool, args: {}, tier: 'read', atMs: 2 });
const asks = (tool: string) => ({ type: 'approval_requested', runId: RUN, stepId: 'a', tool, label: tool, tier: 'destructive', preview: null });

test('idle it says its name', () => {
  assert.deepEqual(assistantState(null), { kind: 'idle', words: 'Shodh' });
  assert.deepEqual(after(started, { type: 'local_failed', error: 'x', code: null, atMs: 5 }), { kind: 'idle', words: 'Shodh' });
});

test('each tool is said as what it does', () => {
  const words = Object.entries({
    search_documents: 'Searching files',
    search_library: 'Searching files',
    search_conversations: 'Searching',
    web_search: 'Searching web',
    fetch_url: 'Searching web',
    find_papers: 'Finding papers',
    email_search: 'Searching email',
    email_read: 'Reading email',
    email_draft: 'Writing email',
    email_save_draft: 'Saving draft',
    email_send: 'Preparing email',
    read_file: 'Reading',
    create_task: 'Making changes',
    run_command: 'Running command',
    desktop_click: 'Using computer',
    a_new_tool: 'Working',
  });
  for (const [tool, said] of words) {
    assert.deepEqual(after(started, step(tool)), { kind: 'thinking', words: said }, tool);
    assert.ok(said.split(' ').length <= 3);
  }
});

test('from the question to the answer', () => {
  assert.equal(after().words, 'Starting');
  assert.equal(after(started).words, 'Thinking');
  const wrote = [started, { type: 'text_delta', runId: RUN, messageId: 't', delta: 'Well' }];
  assert.equal(after(...wrote).words, 'Writing answer');
  assert.equal(after(...wrote, { type: 'local_interrupt_requested' }).words, 'Stopping');
});

test('waiting for the user comes first, and is never called sending', () => {
  const waits = [started, step('email_send'), asks('email_send')];
  assert.deepEqual(after(...waits), { kind: 'asks', words: 'Needs you' });
  assert.deepEqual(after(...waits, { type: 'local_approval', stepId: 'a', approved: true }), { kind: 'thinking', words: 'Sending email' });
});

test('reading an answer aloud is said, unless the user is needed or it is being stopped', () => {
  const speaking = (...actions: object[]) => assistantState(reduceAll(initialTranscript(RUN, 0), actions as TranscriptAction[]), true);
  const said = { kind: 'speaking', words: 'Speaking' };
  assert.deepEqual(assistantState(null, true), said, 'also when the answer is finished');
  assert.deepEqual(speaking(started, step('read_file')), said);
  assert.equal(speaking(started, step('email_send'), asks('email_send')).kind, 'asks');
  assert.equal(speaking(started, { type: 'local_interrupt_requested' }).words, 'Stopping');
});
