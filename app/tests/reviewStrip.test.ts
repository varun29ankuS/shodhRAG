/**
 * The daily review's strip atop Tasks (src/features/issues/review.ts): what it reads, every
 * state it shows, and that nothing moves under the user: no strip put on screen while Tasks
 * is, the collapsed count updated in place, expanded rows changed only by Show.
 *   node --experimental-strip-types --test app/tests/reviewStrip.test.ts
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { existsSync, readFileSync } from 'node:fs';
import { dirname, relative, resolve } from 'node:path';
import { setFormatLocale } from '../src/i18n/format.ts';
import {
  NO_STRIP,
  REVIEW_UNDO_MS,
  REVIEW_WAIT_MS,
  applyTip,
  duplicatesNote,
  firstStrip,
  fixWords,
  helpNote,
  moreWords,
  outcomeWords,
  parseFinding,
  parseReview,
  reviewTime,
  reviewTitle,
  rowAction,
  rowDismissal,
  stripReducer,
  stripView,
} from '../src/features/issues/review.ts';
import type { ReviewFinding, ReviewToday, StripAction, StripState } from '../src/features/issues/review.ts';
import { SRC, source, withoutComments } from './moduleGraph.ts';

setFormatLocale('en-GB');

/** Thursday 11 December 2025, 10:30 local; the review ended at 09:00. */
const NOW = new Date(2025, 11, 11, 10, 30);
const NINE = new Date(2025, 11, 11, 9, 0).toISOString();

const finding = (id: string, fields: Partial<ReviewFinding> = {}): ReviewFinding => ({
  id, rule: 'overdue', state: 'open', subjectKind: 'task', subjectId: `task-${id}`, key: `THE-${id}`, title: `Issue ${id}`,
  reason: 'Overdue since Tue 9 Dec', otherId: null, fix: { field: 'due', value: '2025-12-12', otherKey: null }, ...fields,
});

const review = (findings: ReviewFinding[], fields: Partial<ReviewToday> = {}): ReviewToday => ({
  state: 'done', runId: 'run-1', finishedAt: NINE, summary: null, error: null, findings, total: findings.length,
  decided: 0, more: 0, duplicatesSkipped: null, nextAt: null, ...fields,
});

const read = (today: ReviewToday, fields: { hiddenRun?: string | null; asked?: boolean } = {}): StripAction =>
  ({ type: 'read', today, hiddenRun: fields.hiddenRun ?? null, asked: fields.asked ?? false });
const run = (state: StripState, ...actions: StripAction[]) => actions.reduce(stripReducer, state);
const opened = (today: ReviewToday, hiddenRun: string | null = null) => run(NO_STRIP, read(today, { hiddenRun }));
const ids = (state: StripState) => state.rows.map(r => r.finding.id);
const view = (state: StripState) => {
  const shown = stripView(state, NOW);
  assert.ok(shown, 'the strip is on screen');
  return shown;
};

const FOUR = [finding('12'), finding('15'), finding('18'), finding('7')];
const never: ReviewToday = review([], { state: 'never', runId: null, finishedAt: null });
const running: ReviewToday = review([], { state: 'running', runId: 'run-2', finishedAt: null });
const failed: ReviewToday = review([], { state: 'failed', runId: 'run-2', error: 'The task database is locked' });

// ── What it reads ─────────────────────────────────────────────────

test('the answer is read field by field; what this build does not know is left out', () => {
  const wire = {
    state: 'done', runId: 'run-1', finishedAt: NINE, summary: '1 suggestion', error: null, total: 3, decided: 1, more: 6,
    duplicatesSkipped: 'no_models', nextAt: null,
    findings: [
      { id: 'f1', rule: 'duplicate', state: 'open', subjectKind: 'task', subjectId: 't1', key: 'THE-18', title: 'Run baselines again', reason: 'Looks like THE-15', otherId: 't0', fix: { field: 'duplicate', value: 't0', otherKey: 'THE-15' } },
      { id: 'f2', rule: 'a_newer_rule', state: 'open', subjectKind: 'task', subjectId: 't2', title: 'x' },
      { id: 'f3', rule: 'overdue', state: 'open', subjectKind: 'project', subjectId: 'p1', title: 'x' },
      { id: 'f4', rule: 'overdue', state: 'open', subjectKind: 'task', subjectId: 't4', title: 'x', fix: { field: 'owner', value: 'me' } },
      { id: 'f5', rule: 'overdue', state: 'applied', subjectKind: 'task', subjectId: 't5', title: 'x', fix: null },
    ],
  };
  const today = parseReview(wire);
  assert.ok(today);
  assert.deepEqual(today.findings.map(f => f.id), ['f1']);
  assert.deepEqual(today.findings[0].fix, { field: 'duplicate', value: 't0', otherKey: 'THE-15' });
  assert.deepEqual([today.total, today.decided, today.more, today.duplicatesSkipped], [3, 1, 6, 'no_models']);
  assert.equal(parseReview({ ...wire, state: 'paused' }), null);
  assert.equal(parseReview(null), null);
  // A command's answer keeps its state; one that cannot be read is no answer.
  assert.equal(parseFinding({ ...wire.findings[0], state: 'stale' })?.state, 'stale');
  assert.equal(parseFinding({ id: 'f1' }), null);
});

// ── The states ────────────────────────────────────────────────────

test('opening Tasks: no strip before a first review, while one runs, or when there was nothing to review', () => {
  for (const today of [never, running, review([], { state: 'skipped', summary: 'No open tasks yet' })]) {
    assert.equal(stripView(opened(today), NOW), null, today.state);
  }
  assert.equal(stripView(NO_STRIP, NOW), null, 'nothing until the read answers');
});

test('suggestions: one line, collapsed, with the count and the time', () => {
  const shown = view(opened(review(FOUR)));
  assert.equal(shown.kind, 'suggestions');
  assert.equal(shown.text, 'Today’s review · 4 suggestions · 09:00');
  assert.deepEqual([shown.expanded, shown.canToggle, shown.canHide, shown.canRetry, shown.newReview], [false, true, false, false, false]);
  assert.equal(view(opened(review([FOUR[0]]))).text, 'Today’s review · 1 suggestion · 09:00');
  // Review opens the rows, in rank order; Hide closes them.
  const open = run(opened(review(FOUR)), { type: 'toggle' });
  assert.equal(view(open).expanded, true);
  assert.deepEqual(ids(open), ['12', '15', '18', '7']);
  assert.equal(view(run(open, { type: 'toggle' })).expanded, false);
});

test("another day's review says so, with its day", () => {
  const before = review(FOUR, { finishedAt: new Date(2025, 11, 10, 9, 0).toISOString() });
  assert.equal(reviewTitle(before, NOW), 'Last review');
  assert.match(view(opened(before)).text, /^Last review · 4 suggestions · .*10 Dec, 09:00$/);
  assert.equal(reviewTime(null, NOW), '');
  assert.equal(reviewTime('nonsense', NOW), '');
});

test('nothing to fix: a quiet line, hidden by × until the next review', () => {
  const none = review([]);
  const shown = view(opened(none));
  assert.equal(shown.kind, 'nothing');
  assert.equal(shown.text, 'Reviewed 09:00 · nothing to fix');
  assert.deepEqual([shown.canHide, shown.canToggle], [true, false]);
  assert.equal(stripView(run(opened(none), { type: 'hide' }), NOW), null);
  // The same review stays hidden on the next visit; a newer one, or one with suggestions, shows.
  assert.equal(stripView(opened(none, 'run-1'), NOW), null);
  assert.equal(view(opened(review([], { runId: 'run-2' }), 'run-1')).kind, 'nothing');
  assert.equal(view(opened(review(FOUR), 'run-1')).kind, 'suggestions');
});

test('every finding decided: done', () => {
  const shown = view(opened(review([], { total: 4, decided: 4 })));
  assert.equal(shown.kind, 'done');
  assert.equal(shown.text, 'Today’s review: done');
  assert.equal(shown.canHide, true);
});

test("a review that couldn't run says so, with its reason and Try again", () => {
  const shown = view(opened(failed));
  assert.equal(shown.kind, 'failed');
  assert.equal(shown.text, 'Review couldn’t run');
  assert.equal(shown.tip, 'The task database is locked');
  assert.deepEqual([shown.canRetry, shown.canToggle, shown.canHide], [true, false, false]);
  // Asked for again: checking, until a run answers; the old failure read again changes nothing.
  const asked = run(opened(failed), { type: 'retry', on: true });
  assert.equal(view(asked).kind, 'checking');
  assert.equal(view(asked).canRetry, false);
  assert.equal(view(run(asked, read(failed))).kind, 'checking');
  assert.equal(view(run(asked, read({ ...failed, runId: 'run-3' }))).kind, 'failed');
  assert.equal(view(run(asked, read(review(FOUR, { runId: 'run-3' })))).kind, 'suggestions');
  assert.equal(view(run(asked, { type: 'retry', on: false })).kind, 'failed', 'it could not be started');
});

test('checking shows only on a strip already on screen, over the rows it has', () => {
  const collapsed = run(opened(review(FOUR)), read(running));
  assert.equal(view(collapsed).kind, 'checking');
  assert.equal(view(collapsed).text, 'Checking your tasks…');
  assert.deepEqual(ids(collapsed), ['12', '15', '18', '7'], 'what the running review holds is not final');
  const expanded = run(opened(review(FOUR)), { type: 'toggle' }, read(running));
  assert.equal(view(expanded).expanded, true);
  assert.deepEqual(ids(expanded), ['12', '15', '18', '7']);
});

test('duplicates not checked, and the issues beyond the list, are said', () => {
  const today = review(FOUR, { duplicatesSkipped: 'no_models', more: 6 });
  const shown = view(run(opened(today), { type: 'toggle' }));
  assert.equal(shown.note, 'Duplicates not checked: search models not installed');
  assert.equal(shown.more, 6);
  assert.equal(moreWords(6), '6 more in At risk');
  assert.equal(duplicatesNote(review([], { duplicatesSkipped: 'too_many' })), 'Duplicates not checked: too many issues');
  assert.equal(duplicatesNote(review([])), null);
  // Nothing to fix still says what was not checked.
  assert.equal(view(opened(review([], { duplicatesSkipped: 'no_models' }))).tip, 'Duplicates not checked: search models not installed');
});

test("the model's help: its words and suggestions are read, and what it could not do is said", () => {
  const wire = {
    ...review([]), total: 2, modelHelp: { state: 'done', reason: null, detail: null },
    findings: [
      { ...FOUR[0], words: 'The draft waits on this' },
      { ...FOUR[1], rule: 'model', reason: 'It is short', fix: { field: 'priority', value: 'high', otherKey: null } },
    ],
  };
  const today = parseReview(wire);
  assert.ok(today);
  assert.deepEqual(today.findings.map(f => [f.rule, f.words, f.reason]), [
    ['overdue', 'The draft waits on this', 'Overdue since Tue 9 Dec'],
    ['model', undefined, 'It is short'],
  ]);
  assert.equal(view(opened(today)).help, null, 'it helped: nothing more to say');
  assert.equal(parseReview({ ...wire, modelHelp: { state: 'later' } })?.modelHelp, undefined);
  assert.equal(helpNote(review([])), null, 'off');

  const note = (state: string, reason: string | null = null, detail: string | null = null) => {
    const read = parseReview({ ...review(FOUR), modelHelp: { state, reason, detail } });
    assert.ok(read);
    const shown = view(opened(read));
    assert.equal(shown.text, 'Today’s review · 4 suggestions · 09:00');
    return [shown.help?.text, shown.help?.tip];
  };
  assert.deepEqual(note('waiting'), ['model help after your chat', 'Chat gets its calls first']);
  assert.deepEqual(note('failed', 'no_answer', 'Too many requests'), ['model help failed', 'Too many requests']);
  assert.deepEqual(note('failed', 'no_answer'), ['model help failed', 'The model didn’t answer']);
  assert.deepEqual(note('failed', 'unreadable'), ['model help failed', 'The model’s answer couldn’t be read']);
  assert.deepEqual(note('failed', 'stopped'), ['model help failed', 'Shodh closed during the call']);
  assert.deepEqual(note('skipped', 'chat'), ['model help skipped', 'Chat needed the calls']);
  assert.deepEqual(note('skipped', 'local_only'), ['model help skipped', 'Local-only is on']);
  assert.deepEqual(note('skipped', 'used'), ['model help skipped', 'Today’s call is used']);
});

test("the model's words come into open rows in place; its order and suggestions wait", () => {
  const waiting = review(FOUR, { modelHelp: { state: 'waiting', reason: null, detail: null } });
  const open = run(opened(waiting), { type: 'toggle' });
  const added = finding('30', { rule: 'model', reason: 'It is short' });
  const helped = review([FOUR[2], { ...FOUR[0], words: 'The draft waits on this' }, added], { modelHelp: { state: 'done', reason: null, detail: null } });
  const later = run(open, read(helped));
  assert.deepEqual(ids(later), ['12', '15', '18', '7']);
  assert.equal(row(later, '12').finding.words, 'The draft waits on this');
  assert.equal(row(later, '15').finding.words, undefined);
  assert.deepEqual([view(later).help, view(later).newReview], [null, false]);
  assert.deepEqual(ids(run(later, { type: 'toggle' }, { type: 'toggle' })), ['18', '12', '30']);
  // Another review's words are not these rows'.
  assert.equal(row(run(open, read({ ...helped, runId: 'run-2' })), '12').finding.words, undefined);
});

test("the model's text is shown as text only", () => {
  const strip = withoutComments(source('features/issues/ReviewStrip.tsx'));
  assert.doesNotMatch(strip, /dangerouslySetInnerHTML|innerHTML|Markdown/);
  assert.match(strip, /const reason = finding\.words \?\? finding\.reason;/);
  assert.match(strip, /title=\{reason\} className="[^"]*">\{reason\}</);
  // The rule's own words stay, on hover.
  assert.match(strip, /<span title=\{finding\.reason\}/);
  assert.match(strip, /finding\.rule === 'model' && \(\s*<span title=\{tr\('tasks\.review\.modelTip'\)\}/);
});

// ── Nothing moves under the user ──────────────────────────────────

test('a review that ends while Tasks is on screen puts no strip there', () => {
  for (const first of [never, running, review([], { state: 'skipped' })]) {
    const later = run(opened(first), read(running), read(review(FOUR, { runId: 'run-2' })));
    assert.equal(stripView(later, NOW), null, first.state);
  }
  // Nor after the opening read failed, or after the user hid it.
  assert.equal(stripView(run(NO_STRIP, { type: 'missed' }, read(review(FOUR))), NOW), null);
  assert.equal(stripView(run(opened(review([])), { type: 'hide' }, read(review(FOUR, { runId: 'run-2' }))), NOW), null);
});

test('Tasks opens on the last answer known; the read made then puts no strip there and takes none away', () => {
  // Known: drawn at first paint, then only its words change.
  const known = firstStrip(review(FOUR), null);
  assert.deepEqual([known.opened, view(known).text], [true, 'Today’s review · 4 suggestions · 09:00']);
  for (const today of [review(FOUR.slice(1)), review([], { total: 4, decided: 4 }), running, failed, review([], { state: 'skipped' }), never]) {
    assert.ok(stripView(run(known, read(today)), NOW), today.state);
  }
  // Known to have none, or hidden: a newer review waits for the next opening.
  const next = review(FOUR, { runId: 'run-2' });
  for (const none of [firstStrip(never, null), firstStrip(review([]), 'run-1')]) {
    assert.equal(none.opened, true);
    assert.equal(stripView(run(none, read(next)), NOW), null);
  }
  assert.equal(view(firstStrip(next, 'run-1')).kind, 'suggestions');
});

test('with nothing known the issues wait for the answer, briefly; a late one inserts nothing', () => {
  const first = firstStrip(null, null);
  assert.equal(first.opened, false, 'the issues are not drawn yet');
  assert.equal(view(run(first, read(review(FOUR)))).kind, 'suggestions');
  const late = run(first, { type: 'missed' });
  assert.equal(late.opened, true, 'the issues are drawn');
  assert.equal(stripView(run(late, read(review(FOUR))), NOW), null);
  // A click that asked for it still opens it.
  assert.equal(view(run(late, read(review(FOUR), { asked: true }))).expanded, true);
  assert.ok(REVIEW_WAIT_MS <= 200);
  const views = withoutComments(source('features/issues/IssuesView.tsx'));
  assert.match(views, /const stripSettled = place\.kind !== 'view' \|\| review\.state\.opened;/);
  assert.match(views, /stripSettled \? issuesPane : /);
  // A change reads the answer again; it never forgets the one kept.
  const hook = withoutComments(source('features/issues/useReview.ts'));
  assert.doesNotMatch(hook, /dropViewCacheOn/);
  assert.match(hook, /if \(openTasks\) openTasks\(\);\s*else readReview\(\)/);
});

test('a collapsed strip updates its count in place', () => {
  const later = run(opened(review(FOUR)), read(review(FOUR.slice(1), { total: 4, decided: 1 })));
  assert.equal(view(later).text, 'Today’s review · 3 suggestions · 09:00');
  const next = run(later, read(running), read(review([finding('20')], { runId: 'run-2' })));
  assert.equal(view(next).text, 'Today’s review · 1 suggestion · 09:00');
  assert.deepEqual([view(next).expanded, view(next).newReview], [false, false]);
  // Skipped or empty, it keeps its line.
  assert.equal(view(run(later, read(review([], { state: 'skipped', runId: 'run-3', summary: 'No open tasks yet' })))).text, 'No open tasks yet');
  assert.equal(view(run(later, read(review([], { runId: 'run-3' })))).kind, 'nothing');
});

test('expanded rows change only on Show', () => {
  const open = run(opened(review(FOUR)), { type: 'toggle' });
  // The same review, with fewer findings and another order: the rows stay.
  const same = run(open, read(review([FOUR[2], FOUR[0]])));
  assert.deepEqual(ids(same), ['12', '15', '18', '7']);
  assert.equal(view(same).newReview, false);
  // A newer one waits behind Show.
  const next = run(same, read(running), read(review([finding('20'), FOUR[1]], { runId: 'run-2' })));
  assert.deepEqual(ids(next), ['12', '15', '18', '7']);
  assert.deepEqual([view(next).newReview, view(next).text], [true, 'Today’s review · 4 suggestions · 09:00']);
  const shown = run(next, { type: 'show' });
  assert.deepEqual(ids(shown), ['20', '15']);
  assert.deepEqual([view(shown).newReview, view(shown).expanded], [false, true]);
  // Closing it also shows the newest count.
  assert.equal(view(run(next, { type: 'toggle' })).text, 'Today’s review · 2 suggestions · 09:00');
  // One that failed offers Try again over the same rows.
  const broken = run(open, read(failed));
  assert.deepEqual([view(broken).kind, view(broken).expanded, ids(broken).length], ['failed', true, 4]);
});

test('a click elsewhere opens the review as it is now, wherever the strip was', () => {
  const asked = run(opened(never), read(review(FOUR), { asked: true }));
  assert.equal(view(asked).expanded, true);
  assert.deepEqual(ids(asked), ['12', '15', '18', '7']);
  // Over rows already open, it reads them again; a hidden one shows.
  const again = run(asked, read(review([finding('20')], { runId: 'run-2' }), { asked: true }));
  assert.deepEqual(ids(again), ['20']);
  assert.equal(view(run(opened(review([]), 'run-1'), read(review([]), { asked: true, hiddenRun: 'run-1' }))).kind, 'nothing');
  assert.equal(stripView(run(NO_STRIP, read(never, { asked: true })), NOW), null, 'before the first review there is none');
  // Asked for while one runs, it opens on what that run finds.
  const early = run(NO_STRIP, read(running, { asked: true }));
  assert.equal(view(early).kind, 'checking');
  assert.equal(view(run(early, read(review(FOUR, { runId: 'run-2' })))).expanded, true);
});

// ── A row ─────────────────────────────────────────────────────────

const row = (state: StripState, id: string) => {
  const found = state.rows.find(r => r.finding.id === id);
  assert.ok(found, id);
  return found;
};
const open = () => run(opened(review(FOUR)), { type: 'toggle' });
const decided = (id: string, state: ReviewFinding['state'], turn = 1): StripAction[] => [
  { type: 'busy', id },
  { type: 'decided', id, finding: finding(id, { state }), turn },
];

test('applied: what changed, with Undo; then the row leaves and the count drops', () => {
  const busy = run(open(), { type: 'busy', id: '12' });
  assert.equal(row(busy, '12').busy, true);
  const applied = run(open(), ...decided('12', 'applied'));
  assert.equal(outcomeWords(row(applied, '12')), 'Due moved to Fri 12 Dec');
  assert.equal(rowAction(row(applied, '12')), 'undo');
  assert.equal(rowDismissal(row(applied, '12')), null);
  assert.deepEqual(ids(applied), ['12', '15', '18', '7'], 'it keeps its place while Undo is offered');
  const left = run(applied, { type: 'over', id: '12', turn: 1 });
  assert.deepEqual(ids(left), ['15', '18', '7']);
  assert.equal(view(left).text, 'Today’s review · 3 suggestions · 09:00');
  assert.equal(REVIEW_UNDO_MS, 5000);
});

test('Undo brings the finding back; the time of the decision undone no longer counts', () => {
  const undone = run(open(), ...decided('12', 'applied', 1), ...decided('12', 'open', 2), { type: 'over', id: '12', turn: 1 }, { type: 'over', id: '12', turn: 2 });
  assert.equal(row(undone, '12').phase, 'open');
  assert.equal(rowAction(row(undone, '12')), 'apply');
  const again = run(undone, ...decided('12', 'applied', 3), { type: 'over', id: '12', turn: 1 });
  assert.equal(ids(again).length, 4);
  assert.equal(ids(run(again, { type: 'over', id: '12', turn: 3 })).length, 3);
});

test('dismissed and changed since', () => {
  const dismissed = run(open(), ...decided('15', 'dismissed'));
  assert.equal(outcomeWords(row(dismissed, '15')), 'Hidden for 14 days');
  assert.equal(rowAction(row(dismissed, '15')), 'undo');
  const stale = run(open(), ...decided('15', 'stale'));
  assert.equal(outcomeWords(row(stale, '15')), 'Changed since the review');
  assert.deepEqual([rowAction(row(stale, '15')), rowDismissal(row(stale, '15'))], [null, null]);
  assert.deepEqual(ids(run(stale, { type: 'over', id: '15', turn: 1 })), ['12', '18', '7']);
});

test('no row leaves from under the pointer or the keyboard', () => {
  const held = run(open(), { type: 'hold', on: true }, ...decided('12', 'applied'), { type: 'over', id: '12', turn: 1 });
  assert.deepEqual(ids(held), ['12', '15', '18', '7']);
  assert.equal(rowAction(row(held, '12')), 'undo', 'Undo still works while it waits');
  assert.deepEqual(ids(run(held, { type: 'hold', on: false })), ['15', '18', '7']);
});

test('a command that failed says why on its row, which stays', () => {
  const refused = run(open(), { type: 'busy', id: '12' }, { type: 'refused', id: '12', message: 'Tasks are read-only' });
  assert.deepEqual([row(refused, '12').error, row(refused, '12').busy, rowAction(row(refused, '12'))], ['Tasks are read-only', false, 'apply']);
  // An Undo that could not be done: nothing takes the reason away but the user.
  const kept = run(open(), ...decided('12', 'applied', 1), { type: 'busy', id: '12' }, { type: 'refused', id: '12', message: 'The due date changed since' }, { type: 'over', id: '12', turn: 1 });
  assert.equal(row(kept, '12').error, 'The due date changed since');
  assert.deepEqual([rowAction(row(kept, '12')), rowDismissal(row(kept, '12'))], ['undo', 'close']);
  // Closed by the user, it goes at once, and alone: the others still wait for the pointer.
  const held = run(kept, { type: 'hold', on: true }, ...decided('15', 'applied', 2), { type: 'over', id: '15', turn: 2 }, { type: 'close', id: '12' });
  assert.deepEqual(ids(held), ['15', '18', '7']);
});

test('the last row closes the strip: done, or the newer review it held back', () => {
  const one = run(opened(review([FOUR[0]], { total: 4, decided: 3 })), { type: 'toggle' }, ...decided('12', 'applied'));
  const done = run(one, { type: 'over', id: '12', turn: 1 });
  assert.deepEqual([view(done).kind, view(done).expanded], ['done', false]);
  const next = run(one, read(review(FOUR, { runId: 'run-2' })), { type: 'over', id: '12', turn: 1 });
  assert.deepEqual([view(next).text, view(next).expanded], ['Today’s review · 4 suggestions · 09:00', false]);
  // Closed inside the Undo time, a decided row is not counted again.
  assert.equal(view(run(open(), ...decided('12', 'applied'), { type: 'toggle' })).text, 'Today’s review · 3 suggestions · 09:00');
});

test("a row's change in words, for each fix", () => {
  const due = finding('1').fix;
  const status = { field: 'status', value: 'in_progress', otherKey: null } as const;
  const duplicate = { field: 'duplicate', value: 't0', otherKey: 'THE-15' } as const;
  assert.equal(fixWords(due), 'Due Fri 12 Dec');
  assert.equal(fixWords({ field: 'due', value: '2025-12-12T17:00', otherKey: null }), 'Due Fri 12 Dec');
  assert.equal(fixWords(status), 'In progress');
  assert.equal(fixWords(duplicate), 'Mark duplicate');
  const priority = { field: 'priority', value: 'high', otherKey: null } as const;
  assert.equal(fixWords(priority), 'Priority: High');
  assert.equal(outcomeWords({ finding: finding('1', { fix: priority }), phase: 'applied' }), 'Priority set to High');
  assert.equal(fixWords(null), '');
  assert.equal(applyTip(due), 'Make this change; Undo puts it back');
  assert.equal(applyTip(duplicate), 'Cancel it and link it to THE-15; Undo puts it back');
  const applied = (fix: ReviewFinding['fix']) => outcomeWords({ finding: finding('1', { fix }), phase: 'applied' });
  assert.equal(applied(status), 'Moved to In progress');
  assert.equal(applied(duplicate), 'Marked duplicate of THE-15');
  assert.equal(outcomeWords({ finding: finding('1'), phase: 'open' }), null);
  // A repeat's question has one action, and no ×.
  const waiting = { finding: finding('7', { rule: 'repeat_waiting', fix: null }), phase: 'open', error: null } as const;
  assert.deepEqual([rowAction(waiting), rowDismissal(waiting)], ['answer', null]);
  assert.deepEqual([rowAction(row(open(), '12')), rowDismissal(row(open(), '12'))], ['apply', 'dismiss']);
});

// ── The commands, and where it loads ──────────────────────────────

test('each action calls its own command, by its literal name', () => {
  const api = withoutComments(source('features/issues/reviewApi.ts'));
  assert.match(api, /invoke<unknown>\('review_today'\)/);
  for (const command of ['review_apply', 'review_unapply', 'review_dismiss', 'review_undismiss']) {
    assert.ok(api.includes(`invoke<unknown>('${command}', { findingId })`), command);
  }
  assert.match(api, /invoke\('review_run_now'\)/);
  const hook = withoutComments(source('features/issues/useReview.ts'));
  assert.match(hook, /row\.phase === 'applied' \? reviewUnapply : reviewUndismiss/);
  assert.match(hook, /apply: id => void decide\(id, reviewApply\)/);
  assert.match(hook, /dismiss: id => void decide\(id, reviewDismiss\)/);
});

test('the strip sits atop the issue lists only, and a double click applies once', () => {
  const views = withoutComments(source('features/issues/IssuesView.tsx'));
  assert.match(views, /\{place\.kind === 'view' && !pageAlone && \(\s*<ReviewStrip/);
  const strip = withoutComments(source('features/issues/ReviewStrip.tsx'));
  assert.match(strip, /if \(busy \|\| e\.detail > 1\) return;\s*if \(action === 'apply'\)/);
  // The focus is handed on only when it was lost, never taken from where the user put it.
  assert.equal(strip.match(/focusElsewhere\((?:root|list)\)\) \{/g)?.length, 2);
  // Its rows are not the list's: the issue keys, the assistant's highlight and the tour find those.
  assert.doesNotMatch(strip, /data-issue-row=/);
  assert.doesNotMatch(strip, /agentItemKey\('task'/);
});

/** Every module the main window loads at start-up: static imports with a value, from main.tsx. */
function startUp(): Set<string> {
  const seen = new Set<string>();
  const queue = [resolve(SRC, 'main.tsx')];
  while (queue.length > 0) {
    const file = queue.shift() as string;
    const name = relative(SRC, file).replace(/\\/g, '/');
    if (seen.has(name)) continue;
    seen.add(name);
    const text = withoutComments(readFileSync(file, 'utf8'));
    for (const m of text.matchAll(/(?:^|\n)\s*(?:import|export)\s(?!type\b)(?:[^'";]*?\sfrom\s*)?["']([^"'\n]+)["']/g)) {
      const spec = m[1];
      const base = spec.startsWith('@/') ? resolve(SRC, spec.slice(2)) : spec.startsWith('.') ? resolve(dirname(file), spec) : null;
      if (!base) continue;
      const found = [base, `${base}.ts`, `${base}.tsx`, resolve(base, 'index.ts'), resolve(base, 'index.tsx')].find(p => /\.tsx?$/.test(p) && existsSync(p));
      if (found) queue.push(found);
    }
  }
  return seen;
}

test('the strip loads with Tasks, never at start-up', () => {
  const loaded = startUp();
  // The walk reaches the shell, the Inbox and the launch test's host, which are.
  for (const file of ['App-SplitView.tsx', 'features/inbox/InboxButton.tsx', 'features/launch/LaunchProbeHost.tsx']) assert.ok(loaded.has(file), file);
  for (const file of ['ReviewStrip.tsx', 'useReview.ts', 'review.ts', 'reviewApi.ts', 'IssuesView.tsx']) {
    assert.ok(!loaded.has(`features/issues/${file}`), file);
  }
});
