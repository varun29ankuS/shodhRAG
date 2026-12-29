import { useEffect, useRef } from 'react';
import { escapeIsElsewhere } from '../../lib/escapeScope';
import { PlacedFocus, keyInConversation } from './placedFocus';

const IN_FIELD = 'textarea, input, [contenteditable="true"]';
/** The conversation's own controls: Space on them is for it. */
const CONVERSATION_PART = '[data-conversation]';
const TYPES_NOTHING = ['Enter', 'Shift', 'Control', 'Alt', 'Meta', 'Tab'];

export interface ConversationKeys {
  speaking: () => boolean;
  interrupt: () => void;
  end: () => void;
  /** The user works in a text field. */
  edit: () => void;
}

/**
 * The keys of a conversation, in the window it is held over and in the floating chat's own.
 * First of all who hear a key: Esc ends it, and denies no step and stops no answer; Space
 * while Shodh speaks makes it listen, on whatever button; and neither Space nor Enter presses what the user did
 * not put the focus on themselves (`placedFocus.ts`).
 */
export function useConversationKeys(on: boolean, keys: ConversationKeys): void {
  const latest = useRef(keys);
  latest.current = keys;
  useEffect(() => {
    if (!on) return undefined;
    const focus = new PlacedFocus();
    focus.taken(document.activeElement);
    /** The key that went down for the conversation: it presses nothing until it is let go. */
    let down: string | null = null;
    let timer: number | undefined;
    const element = (event: Event) => (event.target instanceof Element ? event.target : null);
    const take = (event: KeyboardEvent) => {
      event.preventDefault();
      event.stopImmediatePropagation();
    };
    const moves = () => {
      focus.moves();
      window.clearTimeout(timer);
      timer = window.setTimeout(() => focus.moved());
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.isComposing) return;
      const target = element(event);
      if (event.key === down) {
        take(event);
        return;
      }
      if (event.key === 'Tab') moves();
      if (event.key === 'Escape') {
        if (event.defaultPrevented || escapeIsElsewhere(target)) return;
        take(event);
        latest.current.end();
        return;
      }
      const field = target?.closest(IN_FIELD) ?? null;
      const does = keyInConversation({
        key: event.key,
        field: field === null ? null : field instanceof HTMLTextAreaElement && field.value.trim() !== '' ? 'words' : 'other',
        free: !target || target === document.body || target.closest(CONVERSATION_PART) !== null,
        byUser: focus.byUser(target),
        speaking: latest.current.speaking(),
      });
      if (does !== 'pass') {
        down = event.key;
        take(event);
        if (does === 'interrupt') latest.current.interrupt();
      } else if (field && !TYPES_NOTHING.includes(event.key)) {
        focus.taken(target);
        latest.current.edit();
      }
    };
    const onKeyUp = (event: KeyboardEvent) => {
      if (event.key !== down) return;
      down = null;
      take(event);
    };
    const onPointerDown = (event: PointerEvent) => {
      moves();
      focus.taken(element(event)?.closest(`button, a, [tabindex], ${IN_FIELD}`) ?? null);
      if (element(event)?.closest(IN_FIELD)) latest.current.edit();
    };
    const onFocus = (event: FocusEvent) => focus.came(event.target);
    window.addEventListener('keydown', onKeyDown, true);
    window.addEventListener('keyup', onKeyUp, true);
    window.addEventListener('pointerdown', onPointerDown, true);
    window.addEventListener('mousedown', moves, true);
    window.addEventListener('focusin', onFocus, true);
    return () => {
      window.clearTimeout(timer);
      window.removeEventListener('keydown', onKeyDown, true);
      window.removeEventListener('keyup', onKeyUp, true);
      window.removeEventListener('pointerdown', onPointerDown, true);
      window.removeEventListener('mousedown', moves, true);
      window.removeEventListener('focusin', onFocus, true);
    };
  }, [on]);
}
