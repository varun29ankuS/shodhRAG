import { useEffect, useRef } from 'react';
import { HoldSpace } from './holdSpace';

/** What Space scrolls, of a page of this height. */
const PAGE = 0.875;

/** What Space scrolls in the browser: around the last press, what can still go down. */
function scrollerAt(from: Element | null): Element | null {
  for (let element = from; element; element = element.parentElement) {
    if (element.scrollTop + element.clientHeight >= element.scrollHeight - 1) continue;
    if (element === document.scrollingElement || /auto|scroll/.test(getComputedStyle(element).overflowY)) return element;
  }
  return document.scrollingElement;
}

interface Hold {
  /** Whether Space can be talked into now. */
  ready: () => boolean;
  begin: () => void;
  end: () => void;
  drop: () => void;
}

/** Talking while Space is held, wherever nothing has the focus. */
export function useHoldSpace(hold: Hold): void {
  const live = useRef(hold);
  live.current = hold;
  useEffect(() => {
    let pressedOn: Element | null = null;
    const space = new HoldSpace({
      begin: () => live.current.begin(),
      end: () => live.current.end(),
      drop: () => live.current.drop(),
      scroll: () => {
        const scroller = scrollerAt(pressedOn?.isConnected ? pressedOn : null);
        const still = window.matchMedia('(prefers-reduced-motion: reduce)').matches;
        scroller?.scrollBy({ top: scroller.clientHeight * PAGE, behavior: still ? 'auto' : 'smooth' });
      },
      after: (ms, run) => {
        const timer = window.setTimeout(run, ms);
        return () => window.clearTimeout(timer);
      },
    });
    const take = (event: KeyboardEvent) => {
      event.preventDefault();
      event.stopImmediatePropagation();
    };
    const onDown = (event: KeyboardEvent) => {
      if (event.key !== ' ' || event.repeat || event.defaultPrevented || event.isComposing) return;
      if (event.ctrlKey || event.metaKey || event.altKey || event.shiftKey) return;
      if (document.activeElement !== null && document.activeElement !== document.body) return;
      if (!live.current.ready()) return;
      event.preventDefault();
      space.press();
    };
    // First of all, wherever the focus went meanwhile: it types nothing and presses nothing.
    const onAny = (event: KeyboardEvent) => {
      if (event.key !== ' ' || !space.down) return;
      take(event);
      if (event.type === 'keyup') space.release();
    };
    const onPointer = (event: PointerEvent) => {
      pressedOn = event.target instanceof Element ? event.target : null;
    };
    const onLeave = () => space.leave();
    window.addEventListener('keydown', onAny, true);
    window.addEventListener('keyup', onAny, true);
    window.addEventListener('keydown', onDown);
    window.addEventListener('pointerdown', onPointer, { capture: true, passive: true });
    window.addEventListener('blur', onLeave);
    return () => {
      window.removeEventListener('keydown', onAny, true);
      window.removeEventListener('keyup', onAny, true);
      window.removeEventListener('keydown', onDown);
      window.removeEventListener('pointerdown', onPointer, { capture: true });
      window.removeEventListener('blur', onLeave);
      space.leave();
    };
  }, []);
}
