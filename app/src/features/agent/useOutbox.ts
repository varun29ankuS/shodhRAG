import { useMemo, useSyncExternalStore } from 'react';
import { outbox } from './outbox';
import type { Mail, OutboxState } from './outbox';

export function useOutbox(): OutboxState {
  return useSyncExternalStore(outbox.subscribe, outbox.read);
}

/** The emails sent from `conversationId`, on their way or just settled. */
export function useMails(conversationId: string | null): readonly Mail[] {
  const { mails } = useOutbox();
  return useMemo(() => mails.filter(mail => mail.conversationId === conversationId), [mails, conversationId]);
}
