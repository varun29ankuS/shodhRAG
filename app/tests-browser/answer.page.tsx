/** Draws answers with the app's own renderer, for `answerPieces.test.mjs` (served by Vite). */
import { useState } from 'react';
import { createRoot } from 'react-dom/client';
import { flushSync } from 'react-dom';
import { ThemeProvider } from '../src/contexts/ThemeContext';
import { MessageContentRenderer } from '../src/features/ask/MessageContentRenderer';
import type { MessageContentRendererProps } from '../src/features/ask/MessageContentRenderer';
import type { SearchHit } from '../src/features/ask/types';
import { FocusAnchorProvider, FocusContext } from '../src/features/focus/focusHost';
import type { FocusContextValue } from '../src/features/focus/focusHost';

export interface DrawnAnswer {
  element: HTMLElement;
  /** Draws it with these properties changed. */
  set: (change: Partial<MessageContentRendererProps>) => void;
  /** The passages opened from it, by number and by which `set` gave the handler. */
  opened: [number, number][];
  /** How often each passage's pill was drawn. */
  pills: Record<number, number>;
  remove: () => void;
}

/** As a host that makes everything new for each drawing: new sources, a new handler. */
export function drawAnswer(content: string, props: Partial<MessageContentRendererProps> = {}): DrawnAnswer {
  const element = document.createElement('div');
  element.style.width = '700px';
  document.body.append(element);
  const opened: DrawnAnswer['opened'] = [];
  const pills: DrawnAnswer['pills'] = { 1: 0, 2: 0 };
  const hits = () => [1, 2].map(number => {
    const hit = { number, sourceFile: `C:/papers/p${number}.pdf`, fileName: `p${number}.pdf`, title: `p${number}`, text: 'text', snippet: 'text', score: 1, page: null, lineRange: null };
    // Read when a pill is drawn; not enumerable, so comparing sources does not count.
    return Object.defineProperty(hit, 'url', { get: () => { pills[number] += 1; return null; } }) as unknown as SearchHit;
  });
  let draws = 0;
  const given = () => {
    draws += 1;
    const at = draws;
    return { hits: hits(), onOpenCitation: (hit: SearchHit) => { opened.push([hit.number, at]); } };
  };
  let update: (change: Partial<MessageContentRendererProps>) => void = () => undefined;
  const first: MessageContentRendererProps = { content, wide: true, flagUnknownCitations: true, ...given(), ...props };
  function Host() {
    const [shown, setShown] = useState(first);
    update = change => setShown(before => ({ ...before, ...change }));
    return <MessageContentRenderer {...shown} />;
  }
  const focus = { openFocus: () => undefined } as unknown as FocusContextValue;
  const root = createRoot(element);
  flushSync(() => root.render(
    <ThemeProvider>
      <FocusContext.Provider value={focus}>
        <FocusAnchorProvider conversationId="chat" messageId="message" enabled>
          <Host />
        </FocusAnchorProvider>
      </FocusContext.Provider>
    </ThemeProvider>,
  ));
  return {
    element,
    set: change => flushSync(() => update({ ...given(), ...change })),
    opened,
    pills,
    remove: () => { root.unmount(); element.remove(); },
  };
}
