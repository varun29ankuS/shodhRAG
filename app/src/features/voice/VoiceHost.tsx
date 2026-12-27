import { useEffect, useRef, useState } from 'react';
import { listen } from '@tauri-apps/api/event';
import { onAppSettingsChanged } from '../../lib/appSettings';
import { ESC_LOCAL_SELECTOR, insideOtherDialog, voiceEscape } from '../../lib/escapeScope';
import { answerText, isLive, pendingApproval } from '../agent/reducer';
import type { TranscriptState } from '../agent/reducer';
import { useChatSession } from '../ask/ChatSessionContext';
import { useTake } from '../listen/listen';
import { FOLLOW_START, aloudFor, followAnswer, saidSince, unfollow } from './followAnswer';
import type { Aloud, FollowInput } from './followAnswer';
import {
  VOICE_CHANGED_EVENT, VOICE_QUIET_EVENT, refreshVoiceStatus, speech, speechKey, spokenAnswered, spokenWords, useSpeech, useVoiceStatus,
} from './voice';

/** A clock that jumped this much means that the computer slept. */
const SLEPT_MS = 10_000;

function statusOf(transcript: TranscriptState): 'live' | 'stopping' | 'done' | 'stopped' {
  if (isLive(transcript)) return transcript.interrupting ? 'stopping' : 'live';
  return transcript.status === 'completed' ? 'done' : 'stopped';
}

function useVisible(): boolean {
  const [visible, setVisible] = useState(() => document.visibilityState === 'visible');
  useEffect(() => {
    const onChange = () => setVisible(document.visibilityState === 'visible');
    document.addEventListener('visibilitychange', onChange);
    return () => document.removeEventListener('visibilitychange', onChange);
  }, []);
  return visible;
}

/** What was said into the answer, in order. */
const steersOf = (transcript: TranscriptState) => transcript.blocks.flatMap(block => (block.kind === 'steer' ? [block.text] : []));

/**
 * Runs the voice in the main window: speaks the open chat's new answers when the user wants
 * that or asked aloud, and makes it quiet when the user turns to something else, presses Esc, or is gone.
 */
export function VoiceHost(): null {
  const { messages, activeConversationId } = useChatSession();
  const status = useVoiceStatus();
  const { key: sayingKey } = useSpeech();
  const visible = useVisible();
  const follow = useRef(FOLLOW_START);
  const aloudRef = useRef<Aloud | null>(null);

  const last = messages[messages.length - 1];
  const transcript = last?.role === 'assistant' ? last.transcript ?? null : null;
  const answerKey = last && transcript ? speechKey(last) : null;
  const live = transcript !== null && isLive(transcript);
  const asks = live && transcript !== null && pendingApproval(transcript) !== null;

  const question = messages[messages.length - 2]?.content ?? '';

  useEffect(() => {
    const text = transcript ? answerText(transcript) : '';
    const asked = aloudFor({
      words: spokenWords(),
      answer: transcript && answerKey ? { key: answerKey, live, question, steers: steersOf(transcript), text } : null,
      lastKey: follow.current.lastKey,
    });
    if (asked) {
      spokenAnswered();
      aloudRef.current = asked === 'other' ? null : asked;
    }
    // For as long as it is written, not only when it was found.
    const aloud = aloudRef.current?.key === answerKey ? aloudRef.current : null;
    const input: FollowInput = {
      conversationId: activeConversationId,
      answer: transcript && answerKey ? { key: answerKey, status: statusOf(transcript), text: saidSince(text, aloud?.before ?? '') } : null,
      speaks: visible && status !== null && status.installed && (status.speakAnswers || aloud !== null),
      sayingKey,
      again: asked !== null && asked !== 'other',
    };
    const { state, acts } = followAnswer(follow.current, input);
    follow.current = state;
    for (const act of acts) {
      if (act.kind === 'quiet') speech.quiet();
      else if (act.kind === 'begin') speech.begin({ key: act.key, text: act.text, finished: act.finished, voice: status?.voice ?? 'priya' });
      else speech.update(act.key, act.text, act.finished);
    }
  }, [activeConversationId, transcript, answerKey, live, question, visible, status, sayingKey]);

  // While it waits for the user's decision, nothing new is said over the question; nor into the
  // microphone while the user talks.
  const talks = useTake().phase !== 'idle';
  useEffect(() => speech.hold(asks || talks), [asks, talks]);

  // Never in the background.
  useEffect(() => {
    if (!visible) speech.quiet();
  }, [visible]);

  useEffect(() => {
    const refresh = () => {
      refreshVoiceStatus().catch(error => console.error('The voice was not read:', error));
    };
    refresh();
    const unsubscribe = onAppSettingsChanged(refresh);
    const heard = [listen(VOICE_CHANGED_EVENT, refresh), listen(VOICE_QUIET_EVENT, () => {
      follow.current = unfollow(follow.current);
      speech.quiet();
    })];
    for (const one of heard) one.catch(error => console.error('The voice is not followed:', error));
    return () => {
      unsubscribe();
      for (const one of heard) one.then(stop => stop()).catch(() => undefined);
      speech.quiet();
    };
  }, []);

  // Asleep: what was being said does not go on when the computer wakes.
  const speaking = sayingKey !== null;
  useEffect(() => {
    if (!speaking) return;
    let seen = Date.now();
    const timer = window.setInterval(() => {
      const now = Date.now();
      if (now - seen > SLEPT_MS) speech.quiet();
      seen = now;
    }, 1_000);
    return () => window.clearInterval(timer);
  }, [speaking]);

  useEffect(() => {
    if (!speaking) return;
    const onKeyDown = (e: KeyboardEvent) => {
      const target = e.target instanceof Element ? e.target : null;
      const action = voiceEscape({
        key: e.key,
        handled: e.defaultPrevented,
        speaking: true,
        elsewhere: target?.closest(ESC_LOCAL_SELECTOR) != null || insideOtherDialog(target, null),
        live,
      });
      if (action === 'ignore') return;
      if (action === 'quiet-and-take') e.preventDefault();
      speech.quiet();
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [speaking, live]);

  return null;
}
