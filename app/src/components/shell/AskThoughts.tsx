import React, { useLayoutEffect, useRef } from 'react';

/** The elephant's head, inside the button. */
const HEAD = { x: 24, y: 14 };
/** A thought every 1.15 s; each has 2.3 s, so two sets take turns. */
const SETS = [0, 1.15];
/** Each thought is three beads, large to small, one after the other. */
const BEADS = [{ r: 2, after: 0 }, { r: 1.6, after: 0.11 }, { r: 1.1, after: 0.22 }];
const RADIUS = 20;

/** The button's outline from above the head, clockwise or the other way round. */
function outline(width: number, height: number, clockwise: boolean): string {
  const [w, h, r] = [width - 1, height - 1, RADIUS - 0.5];
  const start = HEAD.x + 2;
  const arc = (x: number, y: number) => `A${r} ${r} 0 0 ${clockwise ? 1 : 0} ${x} ${y}`;
  return clockwise
    ? `M${start} 1H${w - r}${arc(w - r, h)}H${r + 1}${arc(r + 1, 1)}H${start}`
    : `M${start} 1H${r + 1}${arc(r + 1, h)}H${w - r}${arc(w - r, 1)}H${start}`;
}

/**
 * Thinking: small thoughts rise from the elephant's head, and as each crosses the button's
 * edge light runs both ways round it. The elephant itself stays still. CSS moves it all
 * (`.ask-thought`, `.ask-light`); with reduced motion only the lit outline is left.
 */
export function AskThoughts() {
  const ref = useRef<SVGSVGElement>(null);
  useLayoutEffect(() => {
    const svg = ref.current;
    if (!svg) return;
    const draw = () => {
      const { clientWidth, clientHeight } = svg.parentElement ?? svg;
      svg.querySelectorAll('path').forEach(path => path.setAttribute('d', outline(clientWidth, clientHeight, path.dataset.way !== 'back')));
    };
    draw();
    const observer = new ResizeObserver(draw);
    observer.observe(svg);
    return () => observer.disconnect();
  }, []);
  return (
    <svg ref={ref} data-ask-thoughts="" className="ask-thoughts" aria-hidden="true">
      <path className="ask-lit" />
      {SETS.map(set => (
        <React.Fragment key={set}>
          {(['on', 'back'] as const).map(way => (
            <React.Fragment key={way}>
              <path data-way={way} pathLength={100} className="ask-light" style={{ animationDelay: `${set + 0.42}s` }} />
              <path data-way={way} pathLength={100} className="ask-light ask-light-head" style={{ animationDelay: `${set + 0.42}s` }} />
            </React.Fragment>
          ))}
          {BEADS.map(({ r, after }) => (
            <circle key={after} cx={HEAD.x} cy={HEAD.y} r={r} className="ask-thought" style={{ animationDelay: `${set + after}s` }} />
          ))}
        </React.Fragment>
      ))}
    </svg>
  );
}
