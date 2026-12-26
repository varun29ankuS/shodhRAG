/**
 * Linked calendars: the page's words and rules, and their events in the month grid.
 * Run with Node 22.6+:
 *   node --experimental-strip-types --test app/tests/calendarConnector.test.ts
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  SERVICES,
  calendarPill,
  calendarTileAction,
  needsAddress,
  oldestUpdate,
  reminderLabel,
  serviceGuide,
  updatedText,
  type CalendarStatus,
  type CalendarView,
} from '../src/features/connectors/calendarModel.ts';
import { connectorFocus, parseConnectorTarget } from '../src/features/connectors/navigation.ts';
import { linkedByDay, linkedChipTime, linkedTime, type LinkedEvent } from '../src/features/tasks/linkedEvents.ts';
import { setFormatLocale } from '../src/i18n/format.ts';

setFormatLocale('en-GB');

const view = (over: Partial<CalendarView> = {}): CalendarView => ({
  id: 'a', name: 'Work', colour: 'blue', host: 'calendar.google.com', remindMinutes: null,
  updated: '2026-06-01T10:20:00', problem: null, unread: 0, ...over,
});
const status = (calendars: CalendarView[], localOnly = false): CalendarStatus => ({ localOnly, calendars });

test('the tile says the one thing that matters', () => {
  assert.equal(calendarPill(status([])).label, 'Not linked');
  assert.equal(calendarTileAction(status([])), 'Connect');
  assert.deepEqual([calendarPill(status([view()])).label, calendarPill(status([view(), view()])).team], ['Linked', '2 calendars']);
  const refused = view({ name: 'Home', problem: { kind: 'addressRefused', text: 'x' } });
  const pill = calendarPill(status([view(), refused]));
  assert.deepEqual([pill.label, pill.reason, pill.tone], ['Needs a new address', 'Home', 'warning']);
  assert.equal(calendarPill(status([view({ problem: { kind: 'offline', text: 'x' } })])).label, 'Not updated');
  // Local-only mode is the person's choice, not a problem, whatever failed before.
  assert.deepEqual([calendarPill(status([refused], true)).label, calendarPill(status([refused], true)).tone], ['Paused', 'neutral']);
});

test('only a wrong address asks for a new one', () => {
  assert.ok(needsAddress('addressRefused') && needsAddress('addressMissing'));
  assert.ok(!needsAddress('offline') && !needsAddress('busy') && !needsAddress('damaged'));
});

test('the update shown is the oldest one, with its date when it was another day', () => {
  const now = new Date('2026-06-01T11:00:00').getTime();
  assert.equal(updatedText('2026-06-01T10:20:00', now), 'Updated 10:20');
  assert.match(updatedText('2026-05-31T10:20:00', now), /31 May/);
  assert.equal(updatedText(null, now), 'Not updated yet');
  assert.equal(oldestUpdate([view(), view({ updated: '2026-05-31T08:00:00' })]), '2026-05-31T08:00:00');
  assert.equal(oldestUpdate([view(), view({ updated: null })]), null);
});

test('every service has its steps, and reminders are off first', () => {
  for (const service of SERVICES) assert.ok(serviceGuide(service).steps.length >= 2, service);
  assert.match(serviceGuide('google').steps.join(' '), /Secret address in iCal format/);
  assert.deepEqual([null, 10, 60].map(reminderLabel), ['Off', '10 min before', '1 hour before']);
});

test('the assistant and the Inbox can open the page', () => {
  assert.deepEqual(connectorFocus('calendar'), { connector: 'calendar', tab: null });
  assert.equal(connectorFocus('calendar:people'), null);
  assert.deepEqual(parseConnectorTarget({ connector: 'calendar' }), { connector: 'calendar', tab: null });
});

const event = (over: Partial<LinkedEvent>): LinkedEvent => ({
  id: 'e', calendarId: 'a', calendar: 'Work', colour: 'blue', title: 'T', start: '2026-06-01T09:00', end: '2026-06-01T10:00',
  allDay: false, firstDay: '2026-06-01', lastDay: '2026-06-01', place: '', description: '', link: null, people: [],
  busy: true, tentative: false, repeats: false, zoneUnknown: false, ...over,
});

test('an event is under every day it is on, inside the days shown', () => {
  const trip = event({ id: 'trip', allDay: true, start: '2026-05-30', end: '2026-06-03', firstDay: '2026-05-30', lastDay: '2026-06-03' });
  const early = event({ id: 'early', start: '2026-06-01T08:00', end: '2026-06-01T08:30' });
  const days = linkedByDay([event({}), early, trip], '2026-06-01', '2026-06-02');
  assert.deepEqual([...days.keys()], ['2026-06-01', '2026-06-02']);
  assert.deepEqual(days.get('2026-06-01')?.map(e => e.id), ['trip', 'early', 'e']);
  // The day clocks change is one day, not none or two.
  const spring = event({ allDay: true, start: '2026-03-28', end: '2026-03-31', firstDay: '2026-03-28', lastDay: '2026-03-31' });
  assert.equal(linkedByDay([spring], '2026-03-01', '2026-04-30').size, 4);
});

test('the time reads for the day it is shown on', () => {
  const night = event({ start: '2026-06-01T22:00', end: '2026-06-03T02:00', lastDay: '2026-06-03' });
  assert.deepEqual(['2026-06-01', '2026-06-02', '2026-06-03'].map(day => linkedTime(night, day).replace(' 0', ' ')), ['From 22:00', 'All day', 'Until 2:00']);
  assert.equal(linkedTime(event({}), '2026-06-01').replace(/^0/, ''), '9:00 – 10:00');
  assert.deepEqual([linkedChipTime(night, '2026-06-01'), linkedChipTime(night, '2026-06-02')], ['22:00', '']);
});
