/**
 * Several approvals of one answer as one list with one button. Which calls may stand in it
 * is the backend's word (`StepApproval.together`, `harness/tools/together.rs`); here is only
 * when the list is open, what is in it and what it is called.
 *
 * It opens when two or more wait at the same time, and stays the same list until all in it
 * are answered: what arrives meanwhile joins it, and a prompt that must be answered alone
 * waits until it is gone.
 *
 * Pure: `app/tests/approvalList.test.ts`.
 */
import { tr } from '../../i18n/tr.ts';
import { isLive, pendingApproval } from './reducer.ts';
import type { TranscriptState, TranscriptStep } from './reducer.ts';

/** The list as it was last shown: what its answer held, and what it has had in it. */
export interface OpenGroup {
  readonly runId: string;
  readonly ids: readonly string[];
}

/** What waits for the user now, as it is to be shown. */
export interface Asked {
  /** To be given to the next {@link askedNow}. */
  readonly group: OpenGroup | null;
  /** The list's items that wait, in the order they came. Empty: there is no list. */
  readonly items: readonly TranscriptStep[];
  /** Approved in the list, and did not work. */
  readonly failed: readonly TranscriptStep[];
  /** The one to ask about alone, when there is no list. */
  readonly single: TranscriptStep | null;
}

const NOTHING: Asked = { group: null, items: [], failed: [], single: null };

const waits = (step: TranscriptStep | undefined): step is TranscriptStep => step?.approval?.decision === 'pending';

/** Whether `step` waits and may be answered in the list. */
export function waitsTogether(step: TranscriptStep | undefined): step is TranscriptStep {
  return waits(step) && step.approval?.together === true;
}

export function askedNow(last: OpenGroup | null, transcript: TranscriptState | null): Asked {
  if (!transcript) return NOTHING;
  const { runId, steps } = transcript;
  const before = last?.runId === runId ? last : null;
  const shown = (group: OpenGroup | null, items: readonly TranscriptStep[], single: TranscriptStep | null): Asked => ({
    group,
    items,
    failed: (group?.ids ?? []).map(id => steps[id]).filter((step): step is TranscriptStep => step?.status === 'failed' && step.approval?.decision === 'approved'),
    single,
  });
  if (!isLive(transcript)) return shown(before, [], null);
  const together = Object.values(steps).filter(waitsTogether);
  const goesOn = before !== null && before.ids.some(id => waitsTogether(steps[id]));
  const single = pendingApproval(transcript);
  // One that is asked about alone and came first is answered first.
  if (!goesOn && (together.length < 2 || !waitsTogether(single ?? undefined))) return shown(before, [], single);
  const had = goesOn ? before.ids : [];
  const added = together.map(step => step.id).filter(id => !had.includes(id));
  const ids = added.length > 0 || !goesOn ? [...had, ...added] : before.ids;
  return shown({ runId, ids }, ids.map(id => steps[id]).filter(waitsTogether), null);
}

/**
 * Of `ids`, those an answer to the list may be given for: they wait, and for a yes the
 * backend lets them be approved with others.
 */
export function answerable(ids: readonly string[], approved: boolean, steps: Readonly<Record<string, TranscriptStep>>): string[] {
  return [...new Set(ids)].filter(id => (approved ? waitsTogether(steps[id]) : waits(steps[id])));
}

/** What the tools that add something add, in the order the heading names it. */
const ADDS: ReadonlyArray<readonly [tool: string, words: (count: number) => string]> = [
  ['create_task', count => (count === 1 ? tr('ask.approvals.task', { count }) : tr('ask.approvals.tasks', { count }))],
  ['create_event', count => (count === 1 ? tr('ask.approvals.event', { count }) : tr('ask.approvals.events', { count }))],
  ['create_automation', count => (count === 1 ? tr('ask.approvals.automation', { count }) : tr('ask.approvals.automations', { count }))],
];

/** "3 tasks", "3 tasks and 2 automations", "3 tasks, 1 event and 2 automations". */
function joined(parts: readonly string[]): string {
  const rest = parts.slice(0, -1).join(', ');
  const last = parts[parts.length - 1];
  return rest ? tr('ask.approvals.and', { rest, last }) : last;
}

/** The list's heading and its yes, by what waits in it now. */
export function groupWords(items: ReadonlyArray<Pick<TranscriptStep, 'tool'>>): { heading: string; yes: string } {
  const count = items.length;
  const added = ADDS.map(([tool, words]) => ({ words, n: items.filter(item => item.tool === tool).length })).filter(({ n }) => n > 0);
  if (added.reduce((sum, { n }) => sum + n, 0) === count) {
    return {
      heading: tr('ask.approvals.add', { what: joined(added.map(({ words, n }) => words(n))) }),
      yes: count === 1 ? tr('ask.approvals.addOne') : tr('ask.approvals.addAll', { count }),
    };
  }
  return {
    heading: count === 1 ? tr('ask.approvals.change') : tr('ask.approvals.changes', { count }),
    yes: count === 1 ? tr('ask.approvals.approveOne') : tr('ask.approvals.approveAll', { count }),
  };
}
