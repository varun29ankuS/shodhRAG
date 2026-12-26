/**
 * The start screen's "Today" rows as the window draws them: read from `today_brief`
 * (`today_brief.rs` decides which rows there are and their order), put into words, each
 * with the one thing its button does. Pure, so the Node tests load it
 * (`app/tests/todayBlock.test.ts`).
 */
import { formatDate } from '../../i18n/format.ts';
import { tr } from '../../i18n/tr.ts';

export type Trouble = 'on_hold' | 'failed';

export type TodayRow =
  | { kind: 'tasks'; due: number; overdue: number }
  | { kind: 'reminders'; count: number; taskId: string; title: string; at: string }
  | { kind: 'automations'; count: number; automationId: string; name: string; trouble: Trouble }
  | { kind: 'suggestions'; count: number; conversationId: string; messageId: string }
  | { kind: 'stopped'; conversationId: string; messageId: string; title: string }
  | { kind: 'files'; count: number; folder: string | null };

/** Most rows shown (`today_brief::MAX_ROWS`). */
export const MAX_ROWS = 5;

const isRecord = (value: unknown): value is Record<string, unknown> => typeof value === 'object' && value !== null && !Array.isArray(value);
const text = (value: unknown): string | null => (typeof value === 'string' && value.length > 0 ? value : null);
const count = (value: unknown): number => (typeof value === 'number' && Number.isFinite(value) && value > 0 ? Math.floor(value) : 0);

function rowOf(value: unknown): TodayRow | null {
  if (!isRecord(value)) return null;
  const conversationId = text(value.conversationId);
  const messageId = text(value.messageId);
  const n = count(value.count);
  switch (value.kind) {
    case 'tasks': {
      const due = count(value.due);
      const overdue = count(value.overdue);
      return due + overdue > 0 ? { kind: 'tasks', due, overdue } : null;
    }
    case 'reminders': {
      const taskId = text(value.taskId);
      const at = text(value.at);
      if (!n || !taskId || !at || Number.isNaN(Date.parse(at))) return null;
      return { kind: 'reminders', count: n, taskId, title: text(value.title) ?? '', at };
    }
    case 'automations': {
      const automationId = text(value.automationId);
      if (!n || !automationId) return null;
      return { kind: 'automations', count: n, automationId, name: text(value.name) ?? '', trouble: value.trouble === 'failed' ? 'failed' : 'on_hold' };
    }
    case 'suggestions':
      return n && conversationId && messageId ? { kind: 'suggestions', count: n, conversationId, messageId } : null;
    case 'stopped':
      return conversationId && messageId ? { kind: 'stopped', conversationId, messageId, title: text(value.title) ?? '' } : null;
    case 'files':
      return n ? { kind: 'files', count: n, folder: text(value.folder) } : null;
    default:
      return null;
  }
}

/** The rows of a `today_brief` answer, in its order; a row that is not one is left out. */
export function rowsOf(value: unknown): TodayRow[] {
  if (!Array.isArray(value)) return [];
  return value.map(rowOf).filter((row): row is TodayRow => row !== null).slice(0, MAX_ROWS);
}

/** What a row is, whatever its counts: the same row redrawn keeps its place and its focus. */
export function rowKey(row: TodayRow): string {
  return row.kind === 'stopped' ? `stopped/${row.conversationId}` : row.kind;
}

/** What a row says. */
export function rowText(row: TodayRow): string {
  switch (row.kind) {
    case 'tasks': {
      if (row.due === 0) {
        return row.overdue === 1
          ? tr('ask.todayBlock.taskOverdue')
          : tr('ask.todayBlock.tasksOverdue', { count: row.overdue });
      }
      const due = row.due === 1 ? tr('ask.todayBlock.taskDue') : tr('ask.todayBlock.tasksDue', { count: row.due });
      return row.overdue === 0 ? due : tr('ask.todayBlock.andOverdue', { due, count: row.overdue });
    }
    case 'reminders': {
      const time = formatDate(new Date(row.at), { hour: 'numeric', minute: '2-digit' });
      return row.count === 1
        ? tr('ask.todayBlock.reminder', { time, title: row.title })
        : tr('ask.todayBlock.reminderAndMore', { time, title: row.title, count: row.count - 1 });
    }
    case 'automations':
      if (row.count > 1) return tr('ask.todayBlock.automationsStopped', { count: row.count });
      return row.trouble === 'failed'
        ? tr('ask.todayBlock.automationFailed', { name: row.name })
        : tr('ask.todayBlock.automationOnHold', { name: row.name });
    case 'suggestions':
      return row.count === 1 ? tr('ask.todayBlock.suggestion') : tr('ask.todayBlock.suggestions', { count: row.count });
    case 'stopped':
      return tr('ask.todayBlock.stopped', { title: row.title });
    case 'files':
      if (row.folder) {
        return row.count === 1
          ? tr('ask.todayBlock.fileIn', { folder: row.folder })
          : tr('ask.todayBlock.filesIn', { count: row.count, folder: row.folder });
      }
      return row.count === 1 ? tr('ask.todayBlock.file') : tr('ask.todayBlock.files', { count: row.count });
  }
}

/** The word on a row's button. */
export function rowAction(row: TodayRow): string {
  switch (row.kind) {
    case 'tasks':
      return tr('ask.todayBlock.review');
    case 'stopped':
      return tr('ask.todayBlock.goOn');
    case 'reminders':
    case 'automations':
      return tr('ask.todayBlock.open');
    case 'suggestions':
    case 'files':
      return tr('ask.todayBlock.show');
  }
}

/** The rows drawn, and newer ones waiting until the user's pointer or focus is out of the block. */
export interface HeldRows {
  /** Null until the first answer. */
  shown: readonly TodayRow[] | null;
  waiting: readonly TodayRow[] | null;
}

export const NO_ROWS_YET: HeldRows = { shown: null, waiting: null };

/** `rows` arrived: drawn at once, or kept waiting while the user is in the block (`busy`). */
export function arrived(held: HeldRows, rows: readonly TodayRow[], busy: boolean): HeldRows {
  return busy && held.shown !== null && held.shown.length > 0
    ? { shown: held.shown, waiting: rows }
    : { shown: rows, waiting: null };
}

/** The user left the block: what waited is drawn. */
export function released(held: HeldRows): HeldRows {
  return held.waiting === null ? held : { shown: held.waiting, waiting: null };
}

/** What the block shows: its rows, the offer to watch a folder, or nothing. */
export function blockState(shown: readonly TodayRow[] | null, hasFolder: boolean): 'rows' | 'offer' | 'nothing' {
  if (shown === null) return 'nothing';
  if (shown.length > 0) return 'rows';
  return hasFolder ? 'nothing' : 'offer';
}

/** An answer to go on with, once its conversation is the one shown. */
export interface GoOnRequest {
  conversationId: string;
  messageId: string;
}

/**
 * What to do about `request` now: go on with the answer (`go`), wait for its conversation's
 * messages to be shown (`wait`), or forget it (`drop`), as the user went elsewhere, another
 * answer is being written, or the answer is no longer its conversation's last.
 * `stored` is the last message of the conversation as saved, `shown` that of the view.
 */
export function goOnStep(
  request: GoOnRequest,
  now: { conversationId: string | null; stored: string | null; shown: string | null; free: boolean },
): 'go' | 'wait' | 'drop' {
  if (now.conversationId !== request.conversationId || !now.free || now.stored !== request.messageId) return 'drop';
  return now.shown === request.messageId ? 'go' : 'wait';
}
