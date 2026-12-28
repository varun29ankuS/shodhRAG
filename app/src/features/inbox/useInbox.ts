/**
 * The Inbox for a component: its items as they are shown, what is being answered, the last
 * read's error, and the answers. One store for the window (`inboxStore.ts`), so any number of
 * components read the backend once between them. The bell in the top bar (`InboxButton`), which
 * is there on every page, reads the list and reads it again when something changed.
 */
import { useMemo, useSyncExternalStore } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { notify } from '../../lib/notify';
import { removeWithUndo } from '../../lib/undoToast';
import { approvalGuard } from '../agent/approvalGuard';
import { automationsApi, openNewAutomation } from '../automations/api';
import { acceptSuggestion, errorText, rejectSuggestion } from '../memory/api';
import { pendingRejections } from '../memory/rejecting';
import { noticesApi } from '../notices/api';
import { repeatDecide, repeatGet, repeatSet } from '../tasks/repeatApi';
import { whatsNewApi } from '../whatsNew/api';
import { announceApproval } from './approvalBus';
import { createInbox, visibleItems } from './inboxStore';
import type { InboxState, InboxStore } from './inboxStore';
import type { InboxItem } from './model';

const inbox = createInbox({
  invoke,
  approvalGuard,
  pendingRejections,
  announceApproval,
  acceptSuggestion,
  rejectSuggestion,
  noticesApi,
  whatsNewApi,
  automationsApi,
  openNewAutomation,
  repeatGet,
  repeatSet,
  repeatDecide,
  removeWithUndo,
  errorText,
  failed: (what, error) => notify.error(what, { description: errorText(error) }),
});

export interface Inbox
  extends Pick<InboxState, 'loaded' | 'loadError' | 'busy'>,
    Pick<InboxStore, 'load' | 'primary' | 'secondary' | 'choose' | 'change' | 'open'> {
  /** What the Inbox shows: without what is dismissed or being rejected. */
  items: InboxItem[];
}

export function useInbox(): Inbox {
  const { items, loaded, loadError, hidden, busy } = useSyncExternalStore(inbox.subscribe, inbox.get);
  // Suggestions being rejected in Settings → Memory are hidden here too.
  const rejecting = useSyncExternalStore(pendingRejections.subscribe, pendingRejections.get);
  const visible = useMemo(() => visibleItems({ items, hidden }, rejecting), [items, hidden, rejecting]);
  const { load, primary, secondary, choose, change, open } = inbox;
  return { items: visible, loaded, loadError, busy, load, primary, secondary, choose, change, open };
}
