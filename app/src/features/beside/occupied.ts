/**
 * Whether the user has their hands full: Shodh waits then, and looks again once they are free.
 */
import { FOCUS_OVERLAY_SELECTOR } from '../focus/focusDom';

/** Typed this short a time ago, the user is typing. */
export const TYPING_MS = 6000;

const OPEN = `[role="dialog"], [role="alertdialog"], [role="menu"], [role="listbox"], ${FOCUS_OVERLAY_SELECTOR}`;

let typed = -Infinity;
let down = false;

/** When a key last wrote in a field (`performance.now()`). */
export const typedAt = () => typed;

/** Notes the time of what is typed, and whether a button is held (a drag, a selection). */
export function watchTyping(): () => void {
  const onInput = () => {
    typed = performance.now();
  };
  const onDown = () => {
    down = true;
  };
  const onUp = () => {
    down = false;
  };
  const options = { capture: true, passive: true } as const;
  window.addEventListener('input', onInput, options);
  window.addEventListener('pointerdown', onDown, options);
  for (const type of ['pointerup', 'pointercancel', 'dragend', 'blur'] as const) window.addEventListener(type, onUp, options);
  return () => {
    window.removeEventListener('input', onInput, options);
    window.removeEventListener('pointerdown', onDown, options);
    for (const type of ['pointerup', 'pointercancel', 'dragend', 'blur'] as const) window.removeEventListener(type, onUp, options);
  };
}

/** A button is held, or a dialog, a menu or something at full size is open. Shodh's own bubble is none. */
export function busyNow(): boolean {
  if (down || document.fullscreenElement) return true;
  return [...document.querySelectorAll<HTMLElement>(OPEN)].some(element => !element.closest('.beside-bubble') && element.checkVisibility({ visibilityProperty: true }));
}

/**
 * Calls `look` once something happened after which the hands may be free: a key or a button let
 * go, the focus moved, something at the top of the page opened or closed. Until then nothing runs.
 */
export function onceFree(look: () => void): () => void {
  let timer: number | null = null;
  const soon = () => {
    timer ??= window.setTimeout(() => {
      stop();
      look();
    }, 120);
  };
  const types = ['pointerup', 'pointercancel', 'dragend', 'keyup', 'focusout', 'fullscreenchange', 'visibilitychange'] as const;
  const layers = new MutationObserver(soon);
  layers.observe(document.body, { childList: true });
  for (const type of types) window.addEventListener(type, soon, { capture: true, passive: true });
  function stop(): void {
    if (timer !== null) window.clearTimeout(timer);
    timer = null;
    layers.disconnect();
    for (const type of types) window.removeEventListener(type, soon, { capture: true });
  }
  return stop;
}
