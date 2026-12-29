/**
 * The message box the user is at, in Ask or in Shodh's bubble: a conversation sends through it,
 * with what it adds (Ask's workspace, what the bubble was about) and what blocks it. Without
 * one it sends as the floating chat does.
 */
import { useLayoutEffect, useRef, useSyncExternalStore } from 'react';

export interface MessageBox {
  blocked: boolean;
  send: () => void;
}

let box: MessageBox | null = null;
const listeners = new Set<() => void>();

function put(next: MessageBox | null): void {
  const told = next?.blocked !== box?.blocked;
  box = next;
  if (told) for (const listener of [...listeners]) listener();
}

export const boxOnScreen = (): MessageBox | null => box;

/** From a message box, while it is `there`. */
export function useAsBoxOnScreen(there: boolean, blocked: boolean, send: () => void): void {
  const latest = useRef(send);
  useLayoutEffect(() => {
    latest.current = send;
  }, [send]);
  useLayoutEffect(() => {
    if (!there) return undefined;
    const mine: MessageBox = { blocked, send: () => latest.current() };
    put(mine);
    return () => {
      if (box === mine) put(null);
    };
  }, [there, blocked]);
}

/** Whether the box on screen is blocked; null where there is none. */
export function useBoxBlocked(): boolean | null {
  return useSyncExternalStore(
    listener => {
      listeners.add(listener);
      return () => { listeners.delete(listener); };
    },
    () => box?.blocked ?? null,
  );
}
