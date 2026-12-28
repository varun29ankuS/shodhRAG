import React, { useLayoutEffect, useRef, useState } from 'react';
import { cn } from '../../lib/utils';
import { AskMotion } from './askMotion';
import { AskHome } from './askHome';

/** The elephant, whole, as in the sidebar. */
export const ASK_LOGO = '/shodh_logo_nobackground.svg';

interface AskBodyProps {
  open: boolean;
  /** The view under it: another one may leave another corner free. */
  view: string;
  /** Where Shodh stands, for the walk. */
  home: AskHome;
  /** The open chat's size, where there is room. */
  width: number;
  height: number;
  face: React.ReactNode;
  panel: React.ReactNode;
}

/**
 * The floating chat in the page: one box that is the closed button (Shodh standing there, and
 * its words) or the open chat, and everything between. Open, the button's face is hidden at once; closed, the chat is not
 * there at all. Between the two the chat is only shown through the box: it takes no key or
 * click while it closes. `AskMotion` moves the box and picks its corner.
 */
export function AskBody({ open, view, home, width, height, face, panel }: AskBodyProps) {
  const frameRef = useRef<HTMLDivElement>(null);
  const faceRef = useRef<HTMLDivElement>(null);
  const logoRef = useRef<HTMLImageElement>(null);
  const groundRef = useRef<HTMLSpanElement>(null);
  const edgeRef = useRef<HTMLSpanElement>(null);
  const panelRef = useRef<HTMLDivElement>(null);
  const motionRef = useRef<AskMotion | null>(null);
  /** The chat is there: open, or still closing. */
  const [shown, setShown] = useState(open);
  if (open && !shown) setShown(true);

  useLayoutEffect(() => {
    if (!frameRef.current || !faceRef.current || !logoRef.current || !groundRef.current || !edgeRef.current) return;
    const motion = new AskMotion({
      frame: frameRef.current,
      face: faceRef.current,
      logo: logoRef.current,
      ground: [groundRef.current, edgeRef.current],
      home,
      panel: () => panelRef.current,
      full: { w: width, h: height },
      onRest: setShown,
    }, open);
    motionRef.current = motion;
    return () => {
      motion.dispose();
      motionRef.current = null;
    };
  }, [width, height, home]);
  useLayoutEffect(() => motionRef.current?.turn(open), [open]);
  useLayoutEffect(() => motionRef.current?.arrive(), [view]);

  return (
    <div ref={frameRef} data-ask-body={open ? 'open' : 'closed'} className="ask-frame ask-fade-in z-40">
      <span ref={groundRef} className="ask-ground bg-shodh-surface" aria-hidden="true" />
      <div className="ask-box">
        <div ref={faceRef} className={cn('ask-face', open && 'invisible')}>{face}</div>
        {shown && <div ref={panelRef} className="ask-panel" inert={!open}>{panel}</div>}
        <span ref={edgeRef} className="ask-edge" aria-hidden="true" />
      </div>
      <img ref={logoRef} src={ASK_LOGO} alt="" aria-hidden="true" draggable={false} className="ask-logo" />
    </div>
  );
}
