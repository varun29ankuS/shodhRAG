import React, { useEffect, useState } from 'react';
import { FOCUS_OVERLAY_SELECTOR } from '../focus/focusDom';
import ConversationWave from './ConversationWave';
import { conversationTalk, endConversation, useConversationShown } from './conversing';
import type { Doing } from './doing';

const ACTS = { interrupt: () => conversationTalk()?.interrupt(), end: endConversation };
/** What covers the page, and the message box with it. */
const COVERS = `${FOCUS_OVERLAY_SELECTOR}, [role="dialog"][aria-modal="true"]`;

function useCovered(): boolean {
  const [covered, setCovered] = useState(() => document.querySelector(COVERS) !== null);
  useEffect(() => {
    const look = () => setCovered(document.querySelector(COVERS) !== null);
    const layers = new MutationObserver(look);
    layers.observe(document.body, { childList: true, subtree: true });
    look();
    return () => layers.disconnect();
  }, []);
  return covered;
}

/**
 * The open microphone, in the title bar, wherever the conversation does not show: the floating
 * chat is closed, or something is over it. `layered`: the floating chat is a window of its own,
 * over a page that is one too; the title bar is what neither covers.
 */
export default function OpenMicrophone({ doing, layered }: { doing: Doing; layered: boolean }) {
  const shown = useConversationShown();
  const covered = useCovered();
  if (shown && !covered && !layered) return null;
  return (
    <div data-testid="open-microphone" className="ask-fade-in fixed inset-x-0 top-1 z-[80] mx-auto w-fit max-w-full rounded-full border border-shodh-border-strong bg-shodh-surface shadow-md">
      <ConversationWave doing={doing} compact chip acts={ACTS} hears />
    </div>
  );
}
