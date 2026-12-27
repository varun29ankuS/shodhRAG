/**
 * What Shodh comes to say, when, and where it stands. Run with Node 22.6+:
 *   node --experimental-strip-types --test app/tests/besideVisit.test.ts
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { VISIT_GAP_MS, nextChange, nextVisit, seenFrom, stillStands, toSay } from '../src/features/beside/visit.ts';
import type { Moment, Visit } from '../src/features/beside/visit.ts';
import { NO_VISITS, folderAsked, folderSought, notNow, nowMet, readVisitLog, remembered, saidHere, visitBegan, writeVisitLog } from '../src/features/beside/visitLog.ts';
import type { VisitLog } from '../src/features/beside/visitLog.ts';
import { eventMark, fileMark, folderMark, folderMarksOf } from '../src/features/beside/marks.ts';
import type { InboxItem } from '../src/features/inbox/model.ts';
import type { Evidence } from '../src/features/notices/model.ts';
import type { ViewTab } from '../src/lib/viewTabs.ts';

const MINUTE = 60_000;
const NOW = new Date(2026, 11, 14, 9, 0).getTime();
const STARTED = NOW - 60 * MINUTE;
const iso = (ms: number) => new Date(ms).toISOString();

const quiet = (over: Partial<Moment> = {}): Moment => ({
  now: NOW, startedAt: STARTED, view: 'tasks', typing: false, busy: false, hidden: false, arrival: 'walk', prepMinutes: 15,
  lastVisitAt: null, visited: new Set(), sentHome: new Set(), ...over,
});

const item = (id: string, kind: InboxItem['kind'], over: Partial<InboxItem> = {}): InboxItem =>
  ({ id, kind, status: 'needs_you', title: id, detail: null, link: null, data: {}, createdAt: iso(NOW - MINUTE), updatedAt: iso(NOW - MINUTE), ...over });

const approval = (id: string, over: Partial<InboxItem> = {}) => item(id, 'approval', {
  title: 'Send the draft?', link: { view: 'ask', target: { kind: 'conversation', conversationId: 'c' } }, data: { sessionId: 's', stepId: id }, ...over,
});

const evidence = (kind: Evidence['kind'], id: string, parent: string | null = null, at: string | null = null) => ({ kind, id, parent, label: id, at });

const notice = (id: string, facts: Record<string, unknown>, rests: unknown[] = [], over: Partial<InboxItem> = {}) =>
  item(`notice:${id}`, 'notice', { data: { notice: { id, facts, evidence: rests } }, ...over });

/** Something ordinary: an automation nobody reads. */
const ordinary = (id: string, over: Partial<InboxItem> = {}) => notice(id, { kind: 'unread_automation', automationId: 'a1', name: 'Digest', results: 5 }, [evidence('run', 'r1', 'a1')], {
  link: { view: 'automations', target: { kind: 'automation', automationId: 'a1', runId: null } }, ...over,
});

const meeting = (id: string, startsAt: number, over: Partial<InboxItem> = {}) => notice(id, { kind: 'meeting_prep', title: 'Viva', startsAt: iso(startsAt), documents: 1, mail: 0 }, [
  evidence('event', 'e1', null, iso(startsAt)), evidence('file', 'C:\\Papers\\HNSW\\Notes.pdf'),
], { link: { view: 'tasks', target: { kind: 'calendar', eventId: 'e1', date: '2026-12-14' } }, ...over });

const idOf = (visit: Visit | null) => visit?.item.id ?? null;

test('there are 15 minutes between visits, but not for an approval or a meeting about to start', () => {
  const at = quiet({ lastVisitAt: NOW - VISIT_GAP_MS + 1 });
  assert.equal(VISIT_GAP_MS, 15 * MINUTE);
  assert.equal(nextVisit([ordinary('o')], at), null);
  assert.equal(idOf(nextVisit([ordinary('o')], quiet({ lastVisitAt: NOW - VISIT_GAP_MS }))), 'notice:o');
  const asks = nextVisit([ordinary('o'), approval('a')], at);
  assert.ok(asks?.urgent && idOf(asks) === 'a');
  const soon = nextVisit([ordinary('o'), meeting('m', NOW + 15 * MINUTE)], at);
  assert.ok(soon?.urgent && idOf(soon) === 'notice:m');
  // Not yet under its prep time: it waits as the rest does.
  assert.equal(nextVisit([meeting('m', NOW + 16 * MINUTE)], at), null);
  assert.equal(nextVisit([meeting('m', NOW + 16 * MINUTE)], quiet())?.urgent, false);
  assert.equal(idOf(nextVisit([meeting('m', NOW + 16 * MINUTE)], { ...at, prepMinutes: 30 })), 'notice:m');
  // A clock set back does not silence it for hours.
  assert.equal(idOf(nextVisit([ordinary('o')], quiet({ lastVisitAt: NOW + 180 * MINUTE }))), 'notice:o');
});

test('nothing while typing, busy or hidden, on Ask, or when it is to wait: not even what is urgent', () => {
  const items = [approval('a'), meeting('m', NOW + MINUTE), ordinary('o')];
  assert.ok(nextVisit(items, quiet()));
  assert.ok(nextVisit(items, quiet({ arrival: 'appear' })));
  for (const over of [{ typing: true }, { busy: true }, { hidden: true }, { arrival: 'wait' }, { view: 'ask' }] as Partial<Moment>[]) {
    assert.equal(nextVisit(items, quiet(over)), null, JSON.stringify(over));
  }
});

test('an approval comes before anything else, then the meeting that starts first', () => {
  const [late, soon] = [meeting('late', NOW + 12 * MINUTE), meeting('soon', NOW + 5 * MINUTE)];
  const items = [ordinary('o'), late, soon, approval('a')];
  assert.equal(idOf(nextVisit(items, quiet())), 'a');
  assert.equal(idOf(nextVisit(items.slice(0, 3), quiet())), 'notice:soon');
  assert.equal(idOf(nextVisit(items.slice(0, 2), quiet())), 'notice:late');
  const changes = item('engine:approval:x', 'automation', { data: { approvalId: 'x' }, link: { view: 'automations', target: { kind: 'automation', automationId: 'a9' } } });
  assert.ok(nextVisit([ordinary('o'), changes], quiet())?.urgent, 'what an automation would change waits for a yes too');
});

test('"Not now" holds for the local day, on that subject only, over a restart too', () => {
  const [one, two] = [ordinary('one'), ordinary('two')];
  const said = (from: VisitLog, now: number) => saidHere(visitBegan(from, one, now), one.id);
  let log: VisitLog = said(NO_VISITS, NOW);
  log = notNow(log, one, NOW);
  const later = NOW + 20 * MINUTE;
  const at = (now: number, from = log) => quiet({ now, ...remembered(from, now) });
  assert.equal(nextVisit([one], at(later)), null);
  assert.equal(idOf(nextVisit([one, two], at(later))), 'notice:two');
  // It holds for what is urgent.
  const asked = notNow(NO_VISITS, approval('a'), NOW);
  assert.equal(nextVisit([approval('a')], at(later, asked)), null);
  assert.equal(idOf(nextVisit([approval('a'), approval('b')], at(later, asked))), 'b');
  const restarted = readVisitLog(writeVisitLog(log));
  assert.equal(restarted.lastVisitAt, NOW);
  assert.equal(nextVisit([one], at(later, restarted)), null);
  const [night, morning] = [new Date(2026, 11, 14, 23, 59).getTime(), new Date(2026, 11, 15, 0, 1).getTime()];
  assert.equal(nextVisit([one], at(night)), null);
  assert.equal(idOf(nextVisit([one], at(morning))), 'notice:one');
  // Said again the next day and left alone: that was all.
  assert.equal(nextVisit([one], at(morning + 60 * MINUTE, said(log, morning))), null);
  // Another day's "Not now" does not bring the first back into force, nor keep it.
  assert.deepEqual([...remembered(notNow(log, two, morning), morning).sentHome], ['notice:two']);
});

test('a stored log that cannot be read is nothing remembered', () => {
  for (const text of [null, '', '{', '3', 'null', '[]', '{"lastVisitAt":"x","day":4,"sentHome":"n"}']) {
    const log = readVisitLog(text);
    assert.deepEqual([log.lastVisitAt, log.visited.size, remembered(log, NOW).sentHome.size], [null, 0, 0], String(text));
  }
});

test('what is said once is not said again by itself', () => {
  const o = ordinary('o');
  const log = saidHere(visitBegan(NO_VISITS, o, NOW - 60 * MINUTE), o.id);
  assert.equal(nextVisit([o], quiet(remembered(log, NOW))), null);
  assert.equal(idOf(nextVisit([o, ordinary('p')], quiet(remembered(log, NOW)))), 'notice:p');
});

test('turned back on its way it has said nothing: it comes once more, and not a third time', () => {
  const [o, a] = [ordinary('o'), approval('a')];
  const at = (log: VisitLog, now: number) => quiet({ now, ...remembered(log, now) });
  let log = visitBegan(NO_VISITS, o, NOW);
  assert.equal(nextVisit([o], at(log, NOW + MINUTE)), null, 'it rests first');
  assert.equal(idOf(nextVisit([o], at(log, NOW + VISIT_GAP_MS))), 'notice:o');
  log = visitBegan(log, o, NOW + VISIT_GAP_MS);
  assert.equal(nextVisit([o], at(log, NOW + 5 * VISIT_GAP_MS)), null);
  // An approval does not wait for the rest.
  log = visitBegan(NO_VISITS, a, NOW);
  assert.equal(idOf(nextVisit([a], at(log, NOW + 1))), 'a');
  assert.equal(nextVisit([a], at(visitBegan(log, a, NOW + 1), NOW + 2)), null);
});

test('the first bubble is the one that was seen, also after a restart', () => {
  const begun = visitBegan(NO_VISITS, ordinary('o'), NOW);
  assert.equal(begun.met, false);
  assert.equal(readVisitLog(writeVisitLog(begun)).met, false);
  assert.equal(readVisitLog(writeVisitLog(nowMet(begun))).met, true);
});

test('what waited before the app started is not gone through one by one', () => {
  const old = { createdAt: iso(STARTED - MINUTE) };
  const waiting = [ordinary('1', old), ordinary('2', old), meeting('far', NOW + 120 * MINUTE, old)];
  assert.equal(nextVisit(waiting, quiet()), null);
  assert.equal(nextVisit([ordinary('undated', { createdAt: '' })], quiet()), null);
  assert.equal(idOf(nextVisit([...waiting, ordinary('new')], quiet())), 'notice:new');
  // But a meeting about to start is said, and a step an answer waits with.
  assert.equal(idOf(nextVisit([...waiting, meeting('m', NOW + 10 * MINUTE, old)], quiet())), 'notice:m');
  assert.equal(idOf(nextVisit([...waiting, approval('a', old)], quiet())), 'a');
  assert.equal(nextVisit([item('engine:approval:x', 'automation', { data: { approvalId: 'x' }, ...old })], quiet()), null, 'days old, perhaps');
});

test('what was answered elsewhere, is over, or is no notice yields no visit', () => {
  assert.equal(nextVisit([], quiet()), null);
  assert.equal(nextVisit([approval('a', { status: 'done' })], quiet()), null);
  assert.equal(nextVisit([meeting('m', NOW)], quiet()), null, 'it has begun');
  assert.equal(nextVisit([notice('x', { kind: 'later_kind' })], quiet()), null);
  for (const kind of ['memory', 'reminder', 'indexing', 'connector', 'model', 'review', 'whats_new', 'install'] as const) {
    assert.equal(nextVisit([item(kind, kind)], quiet()), null, kind);
  }
});

test('a visit under way ends when its item is answered or its meeting begins', () => {
  const items = [approval('a'), meeting('m', NOW + 5 * MINUTE)];
  const [asks, soon] = [nextVisit(items, quiet())!, nextVisit(items.slice(1), quiet())!];
  assert.ok(stillStands(asks, items, NOW) && stillStands(soon, items, NOW));
  assert.equal(stillStands(asks, items.slice(1), NOW), false);
  assert.equal(stillStands(asks, [approval('a', { status: 'done' })], NOW), false);
  assert.equal(stillStands(soon, items, NOW + 5 * MINUTE), false);
});

test('the line is the notice’s own two, or what the approval asks', () => {
  assert.equal(nextVisit([ordinary('o')], quiet())?.line, 'Turn off Digest? · 5 results not opened');
  assert.equal(nextVisit([approval('a')], quiet())?.line, 'Send the draft?');
  const day = notice('b', { kind: 'morning_brief', meetings: 0, due: 0, overdue: 0, mail: 0, suggestions: 0 });
  assert.equal(nextVisit([day], quiet())?.line, 'Your day');
});

test('what a yes is said to is shown before it: the automation whole, and what the Inbox says of an approval', () => {
  const facts = { kind: 'suggested_automation', name: 'Papers', instruction: 'any new papers on HNSW?', schedule: { kind: 'weekdays', at: '09:00' }, workspace: 'Thesis', days: 3 };
  const suggested = notice('n', facts);
  const more = (runsOn: string) => nextVisit([{ ...suggested, data: { ...suggested.data, runsOn } }], quiet())?.more;
  assert.match(more('laptop') ?? '', /^any new papers on HNSW\?\nWeekdays at .+ · Thesis · On this computer$/);
  assert.match(more('no_model') ?? '', / · Needs a model on this computer$/);
  assert.match(more('anywhere') ?? '', / · Thesis$/);
  const unreviewed = 'Files changed without your review are listed in the conversation; approving here runs it but does not mark them reviewed.';
  assert.equal(nextVisit([approval('a', { detail: unreviewed })], quiet())?.more, unreviewed);
  const day = notice('b', { kind: 'morning_brief', meetings: 1, due: 0, overdue: 0, mail: 0, suggestions: 0, line: { id: 'tea', text: 'Tea first.' } });
  assert.equal(nextVisit([day], quiet())?.more, 'Tea first.');
  assert.equal(nextVisit([ordinary('o')], quiet())?.more, null);
});

test('each kind of evidence has its place on its page', () => {
  const AT = iso(new Date(2026, 11, 14, 10, 30).getTime());
  const facts = { kind: 'suggested_automation', name: 'n', instruction: 'i', schedule: { kind: 'weekdays', at: '09:00' }, days: 3 };
  const of = (rests: unknown, view: ViewTab) => nextVisit([notice('n', facts, [rests])], quiet({ view }))?.anchor;
  assert.deepEqual(of(evidence('task', 't1'), 'tasks'), { kind: 'item', keys: ['task:t1', 'view:tasks'], view: 'tasks' });
  assert.deepEqual(of(evidence('event', 'e1', null, AT), 'tasks'), { kind: 'item', keys: ['event:e1', 'day:2026-12-14', 'view:tasks'], view: 'tasks' });
  assert.deepEqual(of(evidence('event', 'e1', 'work', AT), 'tasks'), { kind: 'item', keys: ['event:work:e1', 'day:2026-12-14', 'view:tasks'], view: 'tasks' });
  assert.deepEqual(of(evidence('file', 'C:\\Papers\\A.pdf'), 'library'), { kind: 'item', keys: ['file:c:/papers/a.pdf', 'folder:c:/papers', 'folder:c:', 'view:library'], view: 'library' });
  assert.deepEqual(of(evidence('run', 'r1', 'a1'), 'automations'), { kind: 'item', keys: ['automation:a1', 'view:automations'], view: 'automations' });
  assert.deepEqual(of(evidence('chat', 'm1', 'c1'), 'tasks'), { kind: 'item', keys: ['view:ask'], view: 'ask' });
  // Nothing in the app shows a mail, or a message whose conversation is not known.
  assert.deepEqual(of(evidence('mail', '1.7.INBOX'), 'tasks'), { kind: 'home' });
  assert.deepEqual(of(evidence('chat', 'm1'), 'tasks'), { kind: 'home' });
});

test('on another page it stands at the page’s entry, with what opens it', () => {
  const visit = nextVisit([ordinary('o')], quiet({ view: 'library' }));
  assert.deepEqual(visit?.anchor, { kind: 'item', keys: ['view:automations'], view: 'automations' });
  assert.deepEqual(visit?.link, { view: 'automations', target: { kind: 'automation', automationId: 'a1', runId: null } });
  assert.deepEqual(nextVisit([approval('a')], quiet())?.anchor, { kind: 'item', keys: ['view:ask'], view: 'ask' });
  // What the notice rests on is on this page: it goes there, and "Show me" still opens the meeting.
  const prep = nextVisit([meeting('m', NOW + 10 * MINUTE)], quiet({ view: 'library' }));
  assert.deepEqual(prep?.anchor, {
    kind: 'item', view: 'tasks', keys: ['file:c:/papers/hnsw/notes.pdf', 'folder:c:/papers/hnsw', 'folder:c:/papers', 'folder:c:', 'view:tasks'],
  });
  assert.equal(prep?.link?.view, 'tasks');
});

test('the brief is about today, not about the first thing in it', () => {
  const day = notice('b', { kind: 'morning_brief', meetings: 1, due: 1, overdue: 0, mail: 0, suggestions: 0 }, [evidence('event', 'e1'), evidence('task', 't1')], { link: { view: 'tasks', target: null } });
  assert.deepEqual(nextVisit([day], quiet())?.anchor, { kind: 'item', keys: ['day:2026-12-14', 'view:tasks'], view: 'tasks' });
  assert.deepEqual(nextVisit([day], quiet({ view: 'library' }))?.anchor, { kind: 'item', keys: ['view:tasks'], view: 'tasks' });
});

test('a path is the same mark however it is spelled, and its folders are the nearest first', () => {
  assert.equal(fileMark('C:\\Papers\\A.pdf'), fileMark('c:/papers/a.pdf'));
  assert.equal(folderMark('C:\\Papers\\'), 'folder:c:/papers');
  assert.deepEqual(folderMarksOf('/home/me/A.pdf'), ['folder:/home/me', 'folder:/home']);
  assert.ok(folderMarksOf('\\\\nas\\share\\x\\a.pdf').includes(folderMark('\\\\nas\\share\\x')));
  assert.equal(eventMark('e'), 'event:e');
});

test('the pages draw the marks a visit looks for', () => {
  const read = (path: string) => readFileSync(new URL(`../src/${path}`, import.meta.url), 'utf8');
  const drawn: [string, RegExp][] = [
    ['components/shell/Sidebar.tsx', /data-agent-item=\{agentItemKey\('view', view\)\}/],
    ['features/tasks/TasksCalendar.tsx', /data-day=\{day\.key\}\s+data-agent-item=\{agentItemKey\('day', day\.key\)\}/],
    ['features/tasks/TasksCalendar.tsx', /data-agent-item=\{agentItemKey\('event', ev\.id\)\}/],
    ['features/tasks/TasksCalendar.tsx', /data-agent-item=\{agentItemKey\('task', task\.id\)\}/],
    ['features/tasks/LinkedCalendarEvents.tsx', /data-agent-item=\{eventMark\(event\.id, event\.calendarId\)\}/],
    ['features/tasks/TaskBoard.tsx', /data-agent-item=\{agentItemKey\('task', task\.id\)\}/],
    ['features/issues/IssueList.tsx', /data-agent-item=\{agentItemKey\('task', issue\.id\)\}/],
    ['features/issues/IssueBoard.tsx', /data-agent-item=\{agentItemKey\('task', issue\.id\)\}/],
    ['features/automations/AutomationRow.tsx', /data-agent-item=\{agentItemKey\('automation', a\.id\)\}/],
    ['features/library/LibraryView.tsx', /<li key=\{source\.id\} data-agent-item=\{folderMark\(source\.path\)\}[^>]*>\s*<FolderCard/],
    ['features/library/FileBrowser.tsx', /data-agent-item=\{entry\.kind === 'dir' \? folderMark\(folderPath!\) : fileMark\(entry\.path\)\}/],
  ];
  for (const [file, mark] of drawn) assert.match(read(file), mark, file);
});

test('waiting to be called, it knows what it would say, the first first, and goes nowhere', () => {
  const at = quiet({ arrival: 'wait', lastVisitAt: NOW - MINUTE });
  const items = [ordinary('o'), meeting('m', NOW + 5 * MINUTE), approval('a'), ordinary('seen')];
  assert.equal(nextVisit(items, at), null);
  assert.deepEqual(toSay(items, { ...at, visited: new Set(['notice:seen']) }).map(visit => visit.item.id), ['a', 'notice:m', 'notice:o']);
});

test('the next moment to look again: the rest ends, a meeting comes near, the day is over; else none', () => {
  assert.equal(nextChange([], quiet()), null);
  // It could go now: nothing to wait for.
  assert.equal(nextChange([ordinary('o')], quiet()), null);
  const last = NOW - 5 * MINUTE;
  assert.equal(nextChange([ordinary('o')], quiet({ lastVisitAt: last })), last + VISIT_GAP_MS);
  assert.equal(nextChange([meeting('m', NOW + 40 * MINUTE)], quiet({ lastVisitAt: NOW - MINUTE, prepMinutes: 30 })), NOW + 10 * MINUTE);
  const sent = quiet({ sentHome: new Set(['notice:o']) });
  assert.equal(nextChange([ordinary('o')], sent), new Date(2026, 11, 15).getTime());
  assert.equal(nextChange([ordinary('o')], quiet({ visited: new Set(['notice:o']), lastVisitAt: last })), null);
  // It is always later than now, so a timer set for it never spins.
  for (const minutes of [0, 5, 15, 16, 60]) {
    const next = nextChange([meeting('m', NOW + minutes * MINUTE)], quiet({ lastVisitAt: last }));
    assert.ok(next === null || next > NOW);
  }
});

test('on another page the same thing stands where that page has it', () => {
  const soon = meeting('m', NOW + 5 * MINUTE);
  const made = nextVisit([soon], quiet({ view: 'tasks' }))!;
  const there = nextVisit([soon], quiet({ view: 'library' }))!;
  assert.notDeepEqual(made.anchor, there.anchor);
  assert.deepEqual(seenFrom(made, { view: 'library', now: NOW }), there);
});

test('the folder is asked for once, and that counts as a visit', () => {
  const sought = folderSought(NO_VISITS, NOW);
  assert.deepEqual([sought.folderAsked, sought.lastVisitAt], [false, NOW], 'turned back on its way, it has not asked');
  const asked = folderAsked(NO_VISITS, NOW);
  assert.deepEqual([NO_VISITS.folderAsked, asked.folderAsked, asked.lastVisitAt], [false, true, NOW]);
  assert.equal(readVisitLog(writeVisitLog(asked)).folderAsked, true);
  assert.equal(readVisitLog('{"lastVisitAt":1}').folderAsked, false);
});
