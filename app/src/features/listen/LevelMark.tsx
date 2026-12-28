import React, { useEffect, useRef } from 'react';
import { takes } from './listen';

/** Bars on each side of the middle one. */
const SIDE = 2;
/** The height of a bar when it is still. */
const STILL = 0.24;

/**
 * How loud the user is: the middle bar is now, the ones beside it a moment ago. It follows the
 * microphone alone, and stands still with reduced motion.
 */
export function LevelMark() {
  const bars = useRef<HTMLSpanElement>(null);
  useEffect(() => {
    const still = window.matchMedia('(prefers-reduced-motion: reduce)');
    const last = Array.from({ length: SIDE + 1 }, () => 0);
    return takes.onLevel(level => {
      if (still.matches) return;
      last.unshift(level);
      last.length = SIDE + 1;
      [...(bars.current?.children ?? [])].forEach((bar, i) => {
        const away = Math.abs(i - SIDE);
        (bar as HTMLElement).style.transform = `scaleY(${STILL + (1 - STILL) * last[away] * (1 - 0.18 * away)})`;
      });
    });
  }, []);
  return (
    <span ref={bars} aria-hidden="true" data-testid="listen-level" className="listen-level">
      {Array.from({ length: 2 * SIDE + 1 }, (_, i) => <span key={i} style={{ transform: `scaleY(${STILL})` }} />)}
    </span>
  );
}
