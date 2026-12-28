/**
 * Notices: what Shodh says by itself (Rust `notices/`), read from the Inbox item that
 * carries one and put into words. The facts are typed; every word here is the UI's, but
 * for titles and names, which are shown as they are.
 *
 * Pure (no React, no Tauri), so Node runs its tests (`app/tests/notices.test.ts`).
 */
import { pluralCategory } from '../../i18n/format.ts';
import { tr } from '../../i18n/tr.ts';
import { formOf, readTrigger } from '../automations/model.ts';
import type { EventTrigger, FormPrefill, Schedule } from '../automations/model.ts';
import { momentWords, scheduleWords } from '../automations/timeline.ts';

export type NoticeFacts =
  | { kind: 'morning_brief'; meetings: number; due: number; overdue: number; mail: number; suggestions: number; /** The line under the counts (Rust `personality/`), as it was said. */ line: string | null }
  | { kind: 'meeting_prep'; title: string; startsAt: string; documents: number; mail: number }
  | { kind: 'clash'; title: string; startsAt: string; with: 'task' | 'meeting'; other: string }
  /** `from` is read from the mailbox while Shodh runs, never kept; null before it was. */
  | { kind: 'mail_waiting'; since: string; from: string | null }
  | { kind: 'suggested_automation'; name: string; instruction: string; schedule: Schedule | null; trigger: EventTrigger | null; source: string | null; workspaceId: string | null; workspace: string | null; days: number }
  | { kind: 'unread_automation'; automationId: string; name: string; results: number };

export type EvidenceKind = 'task' | 'event' | 'file' | 'chat' | 'mail' | 'run';

export interface Evidence {
  kind: EvidenceKind;
  id: string;
  /** The conversation of a chat message, the automation of a result, the linked calendar of an event. */
  parent: string | null;
  label: string;
  at: string | null;
}

/** Where a suggested automation would run (`notices/mod.rs::RunsOn`). */
export type RunsOn = 'laptop' | 'no_model' | 'anywhere';

export interface Notice {
  id: string;
  facts: NoticeFacts;
  evidence: Evidence[];
  /** Said of a suggested automation only. */
  runsOn: RunsOn | null;
}

const RUNS_ON: readonly RunsOn[] = ['laptop', 'no_model', 'anywhere'];
const EVIDENCE_KINDS: readonly EvidenceKind[] = ['task', 'event', 'file', 'chat', 'mail', 'run'];

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

const text = (value: unknown): string | null => (typeof value === 'string' && value.trim() !== '' ? value : null);
const count = (value: unknown): number => (typeof value === 'number' && Number.isInteger(value) && value > 0 ? value : 0);

function parseFacts(value: unknown): NoticeFacts | null {
  if (!isRecord(value)) return null;
  switch (value.kind) {
    case 'morning_brief':
      return { kind: 'morning_brief', meetings: count(value.meetings), due: count(value.due), overdue: count(value.overdue), mail: count(value.mail), suggestions: count(value.suggestions), line: isRecord(value.line) ? text(value.line.text) : null };
    case 'meeting_prep': {
      const [title, startsAt] = [text(value.title), text(value.startsAt)];
      return title && startsAt ? { kind: 'meeting_prep', title, startsAt, documents: count(value.documents), mail: count(value.mail) } : null;
    }
    case 'clash': {
      const [title, startsAt, other] = [text(value.title), text(value.startsAt), text(value.other)];
      return title && startsAt && other ? { kind: 'clash', title, startsAt, with: value.with === 'task' ? 'task' : 'meeting', other } : null;
    }
    case 'mail_waiting': {
      const since = text(value.since);
      return since ? { kind: 'mail_waiting', since, from: null } : null;
    }
    case 'suggested_automation': {
      const [name, instruction] = [text(value.name), text(value.instruction)];
      const schedule = isRecord(value.schedule) && typeof value.schedule.kind === 'string' ? (value.schedule as unknown as Schedule) : null;
      const trigger = readTrigger(value.trigger);
      // Without its time or its event the card could not say when it would run.
      if (!name || !instruction || (!schedule && !trigger)) return null;
      return { kind: 'suggested_automation', name, instruction, schedule, trigger, source: text(value.source), workspaceId: text(value.workspaceId), workspace: text(value.workspace), days: count(value.days) };
    }
    case 'unread_automation': {
      const [automationId, name] = [text(value.automationId), text(value.name)];
      return automationId && name ? { kind: 'unread_automation', automationId, name, results: count(value.results) } : null;
    }
    default:
      return null;
  }
}

function parseEvidence(value: unknown): Evidence | null {
  if (!isRecord(value)) return null;
  const id = text(value.id);
  const kind = EVIDENCE_KINDS.find(k => k === value.kind);
  if (!id || !kind) return null;
  return { kind, id, parent: text(value.parent), label: text(value.label) ?? '', at: text(value.at) };
}

/** The notice an Inbox item carries, or null when this build cannot show it. */
export function noticeOf(item: { kind: string; data: Record<string, unknown> }): Notice | null {
  if (item.kind !== 'notice' || !isRecord(item.data.notice)) return null;
  const { id, facts, evidence } = item.data.notice;
  const [readId, read] = [text(id), parseFacts(facts)];
  if (!readId || !read) return null;
  const runsOn = RUNS_ON.find(r => r === item.data.runsOn) ?? null;
  const rests = Array.isArray(evidence) ? evidence.map(parseEvidence).filter((e): e is Evidence => e !== null) : [];
  if (read.kind === 'mail_waiting' && isRecord(item.data.mail)) {
    const { from, subject } = item.data.mail;
    return { id: readId, facts: { ...read, from: text(from) }, runsOn, evidence: rests.map(e => ({ ...e, label: text(subject) ?? '' })) };
  }
  return { id: readId, facts: read, runsOn, evidence: rests };
}

function moment(iso: string, now: number): string {
  const at = Date.parse(iso);
  return Number.isNaN(at) ? '' : momentWords(at, now);
}

const one = (n: number) => pluralCategory(n) === 'one';
const line = (parts: (string | null)[]) => parts.filter(Boolean).join(' · ');
const documents = (n: number) => (n === 0 ? null : one(n) ? tr('shell.notices.document', { count: n }) : tr('shell.notices.documents', { count: n }));
const emails = (n: number) => (n === 0 ? null : one(n) ? tr('shell.notices.email', { count: n }) : tr('shell.notices.emails', { count: n }));

/** The card's two lines. */
export function noticeWords(facts: NoticeFacts, now: number): { title: string; detail: string } {
  switch (facts.kind) {
    case 'morning_brief':
      return {
        title: tr('shell.notices.yourDay'),
        detail: line([
          facts.meetings === 0 ? null : one(facts.meetings) ? tr('shell.notices.meeting', { count: facts.meetings }) : tr('shell.notices.meetings', { count: facts.meetings }),
          facts.due === 0 ? null : tr('shell.notices.due', { count: facts.due }),
          facts.overdue === 0 ? null : tr('shell.notices.overdue', { count: facts.overdue }),
          emails(facts.mail),
          facts.suggestions === 0 ? null : one(facts.suggestions) ? tr('shell.notices.suggestion', { count: facts.suggestions }) : tr('shell.notices.suggestions', { count: facts.suggestions }),
        ]),
      };
    case 'meeting_prep':
      return { title: tr('shell.notices.forMeeting', { title: facts.title }), detail: line([moment(facts.startsAt, now), documents(facts.documents), emails(facts.mail)]) };
    case 'clash':
      return { title: tr('shell.notices.atOnce'), detail: line([moment(facts.startsAt, now), facts.title, facts.other]) };
    case 'mail_waiting':
      return { title: tr('shell.notices.emailWaiting'), detail: line([facts.from, tr('shell.notices.since', { time: moment(facts.since, now) })]) };
    case 'suggested_automation':
      return { title: tr('shell.notices.makeAutomation'), detail: tr('shell.notices.daysAsked', { count: facts.days }) };
    case 'unread_automation':
      return { title: tr('shell.notices.turnOff', { name: facts.name }), detail: tr('shell.notices.notOpened', { count: facts.results }) };
  }
}

/** What a brief says under its counts, in words of its own. */
export function lineUnder(facts: NoticeFacts): string | null {
  return facts.kind === 'morning_brief' ? facts.line : null;
}

type Suggested = Extract<NoticeFacts, { kind: 'suggested_automation' }>;

/** When a suggested automation would run, and in which workspace. */
export function whenWords(facts: Suggested, now: number): string {
  const when = facts.schedule ? scheduleWords(facts.schedule, now) : tr('shell.notices.sourceArrives', { source: facts.source ?? '' });
  return line([when, facts.workspace]);
}

/** The editor's form filled with the suggestion `id`: saving it is the Yes. */
export function suggestionForm(id: string, facts: Suggested): FormPrefill {
  return {
    name: facts.name,
    instruction: facts.instruction,
    when: formOf(facts.schedule, facts.trigger),
    workspaceId: facts.workspaceId,
    answerOnly: false,
    note: null,
    noticeId: id,
  };
}

/** What a piece of evidence is called: its title, and when it was where that is the point. */
export function evidenceWords(evidence: Evidence, now: number): string {
  const when = evidence.at ? moment(evidence.at, now) : '';
  const dated = evidence.kind === 'chat' || evidence.kind === 'run' || !evidence.label;
  return line([evidence.label, dated ? when : null]) || evidence.id;
}

/** Where a piece of evidence opens, as an Inbox link; null when nothing in the app shows it. */
export function evidenceLink(evidence: Evidence): { view: string; target: unknown } | null {
  switch (evidence.kind) {
    case 'chat':
      return evidence.parent ? { view: 'ask', target: { kind: 'conversation', conversationId: evidence.parent } } : null;
    case 'file':
      return { view: 'library', target: { kind: 'document', path: evidence.id } };
    case 'task':
      return { view: 'tasks', target: { kind: 'issues', taskId: evidence.id } };
    case 'event':
      return { view: 'tasks', target: { kind: 'calendar', eventId: evidence.parent ? null : evidence.id, date: evidence.at ? localDay(evidence.at) : null } };
    case 'run':
      return evidence.parent ? { view: 'automations', target: { kind: 'automation', automationId: evidence.parent, runId: evidence.id } } : null;
    case 'mail':
      return null;
  }
}

/** The local day of `iso`, as targets write one: 2026-12-26. */
function localDay(iso: string): string | null {
  const at = new Date(iso);
  if (Number.isNaN(at.getTime())) return null;
  const two = (n: number) => String(n).padStart(2, '0');
  return `${at.getFullYear()}-${two(at.getMonth() + 1)}-${two(at.getDate())}`;
}

// ── Settings ───────────────────────────────────────────────────────

/** `app_settings.rs::NoticePrefs`. */
export interface NoticePrefs {
  brief: boolean;
  /** Local time, HH:MM. */
  briefAt: string;
  prep: boolean;
  prepMinutes: number;
  clashes: boolean;
  mail: boolean;
  suggestions: boolean;
  unread: boolean;
  /** Suggested automations may use a model off this computer. */
  cloudModel: boolean;
  /** How Shodh comes when it has something to say. */
  arrival: Arrival;
}

/** `app_settings.rs::Arrival`: it walks to the item, is there at once, or waits to be called. */
export type Arrival = 'walk' | 'appear' | 'wait';
export const ARRIVALS: readonly Arrival[] = ['walk', 'appear', 'wait'];

/** A choice this build does not know, or none, reads as the default. */
export function parseArrival(value: unknown): Arrival {
  return ARRIVALS.find(a => a === value) ?? 'walk';
}

/** `notices/commands.rs::NoticeSettings`. */
export interface NoticeSettings {
  prefs: NoticePrefs;
  /** Suggestions the user turned down. */
  refused: number;
}

/** The choices for how long before a meeting, in minutes. */
export const PREP_CHOICES: readonly number[] = [5, 10, 15, 30, 60];

/** Those, with the saved one when it is another. */
export function prepChoices(saved: number): number[] {
  return PREP_CHOICES.includes(saved) ? [...PREP_CHOICES] : [...PREP_CHOICES, saved].sort((a, b) => a - b);
}

/** The command's answer, or null when it is not one. */
export function parseNoticeSettings(value: unknown): NoticeSettings | null {
  if (!isRecord(value) || !isRecord(value.prefs)) return null;
  const { brief, briefAt, prep, prepMinutes, clashes, mail, suggestions, unread, cloudModel } = value.prefs;
  const switches = [brief, prep, clashes, mail, suggestions, unread, cloudModel];
  if (!switches.every(on => typeof on === 'boolean') || typeof briefAt !== 'string' || typeof prepMinutes !== 'number') return null;
  const prefs = { ...value.prefs, arrival: parseArrival(value.prefs.arrival) };
  return { prefs: prefs as unknown as NoticePrefs, refused: count(value.refused) };
}
