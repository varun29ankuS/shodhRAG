import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { CLEAR_OF_BOX, notify } from '../../lib/notify';
import { announce } from '../../lib/announcer';
import { tr } from '../../i18n/tr';
import { typingActivity } from '../../lib/navigationGate';
import { answerAloud, refreshVoiceStatus, speech, voiceStatus } from '../voice/voice';
import type { Conversation, Partner, TalkBox } from '../listen/conversation';
import { conversationTalk, endConversation, openConversation, useConversing } from '../listen/conversing';
import type { Doing, Place } from '../listen/conversing';
import { CAN_LISTEN, listeningStatus, refreshListeningStatus, takes } from '../listen/listen';
import type { Trouble } from '../listen/take';
import { tellTrouble } from './useVoiceInput';

export interface ConversationBox extends Omit<TalkBox, 'settled'> {
  setText: (text: string) => void;
  /** The chat it is held in: another one ends it. */
  chat: string | null;
  /** Sends what is in the box, as its button does. */
  send: () => void;
}

export interface ConversationInput {
  supported: boolean;
  /** Null: there is none. */
  doing: Doing | null;
  /** The button: start one, or end it. */
  toggle: () => void;
  /** What listens, or what speaks, is missing, and the user asked for it. */
  offers: boolean;
  closeOffer: () => void;
}

const IN_FIELD = 'textarea, input, [contenteditable="true"]';
/** The conversation's own controls: Space on them is for it. */
export const CONVERSATION_PART = 'data-conversation';

/**
 * A conversation in Ask's message box (`listen/conversation.ts`). Its words are never more
 * than a message, sent as the box's own button sends it.
 */
export function useConversation(box: ConversationBox): ConversationInput {
  const live = useRef(box);
  live.current = box;
  const [offers, setOffers] = useState(false);
  const held = useRef<Conversation | null>(null);
  /** What the box held when it was written into, until it holds something else. */
  const replaced = useRef<string | null>(null);
  if (replaced.current !== null && box.text !== replaced.current) replaced.current = null;

  const tell = useCallback((trouble: Trouble | 'silence' | null) => {
    held.current = null;
    if (trouble === 'silence') notify.info(tr('ask.talk.ended'), { position: CLEAR_OF_BOX });
    else if (trouble?.kind === 'notInstalled') setOffers(true);
    else if (trouble) tellTrouble(trouble, CLEAR_OF_BOX);
  }, []);

  const partner = useMemo<Partner>(() => ({
    read: () => {
      const { text, blocked, starting, asks, busy } = live.current;
      return { text, settled: replaced.current === null, blocked, starting, asks, busy };
    },
    write: (text, words) => {
      replaced.current = live.current.text;
      live.current.setText(text);
      answerAloud(text);
      announce(words);
    },
    send: () => live.current.send(),
    over: tell,
  }), [tell]);

  const doing = useConversing();
  const on = doing !== null;

  const start = useCallback(async (place: Place) => {
    try {
      const [{ converse }] = await Promise.all([import('../listen/converse'), refreshListeningStatus(), refreshVoiceStatus()]);
      if (!place.open()) return;
      if (!listeningStatus()?.installed || !voiceStatus()?.installed) {
        place.show(null);
        setOffers(true);
        return;
      }
      replaced.current = null;
      held.current = converse(place, partner);
    } catch (error) {
      console.error('The conversation did not start:', error);
      if (!place.open()) return;
      place.show(null);
      tell({ kind: 'failed', why: null });
    }
  }, [partner, tell]);

  const toggle = useCallback(() => {
    if (on) {
      endConversation();
      return;
    }
    setOffers(false);
    takes.cancel();
    speech.quiet();
    void start(openConversation());
  }, [on, start]);

  const { text, blocked, starting, asks, busy, chat } = box;
  useEffect(() => held.current?.look(), [text, blocked, starting, asks, busy]);

  // Another chat, or no box any more.
  useEffect(() => () => endConversation(), [chat]);

  // Talking is typing: the assistant's moves to other pages wait, or one would end this.
  useEffect(() => {
    if (!on) return undefined;
    typingActivity.setDictating(true);
    return () => typingActivity.setDictating(false);
  }, [on]);

  // First of all who hear a key: Esc here denies no step and stops no answer.
  useEffect(() => {
    if (!on) return undefined;
    /** Space went down for the voice: it presses nothing until it is let go. */
    let space = false;
    const element = (event: Event) => (event.target instanceof Element ? event.target : null);
    const take = (event: KeyboardEvent) => {
      event.preventDefault();
      event.stopImmediatePropagation();
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.isComposing) return;
      const target = element(event);
      if (event.key === 'Escape') {
        take(event);
        endConversation();
      } else if (event.key === ' ' && space) take(event);
      else if (event.key === ' ' && speech.get().phase === 'speaking' && (!target || target === document.body || target.closest(`[${CONVERSATION_PART}]`))) {
        space = true;
        take(event);
        conversationTalk()?.interrupt();
      } else if (target?.closest(IN_FIELD) && !['Enter', 'Shift', 'Control', 'Alt', 'Meta'].includes(event.key)) held.current?.edit();
    };
    const onKeyUp = (event: KeyboardEvent) => {
      if (event.key !== ' ' || !space) return;
      space = false;
      take(event);
    };
    const onPointerDown = (event: PointerEvent) => {
      if (element(event)?.closest(IN_FIELD)) held.current?.edit();
    };
    window.addEventListener('keydown', onKeyDown, true);
    window.addEventListener('keyup', onKeyUp, true);
    window.addEventListener('pointerdown', onPointerDown, true);
    return () => {
      window.removeEventListener('keydown', onKeyDown, true);
      window.removeEventListener('keyup', onKeyUp, true);
      window.removeEventListener('pointerdown', onPointerDown, true);
    };
  }, [on]);

  const closeOffer = useCallback(() => setOffers(false), []);
  return { supported: CAN_LISTEN, doing, toggle, offers: offers && !on, closeOffer };
}
