/**
 * The Inbox's items and the answers to them, one for the window: the bell's panel and Shodh's
 * bubble show the same list and answer through the same code, so an item answered, dismissed
 * or being answered in one is so in the other.
 *
 * What it does things with is passed in, so Node runs it (`app/tests/inboxStore.test.ts`);
 * `useInbox.ts` gives it the app's.
 */
import { tr } from '../../i18n/tr.ts';
import { noticeOf, noticeWords, suggestionForm } from '../notices/model.ts';
import type { Notice } from '../notices/model.ts';
import { openLink } from './openLink.ts';
import type { Invoke, LinkHost } from './openLink.ts';
import { actionsFor, parseItems, requestGate } from './model.ts';
import type { InboxChoice, InboxItem } from './model.ts';

/** What the answers are carried out with. */
export interface InboxTools {
  invoke: Invoke;
  approvalGuard: Pick<typeof import('../agent/approvalGuard').approvalGuard, 'answer'>;
  pendingRejections: Pick<typeof import('../memory/rejecting').pendingRejections, 'around'>;
  announceApproval: typeof import('./approvalBus').announceApproval;
  acceptSuggestion: (id: string) => Promise<unknown>;
  rejectSuggestion: (id: string) => Promise<unknown>;
  noticesApi: Pick<typeof import('../notices/api').noticesApi, 'accept' | 'dismiss' | 'opened'>;
  whatsNewApi: Pick<typeof import('../whatsNew/api').whatsNewApi, 'updateAlert' | 'setFolderWatch'>;
  automationsApi: Pick<typeof import('../automations/api').automationsApi, 'resume'>;
  openNewAutomation: typeof import('../automations/api').openNewAutomation;
  repeatGet: typeof import('../tasks/repeatApi').repeatGet;
  repeatSet: typeof import('../tasks/repeatApi').repeatSet;
  repeatDecide: typeof import('../tasks/repeatApi').repeatDecide;
  removeWithUndo: typeof import('../../lib/undoToast').removeWithUndo;
  errorText: (error: unknown) => string;
  /** Says that something was not done, and why. */
  failed: (what: string, error: unknown) => void;
}

export interface InboxState {
  /** As the backend listed them last ({@link visibleItems} for what is shown). */
  items: readonly InboxItem[];
  /** The first read answered, with items or an error. */
  loaded: boolean;
  /** Why the last read failed; null when it did not. */
  loadError: string | null;
  /** Dismissed, and still inside their undo window. */
  hidden: ReadonlySet<string>;
  /** Being answered now: not to be answered again. */
  busy: ReadonlySet<string>;
}

export interface InboxStore {
  get(): InboxState;
  subscribe(listener: () => void): () => void;
  /** Reads the list again. Never rejects: the error is in the state. */
  load(): Promise<void>;
  /** Approve, Accept, Install or Yes. */
  primary(item: InboxItem): void;
  /** Deny, or No and Dismiss with Undo. */
  secondary(item: InboxItem): void;
  /** Answers a repeating task's question, or resumes what is on hold. */
  choose(item: InboxItem, choice: InboxChoice): void;
  /** Shows a suggested automation in the automations' own editor; saving it there is the Yes. */
  change(notice: Notice): void;
  /** Shows what the item is about. */
  open(item: InboxItem, host: LinkHost): void;
}

function str(value: unknown): string | null {
  return typeof value === 'string' && value.length > 0 ? value : null;
}

/** The id a notice's item carries after its prefix (`notices/mod.rs::inbox_item`). */
function noticeId(item: InboxItem): string {
  return item.id.replace(/^notice:/, '');
}

/**
 * The items to show: not those dismissed, nor the suggestions being rejected anywhere
 * (`rejecting`: Settings → Memory has them too).
 */
export function visibleItems(state: Pick<InboxState, 'items' | 'hidden'>, rejecting: ReadonlySet<string>): InboxItem[] {
  return state.items.filter(i => {
    if (state.hidden.has(i.id)) return false;
    const suggestionId = i.kind === 'memory' ? str(i.data.suggestionId) : null;
    return !(suggestionId && rejecting.has(suggestionId));
  });
}

function withId(set: ReadonlySet<string>, id: string, on: boolean): ReadonlySet<string> {
  const next = new Set(set);
  if (on) next.add(id);
  else next.delete(id);
  return next;
}

export function createInbox(tools: InboxTools): InboxStore {
  const {
    invoke, approvalGuard, pendingRejections, announceApproval, acceptSuggestion, rejectSuggestion, noticesApi, whatsNewApi,
    automationsApi, openNewAutomation, repeatGet, repeatSet, repeatDecide, removeWithUndo, errorText, failed,
  } = tools;
  let state: InboxState = { items: [], loaded: false, loadError: null, hidden: new Set(), busy: new Set() };
  const listeners = new Set<() => void>();
  const gate = requestGate();

  const set = (patch: Partial<InboxState>) => {
    state = { ...state, ...patch };
    for (const listener of [...listeners]) listener();
  };

  // Reads overlap (several change events at once): only the latest answer is applied.
  const load = async () => {
    const ticket = gate.begin();
    try {
      const items = parseItems(await invoke<unknown>('inbox_list'));
      if (gate.isLatest(ticket)) set({ items, loadError: null, loaded: true });
    } catch (err) {
      if (gate.isLatest(ticket)) set({ loadError: errorText(err), loaded: true });
    }
  };

  /** The item still waits: it was not answered, dismissed or begun to be answered elsewhere. */
  const waits = (item: InboxItem) => state.items.some(i => i.id === item.id) && !state.hidden.has(item.id) && !state.busy.has(item.id);

  const run = async (item: InboxItem, action: () => Promise<unknown>, failure: string) => {
    set({ busy: withId(state.busy, item.id, true) });
    try {
      await action();
      await load();
    } catch (err) {
      failed(failure, err);
    } finally {
      set({ busy: withId(state.busy, item.id, false) });
    }
  };

  // Answer an approval, and let the chat that shows the step know.
  const decide = (item: InboxItem, approved: boolean) => {
    const sessionId = str(item.data.sessionId);
    const stepId = str(item.data.stepId);
    if (!sessionId || !stepId) return;
    void run(item, async () => {
      await invoke('agent_approve', { sessionId, stepId, approved });
      announceApproval({ sessionId, stepId, approved });
    }, approved ? 'The step was not approved' : 'The step was not denied');
  };

  const primary = (item: InboxItem) => {
    if (!waits(item)) return;
    const { primary: action } = actionsFor(item);
    // The next item moves up under the pointer: a double click answers one.
    if (action && !approvalGuard.answer(item.id, true)) return;
    if (action === 'approve') {
      decide(item, true);
    } else if (action === 'accept') {
      const id = str(item.data.suggestionId);
      if (id) void run(item, () => acceptSuggestion(id), 'The suggestion was not accepted');
    } else if (action === 'install') {
      // The scan reader is installed with the search models: only its files are missing.
      void run(item, () => invoke('install_search_models'), 'The scan reader was not installed');
    } else if (action === 'yes') {
      void run(item, () => noticesApi.accept(noticeId(item)), tr('shell.notices.notDone'));
    }
  };

  // Answer a repeating task's question, or resume one on hold (saving its repeat again).
  const choose = (item: InboxItem, choice: InboxChoice) => {
    if (!waits(item)) return;
    const jobId = str(item.data.jobId);
    const taskId = str(item.data.taskId);
    if (choice === 'resume' && item.data.resume === 'paper_alert') {
      if (!jobId) return;
      void run(item, async () => {
        await whatsNewApi.updateAlert(jobId, { enabled: true });
      }, 'The alert was not resumed');
      return;
    }
    if (choice === 'resume' && item.data.resume === 'automation') {
      if (!jobId) return;
      void run(item, async () => {
        await automationsApi.resume(jobId);
      }, 'The automation was not resumed');
      return;
    }
    if (choice === 'resume' && item.data.resume === 'folder_watch') {
      const sourceId = str(item.data.sourceId);
      if (!sourceId) return;
      void run(item, async () => {
        await whatsNewApi.setFolderWatch(sourceId, true);
      }, 'The folder was not resumed');
      return;
    }
    if (choice === 'resume') {
      if (!taskId) return;
      void run(item, async () => {
        const view = await repeatGet(taskId);
        if (view) await repeatSet(taskId, view.schedule);
      }, 'The repeat was not resumed');
      return;
    }
    if (!jobId) return;
    void run(item, () => repeatDecide(jobId, choice), 'The answer was not saved');
  };

  const secondary = (item: InboxItem) => {
    if (!waits(item)) return;
    const { secondary: action } = actionsFor(item);
    if (action === 'deny') {
      decide(item, false);
      return;
    }
    if (action === null) return;
    const suggestionId = item.kind === 'memory' ? str(item.data.suggestionId) : null;
    // A dismissed suggestion is still pending until the undo window ends: Settings →
    // Memory's batch accept leaves it out meanwhile (shared ids).
    const notice = noticeOf(item);
    const rejection = suggestionId ? pendingRejections.around(suggestionId, () => rejectSuggestion(suggestionId)) : null;
    removeWithUndo({
      message: item.kind === 'memory' ? 'Suggestion dismissed' : 'Removed from the Inbox',
      description: notice ? noticeWords(notice.facts, Date.now()).title : item.title,
      hide: () => {
        set({ hidden: withId(state.hidden, item.id, true) });
        rejection?.hide();
      },
      restore: () => {
        set({ hidden: withId(state.hidden, item.id, false) });
        rejection?.restore();
      },
      commit: async () => {
        if (rejection) await rejection.commit();
        else if (item.kind === 'notice') await noticesApi.dismiss(noticeId(item));
        else {
          await invoke('inbox_dismiss', { id: item.id });
          // A result dismissed here was read here: its row says what it came to.
          const automationId = item.kind === 'automation' ? str(item.data.jobId) : null;
          if (automationId) noticesApi.opened(automationId);
        }
        await load();
        set({ hidden: withId(state.hidden, item.id, false) });
      },
      onError: err => failed('It was not dismissed', err),
    });
  };

  return {
    get: () => state,
    subscribe: listener => {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    load,
    primary,
    secondary,
    choose,
    change: notice => {
      if (notice.facts.kind === 'suggested_automation') openNewAutomation(suggestionForm(notice.id, notice.facts));
    },
    open: (item, host) => {
      if (item.link) openLink(item.link, item.kind, host);
    },
  };
}
