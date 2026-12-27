/**
 * Hears when `element` is somewhere else in the window, whatever moved it: a font that came
 * late, a line above it that grew. The window is cut down to the element's own box; as soon as
 * less of it is in there, it moved. Nothing runs while it stays.
 */
export function onMoved(element: HTMLElement, moved: () => void): () => void {
  let observer: IntersectionObserver | null = null;
  const stop = () => {
    observer?.disconnect();
    observer = null;
  };
  /** `whole`: how much of it shows while it stays, less than all of it where a list cuts it off. */
  const watch = (whole: number) => {
    stop();
    const box = element.getBoundingClientRect();
    if (box.width === 0 || box.height === 0) return;
    const { clientWidth, clientHeight } = document.documentElement;
    const inset = [box.top, clientWidth - box.right, clientHeight - box.bottom, box.left].map(edge => `${-Math.floor(edge)}px`).join(' ');
    let first = true;
    observer = new IntersectionObserver(entries => {
      const shows = entries[entries.length - 1].intersectionRatio;
      const was = first;
      first = false;
      if (was && shows === 0) return;
      const now = element.getBoundingClientRect();
      const stays = Math.abs(now.top - box.top) < 1 && Math.abs(now.left - box.left) < 1;
      if (stays && shows === whole) return;
      watch(stays ? shows : 1);
      // Where it was, but a list now cuts off more or less of it: that is news too.
      if (!stays || !was) moved();
    }, { rootMargin: inset, threshold: Math.max(whole, Number.EPSILON) });
    observer.observe(element);
  };
  watch(1);
  return stop;
}
