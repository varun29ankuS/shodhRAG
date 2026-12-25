/**
 * The daily review as the strip atop Tasks draws it (proactive PR 8b): what `review_today`
 * answered, the strip's state, and its words. The rule it keeps: nothing moves under the
 * user.
 * - Tasks opens on the last answer known, with or without the strip, and the read made then
 *   only updates it in place. With none known (the session's first opening) the issues wait
 *   for the answer, at most `REVIEW_WAIT_MS`; a later one shows on the next opening.
 * - After that only a click that asks for the review puts the strip on screen. A review that
 *   ends later inserts nothing.
 * - Collapsed, its count follows the newest answer in place, at the same height.
 * - Expanded, its rows are the ones the user opened. A newer review waits behind Show.
 * - The model's help (8c) comes after the rules' rows: its words replace a row's in place;
 *   its order and its own suggestions come when the rows are next drawn from the answer.
 * - A decided row keeps its place while Undo is offered, then leaves, and never while the
 *   pointer or the keyboard is among the rows.
 *
 * Pure (no React, no Tauri) so Node runs its tests (`app/tests/reviewStrip.test.ts`).
 */
import { formatDate, pluralCategory } from '../../i18n/format.ts';
import { tr } from '../../i18n/tr.ts';
import { dayKeyOf } from './model.ts';
import { priorityLabel, statusLabel } from './labels.ts';
import { momentToDate, parseMoment } from '../tasks/dueDate.ts';

// ── What the backend answers ──────────────────────────────────────

export type ReviewRule =
  | 'overdue' | 'due_before_blocker' | 'after_target' | 'unblocked' | 'due_soon' | 'duplicate' | 'repeat_waiting'
  /** The model's own suggestion. */
  | 'model';
export type FindingState = 'open' | 'applied' | 'dismissed' | 'stale';

/** The change Apply makes. */
export interface ReviewFix {
  field: 'due' | 'status' | 'duplicate' | 'priority';
  /** A due date as the task stores it, a stored status or priority, or the older task's id. */
  value: string;
  /** A duplicate's older issue, by key. */
  otherKey: string | null;
}

export interface ReviewFinding {
  id: string;
  rule: ReviewRule;
  state: FindingState;
  subjectKind: 'task';
  subjectId: string;
  key: string | null;
  title: string;
  reason: string;
  /** The model's words, shown in place of the reason. */
  words?: string;
  otherId: string | null;
  /** Null: there is a question to answer, not a change to make. */
  fix: ReviewFix | null;
}

export type HelpState = 'waiting' | 'done' | 'failed' | 'skipped';
export type HelpReason = 'chat' | 'local_only' | 'no_model' | 'unusable' | 'used' | 'no_answer' | 'unreadable' | 'stopped';

/** How the day's model help went, when the user turned it on. */
export interface ModelHelp {
  state: HelpState;
  reason: HelpReason | null;
  /** The provider's words, when there are any. */
  detail: string | null;
}

export interface ReviewToday {
  state: 'never' | 'running' | 'done' | 'skipped' | 'failed';
  runId: string | null;
  finishedAt: string | null;
  summary: string | null;
  error: string | null;
  /** The open findings, in rank order. */
  findings: ReviewFinding[];
  /** How many findings the run made. */
  total: number;
  decided: number;
  /** At-risk issues beyond the ones listed. */
  more: number;
  duplicatesSkipped: 'no_models' | 'too_many' | null;
  nextAt: string | null;
  modelHelp?: ModelHelp;
}

const RULES: readonly ReviewRule[] = ['overdue', 'due_before_blocker', 'after_target', 'unblocked', 'due_soon', 'duplicate', 'repeat_waiting', 'model'];
const FINDING_STATES: readonly FindingState[] = ['open', 'applied', 'dismissed', 'stale'];
const REVIEW_STATES: readonly ReviewToday['state'][] = ['never', 'running', 'done', 'skipped', 'failed'];
const FIX_FIELDS: readonly ReviewFix['field'][] = ['due', 'status', 'duplicate', 'priority'];
const HELP_STATES: readonly HelpState[] = ['waiting', 'done', 'failed', 'skipped'];
const HELP_REASONS: readonly HelpReason[] = ['chat', 'local_only', 'no_model', 'unusable', 'used', 'no_answer', 'unreadable', 'stopped'];

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function text(value: unknown): string | null {
  return typeof value === 'string' && value.trim() !== '' ? value : null;
}

function count(value: unknown): number {
  return typeof value === 'number' && Number.isInteger(value) && value > 0 ? value : 0;
}

/** A finding as sent, or null when it is not one this build knows. */
export function parseFinding(value: unknown): ReviewFinding | null {
  if (!isRecord(value) || value.subjectKind !== 'task') return null;
  const id = text(value.id);
  const subjectId = text(value.subjectId);
  if (!id || !subjectId || typeof value.title !== 'string') return null;
  if (!RULES.includes(value.rule as ReviewRule) || !FINDING_STATES.includes(value.state as FindingState)) return null;
  let fix: ReviewFix | null = null;
  if (value.fix !== null && value.fix !== undefined) {
    // A fix that cannot be read is never shown as "nothing to change".
    if (!isRecord(value.fix) || !FIX_FIELDS.includes(value.fix.field as ReviewFix['field'])) return null;
    const to = text(value.fix.value);
    if (!to) return null;
    fix = { field: value.fix.field as ReviewFix['field'], value: to, otherKey: text(value.fix.otherKey) };
  }
  const words = text(value.words);
  return {
    id,
    rule: value.rule as ReviewRule,
    state: value.state as FindingState,
    subjectKind: 'task',
    subjectId,
    key: text(value.key),
    title: value.title,
    reason: text(value.reason) ?? '',
    ...(words ? { words } : {}),
    otherId: text(value.otherId),
    fix,
  };
}

function parseHelp(value: unknown): ModelHelp | null {
  if (!isRecord(value) || !HELP_STATES.includes(value.state as HelpState)) return null;
  return {
    state: value.state as HelpState,
    reason: HELP_REASONS.includes(value.reason as HelpReason) ? value.reason as HelpReason : null,
    detail: text(value.detail),
  };
}

/** `review_today`'s answer, or null when it is not one. Findings it cannot read are left out. */
export function parseReview(value: unknown): ReviewToday | null {
  if (!isRecord(value) || !REVIEW_STATES.includes(value.state as ReviewToday['state'])) return null;
  const skipped = value.duplicatesSkipped;
  const modelHelp = parseHelp(value.modelHelp);
  return {
    state: value.state as ReviewToday['state'],
    runId: text(value.runId),
    finishedAt: text(value.finishedAt),
    summary: text(value.summary),
    error: text(value.error),
    findings: (Array.isArray(value.findings) ? value.findings : [])
      .map(parseFinding)
      .filter((f): f is ReviewFinding => f !== null && f.state === 'open'),
    total: count(value.total),
    decided: count(value.decided),
    more: count(value.more),
    duplicatesSkipped: skipped === 'no_models' || skipped === 'too_many' ? skipped : null,
    nextAt: text(value.nextAt),
    ...(modelHelp ? { modelHelp } : {}),
  };
}

// ── The strip's state ─────────────────────────────────────────────

/** The longest the issues wait for the session's first answer. */
export const REVIEW_WAIT_MS = 200;

/** How long a decided row offers Undo before it leaves. */
export const REVIEW_UNDO_MS = 5000;

/** One row: its finding, and what the user did with it here. */
export interface StripRow {
  finding: ReviewFinding;
  phase: FindingState;
  /** Its command is running. */
  busy: boolean;
  /** Why its last command did nothing. */
  error: string | null;
  /** The decision its Undo time belongs to, so an earlier one's end is ignored. */
  turn: number;
  /** Its Undo time ended: it leaves as soon as nobody is among the rows. */
  over: boolean;
}

export interface StripState {
  /** Whether Tasks opened with the strip is settled; until then the issues are not drawn. */
  opened: boolean;
  onScreen: boolean;
  expanded: boolean;
  /** A review is running now. */
  running: boolean;
  /** Try again was clicked, and no newer run has shown yet. */
  asked: boolean;
  /** The newest finished review. */
  latest: ReviewToday | null;
  /** The review the rows are from. */
  shown: ReviewToday | null;
  rows: StripRow[];
  /** The pointer or the keyboard is among the rows. */
  held: boolean;
}

export const NO_STRIP: StripState = {
  opened: false, onScreen: false, expanded: false, running: false, asked: false, latest: null, shown: null, rows: [], held: false,
};

export type StripAction =
  /** `review_today` answered. `hiddenRun`: the finished review the user hid; `asked`: the user or the assistant opens it. */
  | { type: 'read'; today: ReviewToday; hiddenRun: string | null; asked: boolean }
  /** The answer failed or took too long: the issues are drawn, and nothing later puts the strip over them by itself. */
  | { type: 'missed' }
  | { type: 'toggle' }
  | { type: 'show' }
  | { type: 'hide' }
  | { type: 'retry'; on: boolean }
  | { type: 'busy'; id: string }
  | { type: 'decided'; id: string; finding: ReviewFinding; turn: number }
  | { type: 'refused'; id: string; message: string }
  | { type: 'over'; id: string; turn: number }
  | { type: 'close'; id: string }
  | { type: 'hold'; on: boolean };

/** Whether a review earns the strip when Tasks opens. */
function earnsStrip(today: ReviewToday, hiddenRun: string | null): boolean {
  if (today.state === 'failed') return true;
  if (today.state !== 'done') return false;
  return today.findings.length > 0 || today.runId === null || today.runId !== hiddenRun;
}

/** The newest review's findings as the rows. */
function adopt(state: StripState): StripState {
  const rows = (state.latest?.findings ?? []).map(finding => ({ finding, phase: finding.state, busy: false, error: null, turn: 0, over: false }));
  return { ...state, shown: state.latest, rows, expanded: state.expanded && (rows.length > 0 || state.running) };
}

/** Takes away the rows that are done; the last one closes the strip. */
function leave(state: StripState, gone: (row: StripRow) => boolean): StripState {
  if (!state.rows.some(gone)) return state;
  const rows = state.rows.filter(row => !gone(row));
  return rows.length > 0 ? { ...state, rows } : adopt({ ...state, rows, expanded: false, held: false });
}

/** The rows whose time ended leave, unless someone is among them. */
function settle(state: StripState): StripState {
  return state.held ? state : leave(state, row => row.over);
}

/** The strip as Tasks opens: from the last answer known, else not settled yet. */
export function firstStrip(known: ReviewToday | null, hiddenRun: string | null): StripState {
  return known ? stripReducer(NO_STRIP, { type: 'read', today: known, hiddenRun, asked: false }) : NO_STRIP;
}

function changeRow(state: StripState, id: string, change: (row: StripRow) => StripRow): StripState {
  return { ...state, rows: state.rows.map(row => (row.finding.id === id ? change(row) : row)) };
}

/** The answer about the review the open rows are from, read again: how the model's help went, and its words. */
function reword(state: StripState, today: ReviewToday): StripState {
  if (!state.shown || state.shown.runId !== today.runId) return state;
  const words = new Map(today.findings.map(f => [f.id, f.words]));
  return {
    ...state,
    shown: { ...state.shown, modelHelp: today.modelHelp },
    rows: state.rows.map(row => {
      const said = words.get(row.finding.id);
      return said && said !== row.finding.words ? { ...row, finding: { ...row.finding, words: said } } : row;
    }),
  };
}

function read(state: StripState, action: Extract<StripAction, { type: 'read' }>): StripState {
  const { today } = action;
  const running = today.state === 'running';
  // A running review's findings are not final: the last finished one stays until it ends.
  const latest = running ? state.latest : today.state === 'never' ? null : today;
  const next: StripState = {
    ...state,
    opened: true,
    running,
    latest,
    asked: state.asked && today.state === 'failed' && today.runId === state.latest?.runId,
  };
  if (action.asked) {
    if (today.state === 'never') return { ...next, onScreen: false };
    return adopt({ ...next, onScreen: true, expanded: true });
  }
  if (!state.opened) return adopt({ ...next, onScreen: earnsStrip(today, action.hiddenRun), expanded: false });
  if (!state.onScreen) return next;
  if (state.expanded && state.rows.length > 0) return running ? next : reword(next, today);
  return adopt(next);
}

export function stripReducer(state: StripState, action: StripAction): StripState {
  switch (action.type) {
    case 'read': return read(state, action);
    case 'missed': return { ...state, opened: true };
    case 'toggle': return adopt({ ...state, expanded: !state.expanded, held: false });
    case 'show': return adopt({ ...state, held: false });
    case 'hide': return { ...state, onScreen: false, expanded: false };
    case 'retry': return { ...state, asked: action.on };
    case 'busy': return changeRow(state, action.id, row => ({ ...row, busy: true, error: null, over: false }));
    case 'decided': {
      const phase = action.finding.state;
      const decided = changeRow(state, action.id, row => ({
        ...row, finding: action.finding, phase, busy: false, error: null, turn: action.turn, over: false,
      }));
      // The newest answer loses it at once, so closing the strip never brings it back.
      if (phase === 'open' || !decided.latest) return decided;
      return { ...decided, latest: { ...decided.latest, findings: decided.latest.findings.filter(f => f.id !== action.id) } };
    }
    // Its Undo time is over: the reason stays until the user closes the row or tries again.
    case 'refused': return changeRow(state, action.id, row => ({ ...row, busy: false, error: action.message, turn: 0 }));
    case 'over':
      return settle(changeRow(state, action.id, row => (
        row.turn === action.turn && row.phase !== 'open' && !row.busy && row.error === null ? { ...row, over: true } : row)));
    case 'close': return leave(state, row => row.finding.id === action.id);
    case 'hold': return settle({ ...state, held: action.on });
  }
}

// ── What it shows ─────────────────────────────────────────────────

export type StripKind = 'checking' | 'failed' | 'suggestions' | 'nothing' | 'done' | 'skipped';

export interface StripView {
  kind: StripKind;
  text: string;
  /** Said on hover, when there is more to say than the text. */
  tip: string | null;
  expanded: boolean;
  /** Review or Hide. */
  canToggle: boolean;
  /** A newer review waits behind Show. */
  newReview: boolean;
  canRetry: boolean;
  /** The × of a review with nothing left to do. */
  canHide: boolean;
  /** At-risk issues beyond the ones listed. */
  more: number;
  /** What the review did not check, said under the rows. */
  note: string | null;
  /** Said after the text when the model's help waits, failed or was skipped. */
  help: HelpNote | null;
}

/** `iso` as the strip says it: the time today, else the day too. */
export function reviewTime(iso: string | null, now: Date): string {
  const at = iso ? new Date(iso) : null;
  if (!at || Number.isNaN(at.getTime())) return '';
  const time = formatDate(at, { hour: '2-digit', minute: '2-digit' });
  return dayKeyOf(at) === dayKeyOf(now) ? time : `${formatDate(at, { weekday: 'short', day: 'numeric', month: 'short' })}, ${time}`;
}

/** "Today's review", or "Last review" once it is another day's. */
export function reviewTitle(review: ReviewToday | null, now: Date): string {
  const at = review?.finishedAt ? new Date(review.finishedAt) : null;
  return at && !Number.isNaN(at.getTime()) && dayKeyOf(at) !== dayKeyOf(now) ? tr('tasks.review.lastReview') : tr('tasks.review.todaysReview');
}

function suggestions(n: number): string {
  return pluralCategory(n) === 'one' ? tr('tasks.review.suggestion', { count: n }) : tr('tasks.review.suggestions', { count: n });
}

/** Why duplicates were not checked, or null when they were. */
export function duplicatesNote(review: ReviewToday | null): string | null {
  if (review?.duplicatesSkipped === 'no_models') return tr('tasks.review.duplicatesNoModels');
  if (review?.duplicatesSkipped === 'too_many') return tr('tasks.review.duplicatesTooMany');
  return null;
}

export interface HelpNote {
  text: string;
  /** Why, on hover. */
  tip: string;
}

/** Why the model's help failed or was skipped. */
function helpReason({ reason, detail }: ModelHelp): string {
  switch (reason) {
    case 'chat': return tr('tasks.review.helpChat');
    case 'local_only': return tr('tasks.review.helpLocalOnly');
    case 'no_model': return tr('tasks.review.helpNoModel');
    case 'unusable': return detail ?? tr('tasks.review.helpUnusable');
    case 'used': return tr('tasks.review.helpUsed');
    case 'unreadable': return tr('tasks.review.helpUnreadable');
    case 'stopped': return tr('tasks.review.helpStopped');
    case 'no_answer':
    case null: return detail ?? tr('tasks.review.helpNoAnswer');
  }
}

/** What the strip says of the model's help; nothing when it helped or was not to. */
export function helpNote(review: ReviewToday | null): HelpNote | null {
  const help = review?.modelHelp;
  switch (help?.state) {
    case 'waiting': return { text: tr('tasks.review.helpWaiting'), tip: tr('tasks.review.helpWaitingTip') };
    case 'failed': return { text: tr('tasks.review.helpFailed'), tip: helpReason(help) };
    case 'skipped': return { text: tr('tasks.review.helpSkipped'), tip: helpReason(help) };
    default: return null;
  }
}

const joined = (parts: readonly string[]) => parts.filter(Boolean).join(' · ');

/** What the strip shows now, or null when it is not on screen. */
export function stripView(state: StripState, now: Date): StripView | null {
  if (!state.onScreen) return null;
  const { latest, shown, rows } = state;
  const checking = state.running || state.asked;
  const failed = latest?.state === 'failed';
  const kind: StripKind = checking ? 'checking'
    : failed ? 'failed'
      : rows.length > 0 ? 'suggestions'
        : latest?.state === 'skipped' ? 'skipped'
          : (latest?.total ?? 0) > 0 ? 'done'
            : 'nothing';
  const quiet = kind === 'nothing' || kind === 'done' || kind === 'skipped';
  const note = duplicatesNote(shown);
  const time = reviewTime(shown?.finishedAt ?? null, now);
  let words: string;
  switch (kind) {
    case 'checking': words = tr('tasks.review.checking'); break;
    case 'failed': words = tr('tasks.review.couldNotRun'); break;
    case 'suggestions': words = joined([reviewTitle(shown, now), suggestions(rows.length), time]); break;
    case 'done': words = tr('tasks.review.done', { review: reviewTitle(shown, now) }); break;
    case 'skipped': words = latest?.summary ?? tr('tasks.review.nothingToReview'); break;
    case 'nothing': words = joined([time ? tr('tasks.review.reviewed', { time }) : '', tr('tasks.review.nothingToFix')]); break;
  }
  return {
    kind,
    text: words,
    tip: kind === 'failed' ? latest?.error ?? null : quiet ? note : null,
    expanded: state.expanded && rows.length > 0,
    canToggle: rows.length > 0,
    newReview: !checking && !failed && state.expanded && rows.length > 0 && latest !== null && latest.runId !== shown?.runId,
    canRetry: kind === 'failed',
    canHide: quiet,
    more: shown?.more ?? 0,
    note,
    help: kind === 'suggestions' || kind === 'nothing' || kind === 'done' ? helpNote(shown) : null,
  };
}

/** "6 more in At risk". */
export function moreWords(more: number): string {
  return tr('tasks.review.moreAtRisk', { count: more });
}

// ── A row's words ─────────────────────────────────────────────────

/** A stored due date as a row says it: "Fri 12 Dec". */
function dayWords(value: string): string {
  const moment = parseMoment(value);
  return moment ? formatDate(momentToDate(moment), { weekday: 'short', day: 'numeric', month: 'short' }) : value;
}

/** The change Apply makes: "Due Fri 12 Dec", "In progress", "Mark duplicate"; empty when there is none. */
export function fixWords(fix: ReviewFix | null): string {
  if (!fix) return '';
  if (fix.field === 'due') return tr('tasks.review.due', { date: dayWords(fix.value) });
  if (fix.field === 'status') return statusLabel(fix.value);
  if (fix.field === 'priority') return tr('tasks.review.priority', { priority: priorityLabel(fix.value) });
  return tr('tasks.review.markDuplicate');
}

/** Apply's tooltip; a duplicate says what marking it does. */
export function applyTip(fix: ReviewFix | null): string {
  if (fix?.field === 'duplicate' && fix.otherKey) return tr('tasks.review.duplicateTip', { key: fix.otherKey });
  return tr('tasks.review.applyTip');
}

/** What a decided row says in place of its reason; null while it is open. */
export function outcomeWords(row: Pick<StripRow, 'finding' | 'phase'>): string | null {
  const { phase, finding: { fix } } = row;
  if (phase === 'open') return null;
  if (phase === 'dismissed') return tr('tasks.review.hiddenFor14Days');
  if (phase === 'stale') return tr('tasks.review.changedSince');
  if (fix?.field === 'due') return tr('tasks.review.dueMoved', { date: dayWords(fix.value) });
  if (fix?.field === 'status') return tr('tasks.review.movedTo', { status: statusLabel(fix.value) });
  if (fix?.field === 'priority') return tr('tasks.review.prioritySet', { priority: priorityLabel(fix.value) });
  if (fix?.otherKey) return tr('tasks.review.markedDuplicateOf', { key: fix.otherKey });
  return tr('tasks.review.applied');
}

export type RowAction = 'apply' | 'answer' | 'undo';

/** A row's one action: Apply, Answer (a question only the user can answer) or Undo; none once it changed. */
export function rowAction(row: Pick<StripRow, 'finding' | 'phase'>): RowAction | null {
  if (row.phase === 'open') return row.finding.fix ? 'apply' : 'answer';
  return row.phase === 'stale' ? null : 'undo';
}

/** What a row's × does: hides an open suggestion for 14 days, or closes a row whose Undo failed. */
export function rowDismissal(row: Pick<StripRow, 'finding' | 'phase' | 'error'>): 'dismiss' | 'close' | null {
  if (row.phase === 'open') return row.finding.fix ? 'dismiss' : null;
  return row.error !== null ? 'close' : null;
}
