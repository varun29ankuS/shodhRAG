import React, { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react';
import { tr } from '../../i18n/tr';
import { cn } from '../../lib/utils';
import { announce } from '../../lib/announcer';
import { insideOtherDialog } from '../../lib/escapeScope';
import { ASSISTANT_HERE_ATTRIBUTE, highlightElement } from '../../lib/agentHighlight';
import { VIEW_TAB_LABELS } from '../../lib/viewTabs';
import type { ViewTab } from '../../lib/viewTabs';
import { cardPlace, stopAt, TOUR_STOPS } from './tour';

const FOCUS_RING = 'focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring';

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

/** Shodh low in the view it has just opened, saying what it is; the sidebar's item is ringed. */
export function WelcomeTour({ tour }: { tour: Tour }) {
  return tour.stop === null ? null : <TourCard stop={tour.stop} go={tour.go} end={tour.end} />;
}

function TourCard({ stop, go, end }: { stop: number; go: (stop: number) => void; end: () => void }) {
  const cardRef = useRef<HTMLDivElement>(null);
  const nextRef = useRef<HTMLButtonElement>(null);
  const [place, setPlace] = useState<{ x: number; y: number } | null>(null);
  // It appears in its place, and glides from there to the next.
  const first = useRef<number | null>(stop);
  if (first.current !== stop) first.current = null;
  const { view, text } = TOUR_STOPS[stop];
  const last = stop === TOUR_STOPS.length - 1;

  useLayoutEffect(() => {
    const item = document.querySelector<HTMLElement>(`[data-nav-view="${view}"]`);
    const page = document.getElementById('main-content');
    const card = cardRef.current;
    if (!item || !page || !card) {
      end();
      return undefined;
    }
    const measure = () => {
      const box = view === 'ask' ? page.querySelector('[data-testid="ask-composer-dock"]') : null;
      const next = cardPlace(
        page.getBoundingClientRect(),
        { width: card.offsetWidth, height: card.offsetHeight },
        window.innerHeight,
        box ? box.getBoundingClientRect().top : null,
      );
      setPlace(now => (now && now.x === next.x && now.y === next.y ? now : next));
    };
    measure();
    highlightElement(item);
    // The sidebar folds and the window changes size while the card is shown.
    const sizes = new ResizeObserver(measure);
    sizes.observe(page);
    sizes.observe(card);
    window.addEventListener('resize', measure);
    // Ask's box comes with its view, after the card.
    const parts = new MutationObserver(measure);
    if (view === 'ask') parts.observe(page, { childList: true, subtree: true });
    return () => {
      sizes.disconnect();
      parts.disconnect();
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
