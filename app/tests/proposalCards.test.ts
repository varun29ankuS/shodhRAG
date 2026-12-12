/**
 * Shodh's suggestions under an answer, as the cards read them
 * (src/features/ask/proposals.ts): from the answer's `propose_items` steps and from what
 * the user did with each.
 *   node --experimental-strip-types --test app/tests/proposalCards.test.ts
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { setFormatLocale } from '../src/i18n/format.ts';
import {
  cardState,
  citationWords,
  dueWords,
  headerCount,
  openCount,
  proposalStepsOf,
  savedWords,
  sourceWords,
  taskLine,
  viewsByKey,
} from '../src/features/ask/proposals.ts';
import type { ProposalView } from '../src/features/ask/proposals.ts';

const step = (id: string, status: string, items: unknown[], at = 1) => ({
  id,
  parentId: null,
  tool: 'propose_items',
  label: 'Suggest',
  args: {},
  tier: 'read' as const,
  startedAtMs: at,
  status,
  summary: null,
  detail: { kind: 'proposals', runId: 'r1', items },
  durationMs: null,
  progress: null,
  approval: null,
  children: [],
});

const ITEMS = [
  {
    idx: 0,
    kind: 'task',
    text: 'Re-run baselines with the fixed split',
    task: { workspaceId: 'w1', workspace: 'Thesis', project: 'Baselines', due: '2026-12-12', priority: 'high' },
    citations: [{ n: 3, file: 'splits.pdf', path: 'C:/papers/splits.pdf', page: '4', web: false }],
    tainted: true,
  },
  { idx: 1, kind: 'decision', text: 'Use SIFT1M as the main benchmark', citations: [], tainted: false },
  { idx: 2, kind: 'fact', text: 'The dataset licence is CC BY 4.0', citations: [{ n: 3, file: 'splits.pdf', path: 'x', page: null, web: false }], tainted: true },
];

const transcript = (steps: ReturnType<typeof step>[]) => ({
  steps: Object.fromEntries(steps.map(s => [s.id, s])) as never,
});

const view = (idx: number, state: 'saved' | 'dismissed', extra: Partial<ProposalView> = {}): ProposalView => ({
  runId: 'r1',
  stepId: 's1',
  idx,
  kind: 'task',
  state,
  savedRef: state === 'saved' ? 'prop-1' : null,
  taskKey: null,
  gone: false,
  ...extra,
});

test('only finished propose_items steps make cards, in the order they were made', () => {
  const steps = proposalStepsOf(transcript([
    step('s2', 'done', [{ idx: 0, kind: 'fact', text: 'Later', citations: [], tainted: false }], 5),
    step('s1', 'done', ITEMS, 1),
    step('s3', 'running', ITEMS, 9),
    { ...step('s4', 'done', ITEMS, 10), tool: 'search_documents' },
    step('s5', 'done', [{ idx: 0, kind: 'idea', text: 'Unknown kind' }, { idx: 1, kind: 'task', text: '' }], 11),
  ]));
  assert.deepEqual(steps.map(s => s.stepId), ['s1', 's2']);
  assert.equal(steps[0].items.length, 3);
  assert.equal(steps[0].items[0].task?.project, 'Baselines');
  assert.equal(steps[0].items[1].task, null, 'only a task has task fields');
  assert.equal(steps[0].items[0].citations[0].n, 3);
});

test('each card state: waiting, open, saved, since deleted, dismissed', () => {
  const [s] = proposalStepsOf(transcript([step('s1', 'done', ITEMS)]));
  const none = viewsByKey([]);
  assert.equal(cardState(s, s.items[0], none, false), 'waiting', 'the answer is still running');
  assert.equal(cardState(s, s.items[0], none, true), 'open');
  const views = viewsByKey([view(0, 'saved', { taskKey: 'THE-14' }), view(1, 'dismissed', { kind: 'decision' }), view(2, 'saved', { kind: 'fact', gone: true })]);
  assert.equal(cardState(s, s.items[0], views, true), 'saved');
  assert.equal(cardState(s, s.items[1], views, true), 'dismissed');
  assert.equal(cardState(s, s.items[2], views, true), 'gone');
  assert.equal(cardState(s, s.items[0], views, false), 'saved', 'a saved card says so even while another answer runs');
});

test('the header counts what is left, and says done once all are decided', () => {
  const steps = proposalStepsOf(transcript([step('s1', 'done', ITEMS)]));
  assert.equal(openCount(steps, viewsByKey([])), 3);
  assert.equal(headerCount(openCount(steps, viewsByKey([view(0, 'saved')]))), '2 left');
  const all = viewsByKey([view(0, 'saved'), view(1, 'dismissed'), view(2, 'saved')]);
  assert.equal(openCount(steps, all), 0);
  assert.equal(headerCount(0), 'done');
});

test('a task card says where it lands and when it is due; a saved one names its key', () => {
  try {
    setFormatLocale('en-GB');
    assert.equal(dueWords('2026-12-12'), 'Sat 12 Dec');
    const [s] = proposalStepsOf(transcript([step('s1', 'done', ITEMS)]));
    assert.equal(taskLine(s.items[0].task), 'Thesis · Baselines · Due Sat 12 Dec');
    assert.equal(taskLine({ workspaceId: null, workspace: null, project: null, due: null, priority: null }), '');
    assert.equal(citationWords(s.items[0].citations[0]), 'splits.pdf p. 4');
    assert.equal(citationWords(s.items[2].citations[0]), 'splits.pdf');
    assert.equal(savedWords(s.items[0], view(0, 'saved', { taskKey: 'THE-14' })), 'Saved as THE-14');
    assert.equal(savedWords(s.items[0], view(0, 'saved')), 'Saved to Tasks');
    assert.equal(savedWords(s.items[1], view(1, 'saved', { kind: 'decision' })), 'Saved to memory');
  } finally {
    setFormatLocale();
  }
});

test('a decision or fact from an answer that read sources says so; a task never does', () => {
  const [s] = proposalStepsOf(transcript([step('s1', 'done', ITEMS)]));
  assert.equal(sourceWords(s.items[0]), null, 'a task is saved as the user edits it');
  assert.equal(sourceWords(s.items[1]), null, 'the answer read nothing');
  assert.equal(sourceWords(s.items[2]), 'From a document');
  assert.equal(sourceWords({ kind: 'fact', tainted: true, citations: [{ n: 1, file: 'a', path: 'https://a', page: null, web: true }] }), 'From the web');
  assert.equal(sourceWords({ kind: 'decision', tainted: true, citations: [] }), 'From a source');
});
