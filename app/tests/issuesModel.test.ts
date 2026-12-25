/**
 * The issue views' model (`features/issues/model.ts`): views, filters, ordering, every
 * grouping with sub-issues hidden and shown, rows, progress, at risk for issues and
 * projects (tables of cases), display options as stored, and the first screen of a list
 * of 5,000 issues in under 100 ms. Run with Node 22.6+:
 *   node --experimental-strip-types --test app/tests/issuesModel.test.ts
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  DEFAULT_DISPLAY, GROUPINGS, NO_FILTERS, NO_LABEL, NO_PROJECT,
  assigneeKey, extendSelection, filterCount, filterIssues, groupIssues, inDueWindow, indexIssues, isBlocked,
  issueByKey, issueRows, moveFocus, orderIssues, parseDisplay, parseFilters, projectProgress,
  projectRisk, riskOf, sortProjects, subIssueProgress, toggleFilter, viewIssues, visibleRange, waitsOnYou,
} from '../src/features/issues/model.ts';
import type { IssueLink, ProjectSummary } from '../src/features/issues/model.ts';
import type { TodoItem } from '../src/features/tasks/types.ts';

/** Thursday 26 November 2026, noon local. */
const NOW = new Date(2026, 10, 26, 12, 0);

let seq = 0;
function issue(fields: Partial<TodoItem> & { id: string }): TodoItem {
  seq += 1;
  return {
    title: fields.id,
    description: '',
    priority: 'none',
    status: 'pending',
    tags: [],
    subtasks: [],
    source: 'user',
    createdAt: `2026-11-${String(10 + (seq % 15)).padStart(2, '0')}T10:00:00Z`,
    updatedAt: `2026-11-${String(10 + (seq % 15)).padStart(2, '0')}T11:00:00Z`,
    key: `THE-${seq}`,
    ...fields,
  };
}

const blocks = (from: string, to: string): IssueLink => ({ from, kind: 'blocks', to });

test('a view shows its issues in its own order', () => {
  const tasks = [
    issue({ id: 'late', dueDate: '2026-12-10' }),
    issue({ id: 'soon', dueDate: '2026-11-27' }),
    issue({ id: 'undated' }),
    issue({ id: 'done', status: 'completed' }),
    issue({ id: 'person', owner: { kind: 'person', ref: 'Asha' } }),
    issue({ id: 'shodh-free', owner: { kind: 'shodh' } }),
    issue({ id: 'shodh-waits', owner: { kind: 'shodh' } }),
    issue({ id: 'shodh-done', owner: { kind: 'shodh' }, status: 'canceled' }),
  ];
  const index = indexIssues(tasks, [blocks('soon', 'shodh-waits')]);
  assert.deepEqual(viewIssues('my', tasks, index).map(t => t.id), ['soon', 'late', 'undated']);
  // Shodh's open issues, those waiting on you first.
  assert.deepEqual(viewIssues('shodh', tasks, index).map(t => t.id), ['shodh-waits', 'shodh-free']);
  assert.ok(waitsOnYou(tasks[6], index));
  assert.ok(!waitsOnYou(tasks[5], index));
  assert.equal(viewIssues('all', tasks, index).length, tasks.length);
  assert.equal(assigneeKey(tasks[4]), 'person:Asha');
  assert.equal(assigneeKey(tasks[0]), 'me');
});

test('filters: any value within a chip, every chip at once', () => {
  const tasks = [
    issue({ id: 'a', status: 'in_progress', priority: 'urgent', tags: ['experiments'], projectId: 'p1', dueDate: '2026-11-20' }),
    issue({ id: 'b', status: 'pending', priority: 'high', tags: [], dueDate: '2026-11-30' }),
    issue({ id: 'c', status: 'pending', priority: 'low', tags: ['writing'], projectId: 'p1', owner: { kind: 'shodh' } }),
    issue({ id: 'kid', parentId: 'c' }),
  ];
  const index = indexIssues(tasks, [blocks('b', 'a')]);
  const ids = (f: typeof NO_FILTERS) => filterIssues(tasks, f, index, NOW).map(t => t.id);
  assert.deepEqual(ids(NO_FILTERS), ['a', 'b', 'c', 'kid']);
  assert.deepEqual(ids({ ...NO_FILTERS, status: ['pending'] }), ['b', 'c', 'kid']);
  assert.deepEqual(ids({ ...NO_FILTERS, status: ['pending'], priority: ['low', 'high'] }), ['b', 'c']);
  assert.deepEqual(ids({ ...NO_FILTERS, assignee: ['shodh'] }), ['c']);
  assert.deepEqual(ids({ ...NO_FILTERS, label: ['writing', NO_LABEL] }), ['b', 'c', 'kid']);
  assert.deepEqual(ids({ ...NO_FILTERS, project: [NO_PROJECT] }), ['b', 'kid']);
  assert.deepEqual(ids({ ...NO_FILTERS, due: 'overdue' }), ['a']);
  assert.deepEqual(ids({ ...NO_FILTERS, due: 'week' }), ['b']);
  assert.deepEqual(ids({ ...NO_FILTERS, due: 'none' }), ['c', 'kid']);
  assert.deepEqual(ids({ ...NO_FILTERS, hasSubIssues: true }), ['c']);
  assert.deepEqual(ids({ ...NO_FILTERS, blocked: true }), ['a']);
  // Overdue, or not started and due within two days; the rows' own rule.
  assert.deepEqual(ids({ ...NO_FILTERS, atRisk: true }), tasks.filter(t => riskOf(t, index, NOW) !== null).map(t => t.id));
  assert.deepEqual(ids({ ...NO_FILTERS, atRisk: true }), ['a']);
  assert.equal(filterCount({ ...NO_FILTERS, atRisk: true }), 1);
  assert.equal(parseFilters(JSON.stringify({ atRisk: true })).atRisk, true);
  assert.equal(parseFilters(JSON.stringify({ blocked: true })).atRisk, false);
  assert.deepEqual(toggleFilter(toggleFilter(NO_FILTERS, 'status', 'pending'), 'status', 'pending').status, []);
  assert.ok(isBlocked(tasks[0], index));
  // A done blocker no longer blocks.
  const doneBlocker = indexIssues([{ ...tasks[1], status: 'completed' }, tasks[0]], [blocks('b', 'a')]);
  assert.ok(!isBlocked(tasks[0], doneBlocker));
  assert.ok(inDueWindow('2026-12-02', 'week', NOW));
  assert.ok(!inDueWindow('2026-12-03', 'week', NOW));
});

test('ordering: priority, due, updated, created, manual; ties keep the stored order', () => {
  const tasks = [
    issue({ id: 'none-1', priority: 'none', updatedAt: '2026-11-20T00:00:00Z', createdAt: '2026-11-01T00:00:00Z' }),
    issue({ id: 'urgent', priority: 'urgent', dueDate: '2026-12-01', updatedAt: '2026-11-22T00:00:00Z', createdAt: '2026-11-03T00:00:00Z' }),
    issue({ id: 'high', priority: 'high', dueDate: '2026-11-28', updatedAt: '2026-11-21T00:00:00Z', createdAt: '2026-11-02T00:00:00Z' }),
    issue({ id: 'none-2', priority: 'none', updatedAt: '2026-11-19T00:00:00Z', createdAt: '2026-11-04T00:00:00Z' }),
  ];
  const ids = (o: Parameters<typeof orderIssues>[1]) => orderIssues(tasks, o).map(t => t.id);
  assert.deepEqual(ids('priority'), ['urgent', 'high', 'none-1', 'none-2']);
  assert.deepEqual(ids('due'), ['high', 'urgent', 'none-1', 'none-2']);
  assert.deepEqual(ids('updated'), ['urgent', 'high', 'none-1', 'none-2']);
  assert.deepEqual(ids('created'), ['none-2', 'urgent', 'high', 'none-1']);
  assert.deepEqual(ids('manual'), ['none-1', 'urgent', 'high', 'none-2']);
});

test('every grouping, with sub-issues hidden and shown', () => {
  const tasks = [
    issue({ id: 'parent', status: 'in_progress', priority: 'high', tags: ['writing', 'experiments'], projectId: 'p-b' }),
    issue({ id: 'kid', parentId: 'parent', status: 'pending', priority: 'low', projectId: 'p-b', owner: { kind: 'shodh' } }),
    issue({ id: 'lone', status: 'pending', owner: { kind: 'person', ref: 'Asha' }, projectId: 'p-a' }),
    issue({ id: 'orphan', parentId: 'not-shown', status: 'backlog' }),
  ];
  const projectNames = new Map([['p-a', 'Alpha'], ['p-b', 'Baselines']]);
  const expected: Record<string, { hidden: [string, string[]][]; shown: [string, string[]][] }> = {
    status: {
      hidden: [['backlog', ['orphan']], ['pending', ['lone']], ['in_progress', ['parent']], ['completed', []], ['canceled', []]],
      shown: [['backlog', ['orphan']], ['pending', ['kid', 'lone']], ['in_progress', ['parent']], ['completed', []], ['canceled', []]],
    },
    priority: {
      hidden: [['urgent', []], ['high', ['parent']], ['medium', []], ['low', []], ['none', ['lone', 'orphan']]],
      shown: [['urgent', []], ['high', ['parent']], ['medium', []], ['low', ['kid']], ['none', ['lone', 'orphan']]],
    },
    assignee: {
      hidden: [['me', ['parent', 'orphan']], ['person:Asha', ['lone']]],
      shown: [['me', ['parent', 'orphan']], ['shodh', ['kid']], ['person:Asha', ['lone']]],
    },
    project: {
      hidden: [['p-a', ['lone']], ['p-b', ['parent']], ['', ['orphan']]],
      shown: [['p-a', ['lone']], ['p-b', ['parent', 'kid']], ['', ['orphan']]],
    },
    label: {
      hidden: [['experiments', ['parent']], ['writing', ['parent']], ['', ['lone', 'orphan']]],
      shown: [['experiments', ['parent']], ['writing', ['parent']], ['', ['kid', 'lone', 'orphan']]],
    },
  };
  for (const grouping of GROUPINGS) {
    for (const showSubIssues of [false, true]) {
      const got = groupIssues(tasks, grouping, { showSubIssues, projectNames }).map(g => [g.value, g.issues.map(t => t.id)]);
      assert.deepEqual(got, expected[grouping][showSubIssues ? 'shown' : 'hidden'], `${grouping} ${showSubIssues}`);
    }
  }
  const index = indexIssues(tasks, []);
  assert.deepEqual(subIssueProgress(tasks[0], index), { done: 0, total: 1 });
});

test('rows: a header per group with issues, its issues unless folded', () => {
  const tasks = [issue({ id: 'a' }), issue({ id: 'b', status: 'completed' })];
  const groups = groupIssues(tasks, 'status', { showSubIssues: false });
  const rows = issueRows(groups, new Set(['status:completed']));
  assert.deepEqual(rows.map(r => (r.kind === 'group' ? `#${r.group.value}${r.collapsed ? '-' : ''}` : r.issue.id)), ['#pending', 'a', '#completed-']);
});

test('at risk: a table of cases, each with its reason', () => {
  const blocker = (fields: Partial<TodoItem>) => issue({ id: 'blocker', ...fields });
  const cases: [string, Partial<TodoItem>, Partial<TodoItem> | null, string | null][] = [
    ['no due date', {}, null, null],
    ['overdue', { dueDate: '2026-11-25' }, null, 'overdue'],
    ['overdue, in progress', { dueDate: '2026-11-25', status: 'in_progress' }, null, 'overdue'],
    ['due today, Todo', { dueDate: '2026-11-26' }, null, 'dueSoon'],
    ['due in 2 days, Backlog', { dueDate: '2026-11-28', status: 'backlog' }, null, 'dueSoon'],
    ['due in 3 days, Todo', { dueDate: '2026-11-29' }, null, null],
    ['due tomorrow, started', { dueDate: '2026-11-27', status: 'in_progress' }, null, null],
    ['done and overdue', { dueDate: '2026-11-01', status: 'completed' }, null, null],
    ['canceled and overdue', { dueDate: '2026-11-01', status: 'canceled' }, null, null],
    ['blocker due after it', { dueDate: '2026-12-10' }, { dueDate: '2026-12-12' }, 'blockerLate'],
    ['blocker due before it', { dueDate: '2026-12-10' }, { dueDate: '2026-12-08' }, null],
    ['blocker overdue', { dueDate: '2026-12-10' }, { dueDate: '2026-11-20' }, 'blockerOverdue'],
    ['blocker overdue, no due date', {}, { dueDate: '2026-11-20' }, 'blockerOverdue'],
    ['blocker done and late', { dueDate: '2026-12-10' }, { dueDate: '2026-12-12', status: 'completed' }, null],
    ['due at a time, overdue', { dueDate: '2026-11-25T09:00' }, null, 'overdue'],
  ];
  for (const [name, fields, blockerFields, want] of cases) {
    const task = issue({ id: 'task', ...fields });
    const tasks = blockerFields ? [task, blocker(blockerFields)] : [task];
    const index = indexIssues(tasks, blockerFields ? [blocks('blocker', 'task')] : []);
    assert.equal(riskOf(task, index, NOW)?.kind ?? null, want, name);
  }
});

test("a project's progress is counted from its issues, and its risk has a reason", () => {
  assert.deepEqual(projectProgress({ backlog: 1, pending: 2, in_progress: 1, completed: 3, canceled: 1 }), { done: 4, total: 8 });
  assert.deepEqual(projectProgress({}), { done: 0, total: 0 });
  const project = { id: 'p', status: 'in_progress', targetDate: '2026-12-05' };
  const cases: [string, Partial<typeof project>, Partial<TodoItem>[], string | null][] = [
    ['all due before target', {}, [{ dueDate: '2026-12-04' }], null],
    ['open issue due after target', {}, [{ dueDate: '2026-12-09' }], 'dueAfterTarget'],
    ['done issue due after target', {}, [{ dueDate: '2026-12-09', status: 'completed' }], null],
    ['no target, issue overdue', { targetDate: undefined }, [{ dueDate: '2026-11-20' }], 'issuesAtRisk'],
    ['no target, nothing late', { targetDate: undefined }, [{ dueDate: '2026-12-20', status: 'in_progress' }], null],
    ['project done', { status: 'completed' }, [{ dueDate: '2026-12-09' }], null],
  ];
  for (const [name, change, fields, want] of cases) {
    const tasks = fields.map((f, i) => issue({ id: `i${i}`, projectId: 'p', ...f }));
    const risk = projectRisk({ ...project, ...change }, tasks, indexIssues(tasks, []), NOW);
    assert.equal(risk?.kind ?? null, want, name);
  }
  const p = (id: string, workspaceId: string, targetDate: string | null): ProjectSummary => ({
    id, workspaceId, name: id, description: '', status: 'planned', targetDate, createdAt: '', updatedAt: '', counts: {},
  });
  assert.deepEqual(
    sortProjects([p('x', 'w2', null), p('y', 'w1', '2026-12-20'), p('z', 'w1', '2026-12-01'), p('q', 'w2', '2026-12-02')], ['w1', 'w2']).map(x => x.id),
    ['z', 'y', 'q', 'x'],
  );
});

test('moving and selecting by key, and an issue found by its id', () => {
  const ids = ['a', 'b', 'c', 'd'];
  assert.equal(moveFocus(ids, null, 1), 'a');
  assert.equal(moveFocus(ids, null, -1), 'd');
  assert.equal(moveFocus(ids, 'b', 1), 'c');
  assert.equal(moveFocus(ids, 'd', 1), 'd');
  assert.equal(moveFocus([], 'a', 1), null);
  assert.deepEqual([...extendSelection(ids, 'b', 'd')], ['b', 'c', 'd']);
  assert.deepEqual([...extendSelection(ids, 'c', 'a')], ['a', 'b', 'c']);
  const tasks = [issue({ id: 'x', key: 'THE-12' })];
  assert.equal(issueByKey(tasks, 'the-12')?.id, 'x');
  assert.equal(issueByKey(tasks, 'THE-13'), null);
  assert.equal(issueByKey(tasks, 'not a key'), null);
});

test('display options and filters as stored: each field checked, anything else the default', () => {
  assert.deepEqual(parseDisplay(null), DEFAULT_DISPLAY);
  assert.deepEqual(parseDisplay('{oops'), DEFAULT_DISPLAY);
  assert.deepEqual(parseDisplay('{"grouping":"label","ordering":"due","showSubIssues":true}'),
    { grouping: 'label', ordering: 'due', showSubIssues: true });
  assert.deepEqual(parseDisplay('{"grouping":"colour","ordering":7}'), DEFAULT_DISPLAY);
  assert.deepEqual(parseFilters('{"status":["pending","nope"],"due":"week","blocked":true,"label":[1,"x"]}'),
    { ...NO_FILTERS, status: ['pending'], due: 'week', blocked: true, label: ['x'] });
  assert.deepEqual(parseFilters('[]'), { ...NO_FILTERS });
});

test('5,000 issues: grouped, ordered and their first screen of rows found in under 100 ms', () => {
  const statuses = ['backlog', 'pending', 'in_progress', 'completed', 'canceled'];
  const priorities = ['urgent', 'high', 'medium', 'low', 'none'];
  const tasks: TodoItem[] = [];
  for (let i = 0; i < 5000; i++) {
    tasks.push(issue({
      id: `t${i}`,
      status: statuses[i % 5],
      priority: priorities[(i * 7) % 5],
      tags: i % 3 === 0 ? ['experiments'] : [],
      projectId: i % 4 === 0 ? 'p1' : null,
      parentId: i % 10 === 9 ? `t${i - 1}` : null,
      dueDate: i % 2 === 0 ? `2026-12-${String(1 + (i % 28)).padStart(2, '0')}` : null,
    }));
  }
  const links = Array.from({ length: 500 }, (_, i) => blocks(`t${i * 2}`, `t${i * 2 + 1}`));
  // The fastest of a few runs after a warm-up, so other test files running alongside on the
  // same cores do not count as the model's time.
  const run = () => {
    const index = indexIssues(tasks, links);
    const filtered = filterIssues(tasks, { ...NO_FILTERS, blocked: false }, index, NOW);
    const rows = issueRows(groupIssues(orderIssues(filtered, 'priority'), 'status', { showSubIssues: false }), new Set());
    const range = visibleRange(0, 700, 36, rows.length, 8);
    for (const row of rows.slice(range.start, range.end)) if (row.kind === 'issue') riskOf(row.issue, index, NOW);
    return { rows, range };
  };
  run();
  let took = Number.POSITIVE_INFINITY;
  let result = run();
  for (let i = 0; i < 5; i++) {
    const started = performance.now();
    result = run();
    took = Math.min(took, performance.now() - started);
  }
  const { rows, range } = result;
  assert.ok(took < 100, `${took.toFixed(1)} ms`);
  // Only a screen of rows is drawn, not all of them.
  assert.ok(range.end - range.start <= 30, `${range.end - range.start} rows drawn`);
  assert.equal(rows.filter(r => r.kind === 'issue').length, 4500, 'sub-issues under their shown parent have no row');
  assert.deepEqual(visibleRange(3600, 700, 36, rows.length, 8), { start: 92, end: 128 });
});
