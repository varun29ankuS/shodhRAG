/** Notes that the user has an automation's result before them, when its conversation is the one shown. */
import { useEffect } from 'react';
import { noticesApi } from './api';

export function useOpenedResult(automationId: string | null, conversationId: string | null): void {
  useEffect(() => {
    if (automationId && conversationId) noticesApi.opened(automationId);
  }, [automationId, conversationId]);
}
