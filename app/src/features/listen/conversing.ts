/**
 * The conversation there is, for those who must know of it: the voice, the message box and
 * whatever ends it. What runs it is loaded when the user starts one (`conversation.ts`).
 */
import { useSyncExternalStore } from 'react';

/** `waits`: words are in the box, or a question is on screen, and it takes the user's click. */
export type Doing = 'opening' | 'listening' | 'thinking' | 'speaking' | 'waits';

export interface Talk {
  end: () => void;
  /** Shodh stops speaking and listens. */
  interrupt: () => void;
  /** Hears how loud the user is, from 0 to 1. */
  onLevel: (hear: (level: number) => void) => () => void;
}

/** One conversation, from the press that starts it. */
export interface Place {
  /** It was not ended meanwhile. */
  open: () => boolean;
  run: (talk: Talk) => void;
  /** Null: it is over. */
  show: (doing: Doing | null) => void;
}

let doing: Doing | null = null;
let talk: Talk | null = null;
let place: Place | null = null;
const listeners = new Set<() => void>();

function show(next: Doing | null): void {
  if (next === doing) return;
  doing = next;
  for (const listener of [...listeners]) listener();
}

/** A new conversation, in place of the one before. */
export function openConversation(): Place {
  endConversation();
  const mine: Place = {
    open: () => place === mine,
    run: next => {
      if (place === mine) talk = next;
    },
    show: next => {
      if (place !== mine) return;
      if (next === null) {
        place = null;
        talk = null;
      }
      show(next);
    },
  };
  place = mine;
  show('opening');
  return mine;
}

/** Ends it, whoever asks: the microphone closes and Shodh goes quiet. */
export function endConversation(): void {
  if (talk) talk.end();
  else place?.show(null);
}

export const conversationTalk = (): Talk | null => talk;

/** What the conversation is doing, or null when there is none. */
export function useConversing(): Doing | null {
  return useSyncExternalStore(
    listener => {
      listeners.add(listener);
      return () => { listeners.delete(listener); };
    },
    () => doing,
  );
}
