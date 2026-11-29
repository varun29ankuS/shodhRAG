/**
 * An issue's properties as the popover sets them (`features/issues/propertyPatch.ts`): each
 * choice makes one patch of one field (none when it changes nothing), the choices a set of
 * issues shares, and the patch that undoes a change. Also the views' own orders: My issues
 * by due date, Shodh's issues waiting on you first under any order. Run with Node 22.6+:
 *   node --experimental-strip-types --test app/tests/issuesProperties.test.ts
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { patchFor, selectedFor, undoPatch } from '../src/features/issues/propertyPatch.ts';
import type { PropertyField } from '../src/features/issues/propertyPatch.ts';
import { DEFAULT_DISPLAY, defaultDisplayFor, indexIssues, orderView } from '../src/features/issues/model.ts';
import type { TodoItem } from '../src/features/tasks/types.ts';

function issue(fields: Partial<TodoItem> & { id: string }): TodoItem {
  return {
    title: fields.id, description: '', priority: 'none', status: 'pending', tags: [], subtasks: [], source: 'user',
    createdAt: '2026-11-20T10:00:00Z', updatedAt: '2026-11-20T10:00:00Z', ...fields,
  };
}

const base = issue({ id: 'a', workspaceId: 'ws', project: 'Baselines', tags: ['paper'], dueDate: '2026-12-01', priority: 'high' });

test('each choice is one patch of one field, and none when it changes nothing', () => {
  const cases: [PropertyField, string, Record<string, unknown> | null][] = [
    ['status', 'in_progress', { status: 'in_progress' }],
    ['status', 'pending', null],
    ['priority', 'urgent', { priority: 'urgent' }],
    ['priority', 'high', null],
    ['assignee', 'shodh', { owner: { kind: 'shodh' } }],
    ['assignee', 'person:Asha', { owner: { kind: 'person', ref: 'Asha' } }],
    ['assignee', 'me', null],
    ['labels', 'writing', { tags: ['paper', 'writing'] }],
    ['labels', 'paper', { tags: [] }],
    ['project', 'Related work', { project: 'Related work' }],
    ['project', '', { project: null }],
    ['project', 'Baselines', null],
    ['due', '', { dueDate: null }],
    ['due', 'date:2026-12-24', { dueDate: '2026-12-24' }],
  ];
  for (const [field, value, want] of cases) {
    const patch = patchFor(field, value, base);
    assert.deepEqual(patch, want, `${field} ${value}`);
    if (patch) assert.equal(Object.keys(patch).length, 1, `${field}: one field`);
  }
  // Today, tomorrow and next week keep a due time, and set a day.
  const tomorrow = patchFor('due', 'tomorrow', base);
  assert.ok(tomorrow && typeof tomorrow.dueDate === 'string');
  // No project without a workspace; an issue with no due date has nothing to clear.
  assert.equal(patchFor('project', 'Baselines', issue({ id: 'b' })), null);
  assert.equal(patchFor('due', '', issue({ id: 'b' })), null);
});

test('the choices a set of issues shares', () => {
  const other = issue({ id: 'b', tags: ['paper', 'reading'], priority: 'high', owner: { kind: 'shodh' } });
  assert.deepEqual(selectedFor('labels', [base, other]), ['paper']);
  assert.deepEqual(selectedFor('priority', [base, other]), ['high']);
  assert.deepEqual(selectedFor('assignee', [base, other]), []);
  assert.deepEqual(selectedFor('due', [issue({ id: 'c' })]), ['']);
  assert.deepEqual(selectedFor('status', []), []);
});

test('the undo patch puts back what the issue had', () => {
  assert.deepEqual(undoPatch(base, { owner: { kind: 'shodh' } }), { owner: { kind: 'me' } });
  assert.deepEqual(undoPatch(base, { tags: [] }), { tags: ['paper'] });
  assert.deepEqual(undoPatch(base, { project: null }), { project: 'Baselines' });
  assert.deepEqual(undoPatch(issue({ id: 'b' }), { project: 'X', dueDate: '2026-12-02' }), { project: null, dueDate: null });
  assert.deepEqual(undoPatch(base, { status: 'completed', priority: 'low' }), { status: 'pending', priority: 'high' });
});

test("My issues opens by due date; Shodh's issues keep those waiting on you first", () => {
  assert.equal(defaultDisplayFor('my').ordering, 'due');
  assert.deepEqual(defaultDisplayFor('all'), DEFAULT_DISPLAY);
  const tasks = [
    issue({ id: 'free-urgent', owner: { kind: 'shodh' }, priority: 'urgent' }),
    issue({ id: 'waits-low', owner: { kind: 'shodh' }, priority: 'low' }),
    issue({ id: 'mine', priority: 'medium' }),
  ];
  const index = indexIssues(tasks, [{ from: 'mine', kind: 'blocks', to: 'waits-low' }]);
  const shodh = tasks.slice(0, 2);
  assert.deepEqual(orderView('shodh', shodh, 'priority', index).map(t => t.id), ['waits-low', 'free-urgent']);
  assert.deepEqual(orderView('all', shodh, 'priority', index).map(t => t.id), ['free-urgent', 'waits-low']);
});
