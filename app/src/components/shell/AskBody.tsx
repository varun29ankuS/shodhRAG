import React, { useLayoutEffect, useRef, useState } from 'react';
import { cn } from '../../lib/utils';
import { AskMotion } from './askMotion';
import { AskThoughts } from './AskThoughts';
import { AskVoice } from './AskVoice';

/** The elephant, whole, as in the sidebar. */
export const ASK_LOGO = '/shodh_logo_nobackground.svg';

interface AskBodyProps {
  open: boolean;
  /** The view under it: another one may leave another corner free. */
  view: string;
  /** Closed, one signal: thoughts rise (`thinking`), sound leaves it (`speaking`), or its edge asks for the user (`asks`). */
  signal: 'none' | 'thinking' | 'speaking' | 'asks';
  /** The open chat's size, where there is room. */
  width: number;
  height: number;
  face: React.ReactNode;
  panel: React.ReactNode;
}

/**
 * The floating chat in the page: one box that is the closed button or the open chat, and
 * everything between. Open, the button's face is hidden at once; closed, the chat is not
 * there at all. Between the two the chat is only shown through the box: it takes no key or
 * click while it closes. `AskMotion` moves the box and picks its corner.
 */
export function AskBody({ open, view, signal, width, height, face, panel }: AskBodyProps) {
  const frameRef = useRef<HTMLDivElement>(null);
  const faceRef = useRef<HTMLDivElement>(null);
  const logoRef = useRef<HTMLImageElement>(null);
  const panelRef = useRef<HTMLDivElement>(null);
  const motionRef = useRef<AskMotion | null>(null);
  /** The chat is there: open, or still closing. */
  const [shown, setShown] = useState(open);
  if (open && !shown) setShown(true);

  useLayoutEffect(() => {
    if (!frameRef.current || !faceRef.current || !logoRef.current) return;
    const motion = new AskMotion({
      frame: frameRef.current,
      face: faceRef.current,
      logo: logoRef.current,
      panel: () => panelRef.current,
      full: { w: width, h: height },
      onRest: setShown,
    }, open);
    motionRef.current = motion;
    return () => {
      motion.dispose();
      motionRef.current = null;
    };
  }, [width, height]);
  useLayoutEffect(() => motionRef.current?.turn(open), [open]);
  useLayoutEffect(() => motionRef.current?.arrive(), [view]);

  return (
    <div ref={frameRef} data-ask-body={open ? 'open' : 'closed'} className="ask-frame ask-fade-in z-40">
      <div className={cn('ask-box bg-shodh-surface', open ? 'ask-box-open' : 'ask-box-closed')}>
        <div ref={faceRef} className={cn('ask-face', open && 'invisible')}>{face}</div>
        {shown && <div ref={panelRef} className="ask-panel" inert={!open}>{panel}</div>}
        <img ref={logoRef} src={ASK_LOGO} alt="" aria-hidden="true" draggable={false} data-mail-home="" className="ask-logo" />
        <span className={cn('ask-edge', !open && signal === 'asks' && 'ask-edge-asks')} aria-hidden="true" />
      </div>
      {!shown && signal === 'thinking' && <AskThoughts />}
      {!shown && signal === 'speaking' && <AskVoice />}
    </div>
  );
}
