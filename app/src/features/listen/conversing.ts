/**
 * The conversation there is, for those who must know of it: the voice, the message boxes, the
 * bubble and whatever ends it. `ask/ConversationHost.tsx` runs it, over every page, and is
 * loaded when the user starts one.
 */
import { createContext, useContext, useLayoutEffect, useSyncExternalStore } from 'react';
import type { Doing } from './doing';

export type { Doing };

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
/** What listens, or what speaks, is missing, and the user asked for it. */
let offers = false;
/** Shodh's bubble asks something that takes a yes. */
let asksInBubble = false;
const listeners = new Set<() => void>();

function changed(): void {
  for (const listener of [...listeners]) listener();
}

function show(next: Doing | null): void {
  if (next === doing) return;
  doing = next;
  changed();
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

/** The button, in Ask and in the floating chat: start one, or end it. */
export function toggleConversation(): void {
  offerConversation(false);
  if (place) endConversation();
  else openConversation();
}

export const conversationTalk = (): Talk | null => talk;
/** The conversation that was started, for who runs it. */
export const openPlace = (): Place | null => place;
export const isConversing = (): boolean => place !== null;

export function offerConversation(on: boolean): void {
  if (offers === on) return;
  offers = on;
  changed();
}

export function bubbleAsks(on: boolean): void {
  if (asksInBubble === on) return;
  asksInBubble = on;
  changed();
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  return () => { listeners.delete(listener); };
}

/** Where the wave shows, for all to see. */
let waves = 0;

/** From a place that shows the conversation, while `shown`. */
export function useShowsConversation(shown: boolean): void {
  useLayoutEffect(() => {
    if (!shown) return undefined;
    waves += 1;
    changed();
    return () => {
      waves -= 1;
      changed();
    };
  }, [shown]);
}

export const useConversationShown = (): boolean => useSyncExternalStore(subscribe, () => waves > 0);

/** What the conversation is doing, or null when there is none. */
export const useConversing = (): Doing | null => useSyncExternalStore(subscribe, () => doing);
export const useConversationOffer = (): boolean => useSyncExternalStore(subscribe, () => offers && doing === null);
export const useBubbleAsks = (): boolean => useSyncExternalStore(subscribe, () => asksInBubble);

/** In the floating chat's own webview: whether main holds a conversation. Null elsewhere. */
export const RemoteConversation = createContext<boolean | null>(null);

/**
 * Whether a conversation is on. Esc ends it then, and an approval takes a press on its button:
 * no key is named for either anywhere else.
 */
export function useConversationOn(): boolean {
  const here = useConversing() !== null;
  return useContext(RemoteConversation) ?? here;
}
