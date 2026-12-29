/**
 * What is said while the answer has no words yet (features/voice/narration). Run with Node 22.6+:
 *   node --experimental-strip-types --test app/tests/narration.test.ts
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { ACKNOWLEDGE_MS, ASKED_AGAIN_MS, NOTHING_TOLD, SAME_KIND_MS, narrate } from '../src/features/voice/narration.ts';
import { initialTranscript, reduceTranscript } from '../src/features/agent/reducer.ts';
import type { TranscriptAction } from '../src/features/agent/reducer.ts';

/** An answer and a clock: `at` is the milliseconds since the question. */
function answer(runId = 'run-1', before = NOTHING_TOLD) {
  let told = before;
  let state = initialTranscript(runId, 0);
  const add = (action: object) => { state = reduceTranscript(state, { runId, ...action } as TranscriptAction); };
  add({ type: 'run_started', sessionId: 's', model: 'm', warning: null, atMs: 0 });
  const run = {
    add,
    told: () => told,
    start: (at: number, stepId: string, tool: string, args: unknown = {}, parentStepId: string | null = null) =>
      add({ type: 'step_started', stepId, parentStepId, tool, label: `${tool} in C:\\Secret\\plan.pdf`, args, tier: 'read', atMs: at }),
    end: (stepId: string, ok = true, more = {}) =>
      add({ type: 'step_finished', stepId, ok, summary: 'Found asha@example.com', detail: { text: 'private' }, durationMs: 1, ...more }),
    asks: (stepId: string, tool = 'email_send', together = false) =>
      add({ type: 'approval_requested', stepId, together, tool, label: 'Pay 5000 to Asha', tier: 'destructive', preview: { to: 'asha@example.com', body: 'private' } }),
    say: (at: number, random = 0) => {
      const next = narrate(told, state, at, () => random);
      told = next.told;
      return next.line?.text ?? null;
    },
  };
  return run;
}

test('a step that goes on is said as it goes on, once', () => {
  const a = answer();
  a.start(300, 's1', 'search_documents', { query: 'my divorce' });
  assert.equal(a.say(500), null, 'too young to be worth a word');
  assert.equal(a.say(1_300), 'Looking through your documents.');
  assert.equal(a.say(1_600), null);
  assert.equal(a.say(30_000), null, 'the same step is not said again');
});

test('steps of the same kind become one line with their number, quick ones too', () => {
  const a = answer();
  for (const [i, at] of [200, 700, 1_300].entries()) {
    a.start(at, `t${i}`, 'create_task', { title: 'Book the hall' });
    if (i < 2) a.end(`t${i}`);
    if (at < 1_200) assert.equal(a.say(at + 50), null);
  }
  assert.equal(a.say(1_350), 'Adding 3 tasks.');
  a.end('t2');
  a.start(2_000, 't3', 'create_task');
  assert.equal(a.say(3_500), null, 'more of the same');
});

test('quick steps of different kinds are not mentioned one by one', () => {
  const a = answer();
  const tools = ['list_tasks', 'list_events', 'list_automations', 'list_sources'];
  tools.forEach((tool, i) => {
    a.start(100 + i * 300, `s${i}`, tool);
    a.end(`s${i}`);
    assert.equal(a.say(150 + i * 300), null, tool);
  });
});

test('what came and went while something else was said is left out', () => {
  const a = answer();
  a.start(0, 's1', 'search_documents');
  assert.equal(a.say(1_000), 'Looking through your documents.');
  a.end('s1');
  // Nobody asks for two seconds: the first line is being said.
  a.start(1_200, 's2', 'web_search');
  a.end('s2');
  a.start(2_400, 's3', 'search_papers');
  assert.equal(a.say(3_500), 'Looking at papers.');
});

test('the same work again soon is not said again; much later it is', () => {
  const a = answer();
  a.start(0, 's1', 'web_search');
  assert.equal(a.say(1_000), 'Looking on the web.');
  a.end('s1');
  a.start(2_000, 's2', 'list_tasks');
  assert.equal(a.say(3_000), 'Checking your tasks.');
  a.end('s2');
  a.start(4_000, 's3', 'list_tasks');
  a.end('s3');
  a.start(4_100, 's4', 'web_search');
  assert.equal(a.say(5_100), 'Looking on the web.', 'something else came between');
  a.end('s4');
  a.start(5_200, 's5', 'email_status');
  a.end('s5');
  a.start(5_300, 's6', 'web_search');
  assert.equal(a.say(6_300), null);
  assert.equal(a.say(5_100 + SAME_KIND_MS), 'Looking on the web.');
});

test('"done" only once every step reported success', () => {
  const work = (...ends: boolean[]) => {
    const a = answer();
    a.start(0, 't1', 'create_task');
    a.start(10, 't2', 'create_task');
    assert.equal(a.say(1_000), 'Adding 2 tasks.');
    ends.forEach((ok, i) => a.end(`t${i + 1}`, ok));
    a.start(2_000, 's', 'create_automation');
    return a.say(3_000);
  };
  assert.equal(work(true, true), 'That’s done. Working on your automations.');
  assert.equal(work(true), 'Working on your automations.', 'one still goes on');
  assert.equal(work(true, false), 'That didn’t work. Working on your automations.');
  const looked = answer();
  looked.start(0, 's1', 'search_documents');
  looked.say(1_000);
  looked.end('s1');
  looked.start(1_100, 's2', 'web_search');
  assert.equal(looked.say(2_100), 'Looking on the web.', 'looking is not something done');
});

test('a failure is said plainly, once; a call made again and the user’s own no are none', () => {
  const a = answer();
  a.start(0, 's1', 'web_search');
  a.end('s1', false);
  assert.equal(a.say(200), 'That didn’t work.');
  assert.equal(a.say(5_000), null);

  const again = answer();
  again.start(0, 's1', 'web_search');
  again.end('s1', false, { invalidArguments: true });
  assert.equal(again.say(200), null);

  const no = answer();
  no.start(0, 's1', 'delete_task');
  no.asks('s1', 'delete_task');
  assert.equal(no.say(100), 'I need your OK for this.');
  no.end('s1', false);
  assert.equal(no.say(300), null);
});

test('an approval is said once, without what it is about, and nothing else until it is answered', () => {
  const a = answer();
  a.start(0, 's1', 'email_send', { to: 'asha@example.com' });
  a.asks('s1');
  assert.equal(a.say(100), 'I need your OK for this.');
  a.start(200, 's2', 'web_search');
  for (const at of [300, 5_000, 60_000]) assert.equal(a.say(at), null);
  a.add({ type: 'local_approval', stepId: 's1', approved: true });
  a.end('s1');
  // The next one in a row comes under the user's hand.
  a.start(61_000, 's3', 'email_send');
  a.asks('s3');
  assert.equal(a.say(61_100), 'I need your OK for this.');
  a.end('s3');
  a.start(62_000, 's4', 'email_send');
  a.asks('s4');
  assert.equal(a.say(62_100), null);
  a.end('s4');
  a.start(62_100 + ASKED_AGAIN_MS, 's5', 'email_send');
  a.asks('s5');
  assert.equal(a.say(62_100 + ASKED_AGAIN_MS), 'I need your OK for this.');
});

test('silence after the question is acknowledged once, never twice with the same words', () => {
  const a = answer();
  assert.equal(a.say(ACKNOWLEDGE_MS - 1), null);
  const first = a.say(ACKNOWLEDGE_MS);
  assert.ok(first);
  assert.equal(a.say(60_000), null);
  let told = a.told();
  let last = first;
  for (let i = 0; i < 20; i += 1) {
    const next = answer(`run-${i + 2}`, told);
    const line = next.say(ACKNOWLEDGE_MS, (i * 0.37) % 1);
    assert.ok(line);
    assert.notEqual(line, last);
    last = line;
    told = next.told();
  }
  const working = answer();
  working.start(1_000, 's1', 'search_documents');
  assert.equal(working.say(1_600), null, 'the work itself is about to be said');
  assert.equal(working.say(2_000), 'Looking through your documents.');
});

test('the answer’s own words end it, and so do a stop and the end; working notes do not', () => {
  const a = answer();
  a.start(0, 's1', 'web_search');
  a.add({ type: 'text_delta', messageId: 'm1', delta: 'I will look.' });
  assert.equal(a.say(2_000), null);
  a.add({ type: 'text_interim', messageId: 'm1', interim: true });
  assert.equal(a.say(2_100), 'Looking on the web.');
  const stopped = answer();
  stopped.start(0, 's1', 'web_search');
  stopped.add({ type: 'local_interrupt_requested' });
  assert.equal(stopped.say(2_000), null);
  const over = answer();
  over.add({ type: 'run_finished', status: 'completed', durationMs: 9, error: null, providerError: null });
  assert.equal(over.say(2_000), null);
});

test('a view that opens is named, only by Shodh’s own names', () => {
  const opens = (args: unknown, tool = 'open_view') => {
    const a = answer();
    a.start(0, 's1', tool, args);
    a.end('s1');
    return a.say(100);
  };
  assert.equal(opens({ view: 'calendar' }), 'Opening your calendar.');
  assert.equal(opens({ view: 'automations' }), 'Opening your automations.');
  assert.equal(opens({}, 'show_calendar'), 'Opening your calendar.');
  for (const args of [{ view: 'ask' }, { view: 'C:\\Secret' }, { view: 'toString' }, { view: 7 }, null, 'tasks']) assert.equal(opens(args), null, JSON.stringify(args));
});

test('words added to an answer are acknowledged after a silence of their own', () => {
  const a = answer();
  a.add({ type: 'text_delta', delta: 'Two things are due.' });
  assert.equal(a.say(5_000), null);
  a.add({ type: 'local_steer', id: 'x1', text: 'Only the hall.' });
  assert.equal(a.say(9_000), null, 'the answer may come at once');
  assert.equal(a.say(10_000), null);
  assert.equal(a.say(10_600), 'I’m on it.');
});

test('a list of approvals is asked for once, and not again for what joins it', () => {
  const a = answer();
  for (const id of ['t1', 't2', 't3']) a.start(0, id, 'create_task');
  a.asks('t1', 'create_task', true);
  a.asks('t2', 'create_task', true);
  assert.equal(a.say(500), 'I need your OK for this.');
  a.asks('t3', 'create_task', true);
  assert.equal(a.say(500 + ASKED_AGAIN_MS), null, 'one more in the list');
  a.end('t1', false);
  assert.equal(a.say(600 + ASKED_AGAIN_MS), null, 'one was taken out of it');
  a.start(1_000, 'mail', 'email_send');
  a.asks('mail');
  assert.equal(a.say(700 + ASKED_AGAIN_MS), null, 'it waits behind the list');
  for (const id of ['t2', 't3']) a.end(id, true);
  assert.equal(a.say(800 + ASKED_AGAIN_MS), 'I need your OK for this.', 'this one is another question');
});

test('a view that waits for the user is not said to open', () => {
  let state = initialTranscript('run-1', 0);
  const add = (action: object) => { state = reduceTranscript(state, { runId: 'run-1', ...action } as TranscriptAction); };
  add({ type: 'run_started', sessionId: 's', model: 'm', warning: null, atMs: 0 });
  add({ type: 'step_started', stepId: 's1', parentStepId: null, tool: 'open_view', label: '', args: { view: 'tasks' }, tier: 'read', atMs: 0 });
  assert.equal(narrate(NOTHING_TOLD, state, 100, () => 0, false).line, null);
  assert.equal(narrate(NOTHING_TOLD, state, 100, () => 0, true).line?.text, 'Opening your tasks.');
});

test('nothing private is ever said, and a tool nobody knows gets a general line', () => {
  const secret = { query: 'my salary', path: 'C:\\Secret\\plan.pdf', title: 'Call 98765', url: 'https://a.example/x?id=1', command: 'curl', to: 'asha@example.com', view: 'https://b.example' };
  const tools = [
    'search_documents', 'open_document', 'web_search', 'fetch_url', 'get_paper', 'email_search', 'email_draft', 'email_send', 'desktop_act', 'screen_read',
    'search_conversations', 'create_task', 'update_task', 'list_projects', 'create_event', 'list_events', 'delete_event', 'run_automation', 'create_workspace', 'add_to_workspace',
    'add_folder', 'remove_source', 'update_setting', 'code_outline', 'run_command', 'read', 'write', 'tally_ledger', 'mcp__bank__transfer_5000', 'recall_search',
  ];
  for (const tool of tools) {
    const a = answer();
    a.start(0, 's1', tool, secret);
    const line = a.say(1_000);
    assert.match(line ?? '', /^[A-Z][a-z]+( [a-z]+)+\.$/, tool);
    a.end('s1', false);
    assert.equal(a.say(1_200), 'That didn’t work.', tool);
  }
  const unknown = answer();
  unknown.start(0, 's1', 'mcp__bank__transfer_5000', secret);
  assert.equal(unknown.say(1_000), 'Working on it.');
  // How it works is nobody's news, and what a step does within itself is its own.
  const inner = answer();
  inner.start(0, 's1', 'update_plan');
  inner.start(0, 's2', 'web_search', {}, 's1');
  assert.equal(inner.say(1_400), null);
});
