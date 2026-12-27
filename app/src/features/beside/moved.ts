/**
 * Hears when `element` is somewhere else in the window, whatever moved it: a font that came
 * late, a line above it that grew. The window is cut down to the part of it that shows; as soon
 * as less of it is in there, it moved. Nothing runs while it stays. A row its list cuts off is
 * not heard moving further into that list, which scrolling the list tells.
 */
export function onMoved(element: HTMLElement, moved: () => void): () => void {
  let observer: IntersectionObserver | null = null;
  /** Where it was when that was last told: a page slides in by less than a pixel at a time. */
  let told = element.getBoundingClientRect();
  const stop = () => {
    observer?.disconnect();
    observer = null;
  };
  /** `part`: what shows of it while it stays, and how much of the whole that is. */
  const watch = (part: { box: DOMRectReadOnly; share: number }) => {
    stop();
    const { box, share } = part;
    if (box.width === 0 || box.height === 0) return;
    const { clientWidth, clientHeight } = document.documentElement;
    const inset = [box.top, clientWidth - box.right, clientHeight - box.bottom, box.left].map(edge => `${-Math.floor(edge)}px`).join(' ');
    let first = true;
    observer = new IntersectionObserver(entries => {
      const { intersectionRatio: shows, intersectionRect } = entries[entries.length - 1];
      const was = first;
      first = false;
      const now = element.getBoundingClientRect();
      const stays = Math.abs(now.top - told.top) < 0.5 && Math.abs(now.left - told.left) < 0.5;
      if (stays && Math.abs(shows - share) < 0.005) return;
      if (!stays) told = now;
      watch(stays ? { box: intersectionRect, share: shows } : { box: now, share: 1 });
      // Where it was, but a list now cuts off more of it: that is news too.
      if (!stays || !was) moved();
      // A little under it: the browser rounds it, and would take what shows now for less already.
    }, { rootMargin: inset, threshold: share * 0.99 });
    observer.observe(element);
  };
  watch({ box: told, share: 1 });
  return stop;
}
