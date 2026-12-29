/** Several approvals as one list: when it is open, what is in it, what it is called. */
import test from 'node:test';
import assert from 'node:assert/strict';
import { answerable, askedNow, groupWords } from '../src/features/agent/approvalList.ts';
import type { Asked } from '../src/features/agent/approvalList.ts';
import { initialTranscript, reduceTranscript } from '../src/features/agent/reducer.ts';
import type { TranscriptAction, TranscriptState } from '../src/features/agent/reducer.ts';

const RUN = 'run-1';
const start = reduceTranscript(initialTranscript(RUN, 1000), { type: 'run_started', runId: RUN, sessionId: 's', model: 'm', atMs: 1000, warning: null });

function asks(id: string, tool = 'create_task', together: boolean | null = true): TranscriptAction[] {
  return [
    { type: 'step_started', runId: RUN, stepId: id, parentStepId: null, tool, label: tool, args: {}, tier: 'write', atMs: 1100 },
    { type: 'approval_requested', runId: RUN, stepId: id, tool, label: `Do ${id}`, tier: 'write', preview: {}, ...(together === null ? {} : { together }) },
  ];
}
const answer = (id: string, approved: boolean): TranscriptAction => ({ type: 'local_approval', stepId: id, approved });
const ends = (id: string, ok: boolean): TranscriptAction => ({ type: 'step_finished', runId: RUN, stepId: id, ok, summary: ok ? 'Done' : 'The calendar is read-only', detail: null, durationMs: 1, invalidArguments: false });

/** The screens after each batch of events, as one window shows them. */
function screens(...batches: TranscriptAction[][]): Asked[] {
  let state: TranscriptState = start;
  let last: Asked['group'] = null;
  return batches.map(batch => {
    state = batch.reduce(reduceTranscript, state);
    const asked = askedNow(last, state);
    last = asked.group;
    return asked;
  });
}
const ids = (asked: Asked) => asked.items.map(step => step.id);
const last = (all: Asked[]) => all[all.length - 1];

test('several that may be answered together are one list; one alone is its own prompt', () => {
  const [one, two] = screens(asks('a'), asks('b', 'create_automation'));
  assert.deepEqual([ids(one), one.single?.id], [[], 'a']);
  assert.deepEqual([ids(two), two.single], [['a', 'b'], null]);
});

test('what the backend does not mark is never in the list, whatever its tool or its words say', () => {
  for (const flag of [null, false] as const) {
    // As from an older backend, or a tool whose arguments claim it.
    const [asked] = screens([...asks('a', 'create_task', flag), ...asks('b', 'create_task', flag)]);
    assert.deepEqual([ids(asked), asked.single?.id], [[], 'a']);
  }
  const claims = asks('m', 'email_send', null).map(action => (action.type === 'approval_requested' ? { ...action, preview: { together: true } } : action));
  assert.deepEqual(ids(last(screens([...asks('a'), ...asks('b'), ...claims]))), ['a', 'b']);
});

test('an email among them waits for the list, and is then asked about alone', () => {
  const all = screens(
    [...asks('a'), ...asks('mail', 'email_send', null), ...asks('b')],
    [answer('a', true), answer('b', true)],
    [ends('a', true), ends('b', true)],
  );
  assert.deepEqual([ids(all[0]), all[0].single], [['a', 'b'], null]);
  assert.deepEqual(all.slice(1).map(asked => [ids(asked), asked.single?.id]), [[[], 'mail'], [[], 'mail']]);
});

test('an email that came first is answered first; then the list opens', () => {
  const [first, then] = screens([...asks('mail', 'email_send', null), ...asks('a'), ...asks('b')], [answer('mail', false)]);
  assert.deepEqual([ids(first), first.single?.id], [[], 'mail']);
  assert.deepEqual(ids(then), ['a', 'b']);
});

test('late ones join the open list, which stays the list down to its last item', () => {
  const all = screens([...asks('a'), ...asks('b')], asks('c'), [answer('a', false)], [answer('b', false)], asks('d'), [answer('c', true), answer('d', true)]);
  assert.deepEqual(all.map(ids), [['a', 'b'], ['a', 'b', 'c'], ['b', 'c'], ['c'], ['c', 'd'], []]);
  assert.ok(all.every(asked => asked.single === null));
});

test('one that fails is named, the others go on, and one that was removed did not fail', () => {
  const all = screens([...asks('a'), ...asks('b'), ...asks('c')], [answer('c', false), ends('c', false), answer('a', true), answer('b', true)], [ends('a', false)], [ends('b', true)]);
  assert.deepEqual(all.map(asked => asked.failed.map(step => step.id)), [[], [], ['a'], ['a']]);
  assert.equal(all[3].failed[0].summary, 'The calendar is read-only');
  // Also once the answer is over; not in the next one.
  const over = screens([...asks('a'), ...asks('b')], [answer('a', true), answer('b', true), ends('a', false), ends('b', true)], [{ type: 'run_finished', runId: RUN, status: 'completed', durationMs: 5, error: null, providerError: null } as TranscriptAction]);
  assert.deepEqual([last(over).failed.map(step => step.id), ids(last(over)), last(over).single], [['a'], [], null]);
  assert.deepEqual(askedNow(last(over).group, initialTranscript('run-2', 2000)).failed, []);
});

test('a yes reaches only what waits and may be answered so; a no reaches all that wait', () => {
  const state = [...asks('a'), ...asks('b'), ...asks('mail', 'email_send', null), answer('b', false)].reduce(reduceTranscript, start);
  assert.deepEqual(answerable(['a', 'a', 'b', 'mail', 'gone'], true, state.steps), ['a']);
  assert.deepEqual(answerable(['a', 'b', 'mail', 'gone'], false, state.steps), ['a', 'mail']);
});

test('the heading and the yes say what is left', () => {
  const words = (...tools: string[]) => groupWords(tools.map(tool => ({ tool })));
  const [task, event, automation] = ['create_task', 'create_event', 'create_automation'];
  assert.deepEqual(words(task, task, automation, task, automation), { heading: 'Add 3 tasks and 2 automations?', yes: 'Add all 5' });
  assert.equal(words(event, task, automation).heading, 'Add 1 task, 1 event and 1 automation?');
  assert.deepEqual(words(task), { heading: 'Add 1 task?', yes: 'Add' });
  assert.deepEqual(words(task, 'complete_task'), { heading: 'Make these 2 changes?', yes: 'Approve all 2' });
  assert.deepEqual(words('update_event'), { heading: 'Make this change?', yes: 'Approve' });
});
