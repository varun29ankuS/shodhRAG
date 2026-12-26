import React, { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react';
import { tr } from '../../i18n/tr';
import { cn } from '../../lib/utils';
import { announce } from '../../lib/announcer';
import { insideOtherDialog } from '../../lib/escapeScope';
import { ASSISTANT_HERE_ATTRIBUTE, highlightElement } from '../../lib/agentHighlight';
import { VIEW_TAB_LABELS } from '../../lib/viewTabs';
import type { ViewTab } from '../../lib/viewTabs';
import { cardTop, stopAt, TOUR_STOPS } from './tour';

const FOCUS_RING = 'focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring';
/** From the sidebar's item to the card. */
const GAP_PX = 14;

export interface Tour {
  /** The stop shown, or null when there is no tour. */
  stop: number | null;
  start: () => void;
  go: (stop: number) => void;
  end: () => void;
}

/** The tour's place. It follows the user: to another stop's view, or away, which ends it. */
export function useWelcomeTour(view: ViewTab, open: (view: ViewTab) => void): Tour {
  const [stop, setStop] = useState<number | null>(null);
  const go = useCallback((next: number) => {
    setStop(next);
    open(TOUR_STOPS[next].view);
  }, [open]);
  const start = useCallback(() => go(0), [go]);
  const end = useCallback(() => setStop(null), []);
  useEffect(() => {
    setStop(current => (current === null || TOUR_STOPS[current].view === view ? current : stopAt(view)));
  }, [view]);
  return { stop, start, go, end };
}

/** Shodh beside the sidebar's item of the view it has just opened, saying what it is. */
export function WelcomeTour({ tour }: { tour: Tour }) {
  return tour.stop === null ? null : <TourCard stop={tour.stop} go={tour.go} end={tour.end} />;
}

function TourCard({ stop, go, end }: { stop: number; go: (stop: number) => void; end: () => void }) {
  const cardRef = useRef<HTMLDivElement>(null);
  const nextRef = useRef<HTMLButtonElement>(null);
  const [place, setPlace] = useState<{ x: number; y: number; arrow: number } | null>(null);
  // It appears in its place, and glides from there to the next.
  const first = useRef<number | null>(stop);
  if (first.current !== stop) first.current = null;
  const { view, text } = TOUR_STOPS[stop];
  const last = stop === TOUR_STOPS.length - 1;

  useLayoutEffect(() => {
    const item = document.querySelector<HTMLElement>(`[data-nav-view="${view}"]`);
    const card = cardRef.current;
    if (!item || !card) {
      end();
      return undefined;
    }
    const measure = () => {
      const box = item.getBoundingClientRect();
      const y = cardTop(box, card.offsetHeight, window.innerHeight);
      setPlace({ x: box.right + GAP_PX, y, arrow: box.top + box.height / 2 - y });
    };
    measure();
    highlightElement(item);
    // The sidebar folds and the window changes size while the card is shown.
    const sizes = new ResizeObserver(measure);
    sizes.observe(item);
    sizes.observe(card);
    window.addEventListener('resize', measure);
    return () => {
      sizes.disconnect();
      window.removeEventListener('resize', measure);
      // One item is pointed at, also when the user goes on quickly.
      item.removeAttribute(ASSISTANT_HERE_ATTRIBUTE);
    };
  }, [view, end]);

  useEffect(() => {
    announce(`${VIEW_TAB_LABELS[view]}. ${text()}`);
    nextRef.current?.focus();
  }, [view, text]);

  const finish = () => {
    end();
    // The tour's last words: ask me anything.
    document.getElementById('ask-composer-input')?.focus();
  };

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key !== 'Escape' || e.defaultPrevented) return;
      if (insideOtherDialog<Element>(e.target instanceof Element ? e.target : null, cardRef.current)) return;
      e.preventDefault();
      end();
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [end]);

  return (
    <div
      ref={cardRef}
      role="dialog"
      aria-label={tr('ask.welcomeCard.showAround')}
      data-testid="welcome-tour"
      className={cn(
        'fixed start-0 top-0 z-[70] w-[300px] rounded-xl border border-shodh-border-strong bg-shodh-surface shadow-xl',
        first.current === null && 'transition-transform duration-panel ease-standard',
      )}
      style={place ? { transform: `translate(${place.x}px, ${place.y}px)` } : { visibility: 'hidden' }}
    >
      {place && (
        <span
          aria-hidden="true"
          className="absolute -start-[6px] w-2.5 h-2.5 rotate-45 border-s border-b border-shodh-border-strong bg-shodh-surface"
          style={{ top: place.arrow - 5 }}
        />
      )}
      <div className="flex items-start gap-3 p-4">
        <img src="/shodh_logo_nobackground.svg" alt="" aria-hidden="true" className="w-8 h-8 shrink-0" />
        <div className="flex flex-col gap-0.5">
          <h2 className="m-0 text-body font-semibold text-shodh-text">{VIEW_TAB_LABELS[view]}</h2>
          <p className="m-0 text-small text-shodh-text-secondary">{text()}</p>
        </div>
      </div>
      <div className="flex items-center gap-2 px-4 pb-3">
        <span className="me-auto text-caption text-shodh-text-faint tabular-nums">{`${stop + 1} / ${TOUR_STOPS.length}`}</span>
        {!last && (
          <button
            type="button"
            onClick={end}
            className={cn('h-8 px-2.5 rounded-lg text-small text-shodh-text-secondary hover:bg-shodh-raised hover:text-shodh-text transition-colors duration-micro', FOCUS_RING)}
          >
            {tr('shell.welcomeTour.skip')}
          </button>
        )}
        <button
          ref={nextRef}
          type="button"
          onClick={() => (last ? finish() : go(stop + 1))}
          className={cn('h-8 px-3 rounded-lg bg-shodh-accent text-shodh-on-accent text-small font-semibold hover:bg-shodh-accent-hover transition-colors duration-micro', FOCUS_RING)}
        >
          {last ? tr('shell.welcomeTour.start') : tr('shell.welcomeTour.next')}
        </button>
      </div>
    </div>
  );
}
