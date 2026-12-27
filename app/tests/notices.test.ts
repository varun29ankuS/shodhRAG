/** Notices: read from an Inbox item, put into words, and their settings. */
import assert from 'node:assert/strict';
import test from 'node:test';
import { ARRIVALS, evidenceLink, evidenceWords, lineUnder, noticeOf, noticeWords, parseNoticeSettings, prepChoices, suggestionForm, whenWords } from '../src/features/notices/model.ts';
import type { Evidence, NoticeFacts } from '../src/features/notices/model.ts';
import { parseTarget } from '../src/features/agent/navigation.ts';
import { formOf } from '../src/features/automations/model.ts';
import { momentWords } from '../src/features/automations/timeline.ts';

const NOW = new Date(2026, 11, 14, 9, 0).getTime();
const AT = new Date(2026, 11, 14, 10, 30).toISOString();

const itemOf = (facts: unknown, evidence: unknown = []) => ({ kind: 'notice', data: { notice: { id: 'n1', facts, evidence } } });
const said = (facts: unknown) => {
  const notice = noticeOf(itemOf(facts));
  assert.ok(notice, JSON.stringify(facts));
  return noticeWords(notice.facts, NOW);
};

test('each kind has its words, and a count of none is left out', () => {
  assert.deepEqual(said({ kind: 'morning_brief', meetings: 1, due: 2, overdue: 0, mail: 3, suggestions: 1 }), {
    title: 'Your day',
    detail: '1 meeting · 2 due · 3 emails · 1 suggestion',
  });
  assert.deepEqual(said({ kind: 'meeting_prep', title: 'Viva', startsAt: AT, documents: 2, mail: 1 }), {
    title: 'For Viva',
    detail: `${momentWords(Date.parse(AT), NOW)} · 2 documents · 1 email`,
  });
  assert.deepEqual(said({ kind: 'clash', title: 'Viva', startsAt: AT, with: 'meeting', other: 'Stand-up' }), {
    title: 'Two things at once',
    detail: `${momentWords(Date.parse(AT), NOW)} · Viva · Stand-up`,
  });
  assert.equal(said({ kind: 'mail_waiting', since: AT }).title, 'Email waiting');
  assert.deepEqual(said({ kind: 'unread_automation', automationId: 'a', name: 'Digest', results: 5 }), {
    title: 'Turn off Digest?',
    detail: '5 results not opened',
  });
});

test('a brief keeps its line apart from its counts, and reads without one', () => {
  const counts = { kind: 'morning_brief', meetings: 1, due: 2, overdue: 0, mail: 0, suggestions: 0 };
  const under = (line: unknown) => {
    const notice = noticeOf(itemOf({ ...counts, line }));
    assert.ok(notice);
    assert.equal(noticeWords(notice.facts, NOW).detail, '1 meeting · 2 due', 'the counts never change');
    return lineUnder(notice.facts);
  };
  assert.equal(under({ id: 'day-tea', text: 'Tea first.' }), 'Tea first.');
  // An older brief, or a line this build cannot read: the brief stays.
  for (const line of [undefined, null, 'Tea first.', { id: 'day-tea' }, { text: '  ' }]) assert.equal(under(line), null);
  const other = noticeOf(itemOf({ kind: 'mail_waiting', since: AT, line: { id: 'x', text: 'No.' } }));
  assert.ok(other);
  assert.equal(lineUnder(other.facts), null, 'only a brief has one');
});

test('a suggestion says what it would do and when, or is not shown as one', () => {
  const facts = {
    kind: 'suggested_automation', name: 'New papers', instruction: 'any new papers on HNSW?',
    schedule: { kind: 'weekdays', at: '09:00' }, trigger: null, source: null, days: 3,
  };
  const notice = noticeOf(itemOf(facts));
  assert.ok(notice && notice.facts.kind === 'suggested_automation');
  assert.equal(notice.facts.instruction, 'any new papers on HNSW?');
  assert.equal(noticeWords(notice.facts, NOW).detail, 'Asked on 3 days');
  assert.match(whenWords(notice.facts, NOW), /^Weekdays at /);
  assert.equal(whenWords({ ...notice.facts, workspace: 'Thesis' }, NOW), `${whenWords(notice.facts, NOW)} · Thesis`);
  assert.deepEqual(suggestionForm('n1', { ...notice.facts, workspaceId: 'w1' }), {
    name: 'New papers', instruction: 'any new papers on HNSW?', when: formOf({ kind: 'weekdays', at: '09:00' }, null),
    workspaceId: 'w1', answerOnly: false, note: null, noticeId: 'n1',
  });
  assert.equal(noticeOf(itemOf({ ...facts, schedule: null })), null, 'no time and no event');
  const onEvent = noticeOf(itemOf({ ...facts, schedule: null, trigger: { kind: 'files_added', sourceId: 's' }, source: 'Papers' }));
  assert.ok(onEvent && onEvent.facts.kind === 'suggested_automation');
  assert.equal(whenWords(onEvent.facts, NOW), 'When Papers has something new');
});

test('what this build cannot read is not a notice', () => {
  assert.equal(noticeOf({ kind: 'review', data: { notice: { id: 'n1' } } }), null);
  assert.equal(noticeOf(itemOf({ kind: 'later_kind' })), null);
  assert.equal(noticeOf(itemOf(null)), null);
  const kept = noticeOf(itemOf({ kind: 'mail_waiting', since: AT }, [{ kind: 'mail', id: 'm1' }, { kind: 'other', id: 'x' }, null]));
  assert.deepEqual(kept?.evidence, [{ kind: 'mail', id: 'm1', parent: null, label: '', at: null }]);
});

test('a waiting mail shows who wrote and the subject when they are known', () => {
  const item = itemOf({ kind: 'mail_waiting', since: AT }, [{ kind: 'mail', id: '1.7.INBOX', label: '', at: AT }]);
  const since = `Since ${momentWords(Date.parse(AT), NOW)}`;
  const before = noticeOf(item);
  assert.ok(before);
  assert.equal(noticeWords(before.facts, NOW).detail, since, 'not looked at since the start');
  const known = noticeOf({ ...item, data: { ...item.data, mail: { from: 'Asha Rao', subject: 'Draft' } } });
  assert.ok(known);
  assert.equal(noticeWords(known.facts, NOW).detail, `Asha Rao · ${since}`);
  assert.equal(evidenceWords(known.evidence[0], NOW), 'Draft');
});

test('evidence opens where it is, by a target the app knows', () => {
  const of = (kind: Evidence['kind'], parent: string | null = null): Evidence => ({ kind, id: 'x', parent, label: 'L', at: AT });
  for (const evidence of [of('task'), of('event'), of('file'), of('chat', 'c1'), of('run', 'a1')]) {
    const link = evidenceLink(evidence);
    assert.ok(link && parseTarget(link.target), evidence.kind);
  }
  assert.deepEqual(parseTarget(evidenceLink(of('event'))?.target), { kind: 'calendar', date: '2026-12-14', taskId: null, eventId: 'x', highlightOnly: false });
  assert.deepEqual(parseTarget(evidenceLink(of('event', 'work'))?.target), { kind: 'calendar', date: '2026-12-14', taskId: null, eventId: null, highlightOnly: false }, 'a linked event: its day');
  assert.equal(evidenceLink(of('mail')), null);
  assert.equal(evidenceLink(of('chat')), null, 'a message without its conversation');
  assert.equal(evidenceWords(of('file'), NOW), 'L');
  assert.equal(evidenceWords(of('chat', 'c1'), NOW), `L · ${momentWords(Date.parse(AT), NOW)}`);
});

test('the settings are read whole, and an unusual time before a meeting stays a choice', () => {
  const prefs = { brief: true, briefAt: '08:30', prep: true, prepMinutes: 15, clashes: true, mail: true, suggestions: true, unread: true, cloudModel: false, arrival: 'appear' };
  assert.deepEqual(parseNoticeSettings({ prefs, refused: 2 }), { prefs, refused: 2 });
  assert.equal(parseNoticeSettings({ prefs: { ...prefs, brief: 'yes' }, refused: 0 }), null);
  assert.equal(parseNoticeSettings(null), null);
  assert.deepEqual(prepChoices(15), [5, 10, 15, 30, 60]);
  assert.deepEqual(prepChoices(20), [5, 10, 15, 20, 30, 60]);
});

test('how Shodh comes is walking unless another known way was chosen', () => {
  const prefs = { brief: true, briefAt: '08:30', prep: true, prepMinutes: 15, clashes: true, mail: true, suggestions: true, unread: true, cloudModel: false };
  for (const arrival of ARRIVALS) assert.equal(parseNoticeSettings({ prefs: { ...prefs, arrival }, refused: 0 })?.prefs.arrival, arrival);
  for (const arrival of [undefined, null, 'fly', 3]) {
    // The other settings stay.
    assert.deepEqual(parseNoticeSettings({ prefs: { ...prefs, prep: false, arrival }, refused: 0 })?.prefs, { ...prefs, prep: false, arrival: 'walk' });
  }
});

test('facts of another shape are refused', () => {
  const bad: unknown[] = [
    { kind: 'clash', title: 'a', startsAt: AT } satisfies Partial<NoticeFacts>,
    { kind: 'unread_automation', name: 'x', results: 5 },
    { kind: 'meeting_prep', startsAt: AT },
  ];
  for (const facts of bad) assert.equal(noticeOf(itemOf(facts)), null);
});
