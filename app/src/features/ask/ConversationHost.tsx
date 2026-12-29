import React, { useEffect, useState } from 'react';
import { endConversation, useConversing } from '../listen/conversing';
import { tellTrouble } from './useVoiceInput';
import type { HeldConversationProps } from './HeldConversation';

type Held = typeof import('./HeldConversation').default;

/** The conversation of the main window (`HeldConversation.tsx`), loaded when the user starts one. */
export function ConversationHost(props: Omit<HeldConversationProps, 'doing'>) {
  const doing = useConversing();
  const on = doing !== null;
  const [held, setHeld] = useState<{ Held: Held } | null>(null);
  useEffect(() => {
    if (!on || held) return;
    import('./HeldConversation').then(
      loaded => setHeld({ Held: loaded.default }),
      error => {
        console.error('The conversation could not be loaded:', error);
        endConversation();
        tellTrouble({ kind: 'failed', why: null });
      },
    );
  }, [on, held]);
  // Nothing is left that shows an open microphone.
  useEffect(() => endConversation, []);
  return doing && held && <held.Held doing={doing} {...props} />;
}
