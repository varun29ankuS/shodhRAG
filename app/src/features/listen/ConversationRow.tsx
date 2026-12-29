import React, { Suspense, lazy } from 'react';
import { conversationTalk, endConversation, useShowsConversation } from './conversing';
import type { Doing } from './doing';

const ConversationWave = lazy(() => import('./ConversationWave'));

export interface ConversationActs {
  /** Shodh stops speaking and listens. */
  interrupt: () => void;
  end: () => void;
}

const HERE: ConversationActs = { interrupt: () => conversationTalk()?.interrupt(), end: endConversation };

interface ConversationRowProps {
  doing: Doing;
  compact: boolean;
  /** It is on screen: not in a bubble that is closed. */
  shown?: boolean;
  /** In another window than the one that hears and speaks: what is done there instead. */
  remote?: ConversationActs;
}

/** The conversation in a message box: its wave, what it is doing, and its end. */
export function ConversationRow({ doing, compact, shown = true, remote }: ConversationRowProps) {
  useShowsConversation(shown);
  return (
    <Suspense fallback={<div className={compact ? 'h-10' : 'h-11'} />}>
      <ConversationWave doing={doing} compact={compact} acts={remote ?? HERE} hears={remote === undefined} />
    </Suspense>
  );
}
