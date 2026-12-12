/**
 * Shodh's suggestions under an answer (proactive PR 8a), as the cards draw them: read
 * from the answer's `propose_items` steps (`agent_tools/proposals.rs` writes their
 * detail) and from what the user did with each (`proposal_commands.rs`). Pure, so the
 * Node tests load it (`app/tests/proposalCards.test.ts`).
 */
import { formatDate } from '../../i18n/format.ts';
import { tr } from '../../i18n/tr.ts';
import type { TranscriptState } from '../agent/reducer.ts';

export type ProposalKind = 'task' | 'decision' | 'fact';

/** A passage a suggestion cites: its number in the answer, its file and page. */
export interface ProposalCitation {
  n: number;
  file: string;
  path: string;
  page: string | null;
  web: boolean;
}

/** A task suggestion's fields, as `create_task` resolved them. */
export interface ProposalTask {
  workspaceId: string | null;
  workspace: string | null;
  project: string | null;
  /** `YYYY-MM-DD` or a local `YYYY-MM-DDTHH:MM`. */
  due: string | null;
  priority: string | null;
}

export interface ProposalItem {
  idx: number;
  kind: ProposalKind;
  text: string;
  citations: ProposalCitation[];
  /** The answer read documents or web pages: a decision or fact may come from them. */
  tainted: boolean;
  task: ProposalTask | null;
}

/** One `propose_items` call of an answer: its step and its suggestions. */
export interface ProposalStep {
  stepId: string;
  runId: string;
  items: ProposalItem[];
}

/** What the user did with a suggestion (`proposal_commands.rs::ProposalView`). */
export interface ProposalView {
  runId: string;
  stepId: string;
  idx: number;
  kind: ProposalKind;
  state: 'saved' | 'dismissed';
  savedRef: string | null;
  /** A saved task's key (`THE-14`) while it exists. */
  taskKey: string | null;
  /** The saved task was deleted since. */
  gone: boolean;
}

/** How a card stands. */
export type CardState = 'waiting' | 'open' | 'saved' | 'gone' | 'dismissed';

const KINDS: readonly ProposalKind[] = ['task', 'decision', 'fact'];

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function text(value: unknown): string | null {
  return typeof value === 'string' && value.trim() !== '' ? value.trim() : null;
}

function citationOf(value: unknown): ProposalCitation | null {
  if (!isRecord(value) || typeof value.n !== 'number') return null;
  return {
    n: value.n,
    file: text(value.file) ?? text(value.path) ?? `[${value.n}]`,
    path: text(value.path) ?? '',
    page: text(value.page),
    web: value.web === true,
  };
}

function taskOf(value: unknown): ProposalTask | null {
  if (!isRecord(value)) return null;
  return {
    workspaceId: text(value.workspaceId),
    workspace: text(value.workspace),
    project: text(value.project),
    due: text(value.due),
    priority: text(value.priority),
  };
}

function itemOf(value: unknown, at: number): ProposalItem | null {
  if (!isRecord(value)) return null;
  const kind = value.kind;
  const words = text(value.text);
  if (typeof kind !== 'string' || !KINDS.includes(kind as ProposalKind) || !words) return null;
  return {
    idx: typeof value.idx === 'number' ? value.idx : at,
    kind: kind as ProposalKind,
    text: words,
    citations: Array.isArray(value.citations) ? value.citations.map(citationOf).filter((c): c is ProposalCitation => c !== null) : [],
    tainted: value.tainted === true,
    task: kind === 'task' ? taskOf(value.task) ?? { workspaceId: null, workspace: null, project: null, due: null, priority: null } : null,
  };
}

/** The answer's suggestions, step by step, in the order they were made. */
export function proposalStepsOf(transcript: Pick<TranscriptState, 'steps'>): ProposalStep[] {
  const out: Array<ProposalStep & { at: number }> = [];
  for (const step of Object.values(transcript.steps)) {
    if (step.tool !== 'propose_items' || step.status !== 'done' || !isRecord(step.detail)) continue;
    const detail = step.detail;
    if (detail.kind !== 'proposals' || typeof detail.runId !== 'string' || !Array.isArray(detail.items)) continue;
    const items = detail.items.map(itemOf).filter((i): i is ProposalItem => i !== null);
    if (items.length > 0) out.push({ stepId: step.id, runId: detail.runId, items, at: step.startedAtMs });
  }
  return out.sort((a, b) => a.at - b.at).map(step => ({ stepId: step.stepId, runId: step.runId, items: step.items }));
}

/** The key of a suggestion among the views. */
export function viewKey(runId: string, stepId: string, idx: number): string {
  return `${runId}/${stepId}/${idx}`;
}

/** The views by key. */
export function viewsByKey(views: readonly ProposalView[]): Map<string, ProposalView> {
  return new Map(views.map(v => [viewKey(v.runId, v.stepId, v.idx), v]));
}

/** How a card stands: saved (or saved and since deleted), dismissed, open, or waiting for its answer to end. */
export function cardState(step: ProposalStep, item: ProposalItem, views: Map<string, ProposalView>, answerEnded: boolean): CardState {
  const view = views.get(viewKey(step.runId, step.stepId, item.idx));
  if (view?.state === 'saved') return view.gone ? 'gone' : 'saved';
  if (view?.state === 'dismissed') return 'dismissed';
  return answerEnded ? 'open' : 'waiting';
}

/** How many suggestions are still open. */
export function openCount(steps: readonly ProposalStep[], views: Map<string, ProposalView>): number {
  let open = 0;
  for (const step of steps) {
    for (const item of step.items) {
      if (!views.has(viewKey(step.runId, step.stepId, item.idx))) open += 1;
    }
  }
  return open;
}

/** A due date as a card says it: "Fri 12 Dec". */
export function dueWords(due: string): string {
  const m = /^(\d{4})-(\d{2})-(\d{2})(?:T(\d{2}):(\d{2}))?$/.exec(due.trim());
  if (!m) return due;
  const date = new Date(Number(m[1]), Number(m[2]) - 1, Number(m[3]), Number(m[4] ?? 0), Number(m[5] ?? 0));
  const day = formatDate(date, { weekday: 'short', day: 'numeric', month: 'short' });
  return m[4] ? `${day}, ${formatDate(date, { hour: 'numeric', minute: '2-digit' })}` : day;
}

/** A task suggestion's place and date in one line: "Thesis · Baselines · Due Fri 12 Dec". */
export function taskLine(task: ProposalTask | null): string {
  if (!task) return '';
  const parts: string[] = [];
  if (task.workspace) parts.push(task.workspace);
  if (task.project) parts.push(task.project);
  if (task.due) parts.push(tr('ask.proposalCards.due', { date: dueWords(task.due) }));
  return parts.join(' · ');
}

/** A cited passage as its chip says it: "splits.pdf p. 4". */
export function citationWords(citation: ProposalCitation): string {
  return citation.page ? tr('ask.proposalCards.filePage', { file: citation.file, page: citation.page }) : citation.file;
}

/** The kind's label. */
export function kindLabel(kind: ProposalKind): string {
  if (kind === 'task') return tr('ask.proposalCards.task');
  if (kind === 'decision') return tr('ask.proposalCards.decision');
  return tr('ask.proposalCards.fact');
}

/** Save's tooltip, by kind. */
export function saveTooltip(kind: ProposalKind): string {
  if (kind === 'task') return tr('ask.proposalCards.saveTaskTip');
  if (kind === 'decision') return tr('ask.proposalCards.saveDecisionTip');
  return tr('ask.proposalCards.saveFactTip');
}

/** The header's count: "2 left", or "done" once every suggestion is decided. */
export function headerCount(open: number): string {
  return open === 0 ? tr('ask.proposalCards.done') : tr('ask.proposalCards.left', { count: open });
}

/** What a saved card says. */
export function savedWords(item: ProposalItem, view: ProposalView | undefined): string {
  if (item.kind !== 'task') return tr('ask.proposalCards.savedToMemory');
  return view?.taskKey ? tr('ask.proposalCards.savedAs', { key: view.taskKey }) : tr('ask.proposalCards.savedToTasks');
}

/**
 * Where a decision or a fact may have come from, when the answer read documents or web
 * pages: "From a document", "From the web", or "From a source" when it cites none. A
 * memory must be the user's own; this says to check it. Null for a task, and for a
 * suggestion of an answer that read nothing.
 */
export function sourceWords(item: Pick<ProposalItem, 'kind' | 'tainted' | 'citations'>): string | null {
  if (item.kind === 'task' || !item.tainted) return null;
  if (item.citations.some(c => !c.web)) return tr('ask.proposalCards.fromADocument');
  if (item.citations.length > 0) return tr('ask.proposalCards.fromTheWeb');
  return tr('ask.proposalCards.fromASource');
}
