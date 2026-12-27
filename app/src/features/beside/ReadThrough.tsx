import React, { useEffect, useRef } from 'react';
import { tr } from '../../i18n/tr';

/**
 * What has to be read before the answer: whole, in its own scroll. `onSeen` hears once its end
 * was on screen; the yes waits for that, as in `EmailPrompt`.
 */
export function ReadThrough({ text, boxRef, onSeen }: { text: string; boxRef: React.RefObject<HTMLDivElement>; onSeen: () => void }) {
  const endRef = useRef<HTMLDivElement>(null);
  const seen = useRef(onSeen);
  seen.current = onSeen;
  useEffect(() => {
    if (!endRef.current) return undefined;
    const observer = new IntersectionObserver(entries => {
      if (!entries.some(entry => entry.isIntersecting)) return;
      observer.disconnect();
      seen.current();
    }, { root: boxRef.current });
    observer.observe(endRef.current);
    return () => observer.disconnect();
  }, [text, boxRef]);
  return (
    <div
      ref={boxRef}
      role="region"
      aria-label={tr('shell.beside.details')}
      tabIndex={0}
      dir="auto"
      className="[text-align:-webkit-match-parent] max-h-40 overflow-y-auto scrollbar-thin rounded-lg bg-shodh-raised px-3 py-2 text-small leading-[1.5] text-shodh-text-secondary whitespace-pre-wrap break-words focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
    >
      {text}
      <div ref={endRef} aria-hidden="true" className="h-px" />
    </div>
  );
}
