import React, { useCallback, useEffect, useMemo, useRef } from 'react';
import { CLEAR_OF_BOX, notify } from '../../lib/notify';
import { announce } from '../../lib/announcer';
import { tr } from '../../i18n/tr';
import { typingActivity } from '../../lib/navigationGate';
import { answerAloud, refreshVoiceStatus, speech, voiceStatus } from '../voice/voice';
import { waitingFor } from '../voice/narration';
import type { Conversation, Partner } from '../listen/conversation';
import { conversationTalk, endConversation, offerConversation, openPlace, useBubbleAsks } from '../listen/conversing';
import type { Place } from '../listen/conversing';
import { converse } from '../listen/converse';
import type { Doing } from '../listen/doing';
import { listeningStatus, refreshListeningStatus, takes } from '../listen/listen';
import OpenMicrophone from '../listen/OpenMicrophone';
import { useConversationKeys } from '../listen/useConversationKeys';
import type { Trouble } from '../listen/take';
import { isLive } from '../agent/reducer';
import { useDraftSubmit } from '../dock/useDraftSubmit';
import { boxOnScreen, useBoxBlocked } from './boxOnScreen';
import { useChatSession } from './ChatSessionContext';
import type { OptionSource } from './sendOptions';
import { useDraft } from './useDraft';
import { tellTrouble } from './useVoiceInput';

export interface HeldConversationProps {
  doing: Doing;
  /** The Library's sources: what is said searches the included ones, as in Ask. */
  sources: readonly OptionSource[];
  /** The floating chat is a window of its own, and a part of the page is one below it. */
  layered: boolean;
}

/**
 * Runs a conversation, over every page, from when it is started until it is over: it belongs to
 * a chat, and goes on wherever Shodh or the user goes in the app. Its words go into the chat's one draft and are
 * never more than a message, sent as the box on screen sends it.
 */
export default function HeldConversation({ doing, sources, layered }: HeldConversationProps) {
  const { messages, isStreaming, steer, activeConversationId: chat, activeConversation, heldNavigation } = useChatSession();
  const [text, setText] = useDraft(chat);
  const { submit, queued, busyElsewhere } = useDraftSubmit(sources);
  const transcript = isStreaming ? messages[messages.length - 1]?.transcript ?? null : null;
  const live = transcript !== null && isLive(transcript) ? transcript : null;
  const blockedThere = useBoxBlocked();
  const askedInBubble = useBubbleAsks();
  const box = {
    text,
    setText,
    blocked: activeConversation?.source != null || (blockedThere ?? (busyElsewhere || queued.waiting)),
    starting: isStreaming && transcript?.status !== 'running',
    asks: (live !== null && waitingFor(live) !== null) || askedInBubble,
    busy: isStreaming,
    send: () => {
      const there = boxOnScreen();
      if (there) there.send();
      else if (!isStreaming) submit(text);
      else if (steer(text)) setText('');
    },
  };
  const latest = useRef(box);
  latest.current = box;
  const held = useRef<Conversation | null>(null);
  /** What the box held when it was written into, until it holds something else. */
  const replaced = useRef<string | null>(null);
  if (replaced.current !== null && text !== replaced.current) replaced.current = null;
  /** All that is in the box, when all of it was said. */
  const said = useRef<string | null>(null);

  const tell = useCallback((trouble: Trouble | 'silence' | null) => {
    held.current = null;
    if (trouble === 'silence') notify.info(tr('ask.talk.ended'), { position: CLEAR_OF_BOX });
    else if (trouble?.kind === 'notInstalled') offerConversation(true);
    else if (trouble) tellTrouble(trouble, CLEAR_OF_BOX);
  }, []);

  const partner = useMemo<Partner>(() => ({
    read: () => {
      const { text: there, blocked, starting, asks, busy } = latest.current;
      return { text: there, settled: replaced.current === null, blocked, starting, asks, busy };
    },
    write: (all, words) => {
      const before = latest.current.text;
      replaced.current = before;
      said.current = before.trim() === '' || before === said.current ? all : null;
      // Words that were said are no typing: what Shodh opens meanwhile opens.
      typingActivity.setSpoken(said.current);
      latest.current.setText(all);
      answerAloud(all);
      announce(words);
    },
    send: () => latest.current.send(),
    over: tell,
  }), [tell]);

  const start = useCallback(async (place: Place) => {
    takes.cancel();
    speech.quiet();
    try {
      await Promise.all([refreshListeningStatus(), refreshVoiceStatus()]);
      if (!place.open()) return;
      if (!listeningStatus()?.installed || !voiceStatus()?.installed) {
        place.show(null);
        offerConversation(true);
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

  const began = useRef<Place | null>(null);
  useEffect(() => {
    const place = openPlace();
    if (!place || place === began.current) return;
    began.current = place;
    void start(place);
  }, [start, doing]);

  const { blocked, starting, asks, busy } = box;
  useEffect(() => held.current?.look(), [text, blocked, starting, asks, busy]);

  // Another chat ends it. Another page of the app does not.
  const heldIn = useRef(chat);
  useEffect(() => {
    if (heldIn.current !== chat) endConversation();
  }, [chat]);

  useEffect(() => () => {
    said.current = null;
    typingActivity.setSpoken(null);
  }, []);

  useConversationKeys(true, {
    speaking: () => speech.get().phase === 'speaking',
    interrupt: () => conversationTalk()?.interrupt(),
    end: endConversation,
    edit: () => held.current?.edit(),
  });

  return <OpenMicrophone doing={doing} layered={layered} held={heldNavigation !== null} />;
}
