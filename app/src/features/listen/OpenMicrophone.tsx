import React, { useEffect, useState } from 'react';
import { cn } from '../../lib/utils';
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
 * over a page that is one too; the title bar is what neither covers. `held`: "Go there" is in
 * the title bar, and stays free to press. Over a dialog Esc is the dialog's, and is not named.
 */
export default function OpenMicrophone({ doing, layered, held }: { doing: Doing; layered: boolean; held: boolean }) {
  const shown = useConversationShown();
  const covered = useCovered();
  if (shown && !covered && !layered) return null;
  return (
    <div data-testid="open-microphone" className={cn(
        'ask-fade-in fixed z-[80] w-fit max-w-full rounded-full border border-shodh-border-strong bg-shodh-surface shadow-md',
        held && layered ? 'end-52' : 'inset-x-0 mx-auto',
        held && !layered ? 'top-12' : 'top-1',
      )}>
      <ConversationWave doing={doing} compact chip esc={!covered} acts={ACTS} hears />
    </div>
  );
}
