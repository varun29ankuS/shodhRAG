import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { notify } from '../../lib/notify';
import type { CLEAR_OF_BOX } from '../../lib/notify';
import { announce } from '../../lib/announcer';
import { tr } from '../../i18n/tr';
import { typingActivity } from '../../lib/navigationGate';
import { answerAloud, openVoiceSettings } from '../voice/voice';
import { goByThemselves, joined, keyInTake } from '../listen/box';
import { endConversation, offerConversation } from '../listen/conversing';
import { CAN_LISTEN, takes, useTake } from '../listen/listen';
import type { Listener, Phase, Trouble } from '../listen/take';

export interface VoiceBox {
  text: string;
  setText: (text: string) => void;
  /** The chat the words are for: they never go to another. */
  chat: string | null;
  /** Nothing can be sent now. */
  blocked: boolean;
  /** Something waits for the user's yes here: spoken words then stay in the box. */
  asks: boolean;
  /** Sends what is in the box, as its button does. */
  send: () => void;
  /** Where listening is offered when it is missing: at the box, or in Settings where the box is in another window. */
  offer: 'here' | 'settings';
}

export interface VoiceInput {
  supported: boolean;
  phase: Phase;
  /** The microphone's button: talk, or that was all; later, drop it. */
  toggle: () => void;
  begin: () => void;
  finish: () => void;
  cancel: () => void;
  /** Listening is missing, and the user asked for it. */
  offers: boolean;
  closeOffer: () => void;
}

/** What went wrong with the microphone or the engine, in a line. */
export function tellTrouble(trouble: Exclude<Trouble, { kind: 'notInstalled' }>, position?: typeof CLEAR_OF_BOX): void {
  if (trouble.kind === 'nothing') notify.info(tr('ask.listen.nothing'), { position });
  else if (trouble.kind === 'denied') notify.warning(tr('ask.listen.denied'), { position });
  else if (trouble.kind === 'noMicrophone') notify.warning(tr('ask.listen.noMicrophone'), { position });
  else notify.error(trouble.why ?? tr('ask.listen.failed'), { position });
}

/**
 * Talking into a message box. The words appear in it when the user has finished, and are sent
 * by themselves after a moment, unless Esc, typing or another chat comes first
 * (`listen/take.ts`). They are never more than a message: no yes, and no press.
 */
export function useVoiceInput(box: VoiceBox): VoiceInput {
  const live = useRef(box);
  live.current = box;
  const [offers, setOffers] = useState(false);
  /** What the box holds while its words are about to go. */
  const written = useRef<string | null>(null);
  /** Something waited for a yes at some moment of this take, also if it is over by now. */
  const asked = useRef(false);

  const listener = useMemo<Listener>(() => ({
    words: words => {
      const { text: before, setText, blocked, asks } = live.current;
      const text = joined(before, words);
      written.current = text;
      setText(text);
      // Also when the user sends them: they asked aloud.
      answerAloud(text);
      announce(words);
      return goByThemselves({ before, blocked, asks: asks || asked.current });
    },
    send: () => {
      const { text, blocked, asks, send } = live.current;
      if (text !== written.current || !goByThemselves({ before: '', blocked, asks: asks || asked.current })) return;
      send();
    },
    trouble: (trouble: Trouble) => {
      if (trouble.kind === 'notInstalled') {
        if (live.current.offer === 'here') setOffers(true);
        else openVoiceSettings();
      } else tellTrouble(trouble);
    },
  }), []);

  const take = useTake();
  const phase: Phase = take.listener === listener ? take.phase : 'idle';
  const active = phase !== 'idle';

  const cancel = useCallback(() => {
    if (takes.get().listener === listener) takes.cancel();
  }, [listener]);
  const begin = useCallback(() => {
    if (!CAN_LISTEN) return;
    setOffers(false);
    written.current = null;
    asked.current = false;
    endConversation();
    offerConversation(false);
    takes.begin(listener);
  }, [listener]);
  const finish = useCallback(() => {
    if (takes.get().listener === listener) takes.finish();
  }, [listener]);
  const toggle = useCallback(() => {
    const now = takes.get();
    if (now.listener !== listener) begin();
    else if (now.phase === 'listening') takes.finish();
    else takes.cancel();
  }, [listener, begin]);

  useEffect(() => {
    if (active && box.asks) asked.current = true;
  }, [active, box.asks]);

  // Another chat, or no box any more.
  useEffect(() => cancel, [cancel, box.chat]);

  // Changed by anyone, here or in the floating chat: the words are being worked on.
  useEffect(() => {
    if (phase === 'sending' && box.text !== written.current) cancel();
  }, [phase, box.text, cancel]);

  // Talking to the box is typing in it: the assistant's moves wait (lib/navigationGate).
  useEffect(() => {
    if (!active) return undefined;
    typingActivity.setDictating(true);
    return () => typingActivity.setDictating(false);
  }, [active]);

  // First of all who hear a key: Esc here closes no bubble, denies no step and stops no answer.
  useEffect(() => {
    if (!active) return undefined;
    const inField = (target: EventTarget | null) => target instanceof Element && target.closest('textarea, input, [contenteditable="true"]') !== null;
    const onKeyDown = (event: KeyboardEvent) => {
      const does = keyInTake(phase, { key: event.key, composing: event.isComposing, inBox: inField(event.target) });
      if (does === 'ignore') return;
      cancel();
      if (does === 'edit') return;
      event.preventDefault();
      event.stopImmediatePropagation();
    };
    const onPointerDown = (event: PointerEvent) => {
      if (phase === 'sending' && inField(event.target)) cancel();
    };
    window.addEventListener('keydown', onKeyDown, true);
    window.addEventListener('pointerdown', onPointerDown, true);
    return () => {
      window.removeEventListener('keydown', onKeyDown, true);
      window.removeEventListener('pointerdown', onPointerDown, true);
    };
  }, [active, phase, cancel]);

  const closeOffer = useCallback(() => setOffers(false), []);
  return { supported: CAN_LISTEN, phase, toggle, begin, finish, cancel, offers, closeOffer };
}
