/**
 * "Speak answers": which answer is spoken as it is written. Only one whose beginning was seen
 * in the open chat, never one found half written after a switch, and never again once the
 * user made it quiet. An answer to words the user spoke is spoken whatever the setting says
 * (`aloudFor`). Until its first words come, short lines about the work are said in its turn
 * (`narration.ts`). Pure (`app/tests/followAnswer.test.ts`).
 */
import type { Line } from './speech';

export interface FollowInput {
  /** The chat that is shown. */
  conversationId: string | null;
  /** Its newest answer, if its last message is one. */
  answer: { key: string; status: 'live' | 'stopping' | 'done' | 'stopped'; text: string } | null;
  /** The voice is there, "Speak answers" is on and the window can be seen. */
  speaks: boolean;
  /** What is being said now. */
  sayingKey: string | null;
  /** The user just talked into the answer while it was written: what it says from here on is new. */
  again?: boolean;
  /** What to say about the work while the answer has no words. */
  line?: Line | null;
}

export interface FollowState {
  conversationId: string | null;
  /** The newest answer seen, spoken or not. */
  lastKey: string | null;
  /** `waiting`: its first words are not there yet. */
  following: { key: string; phase: 'waiting' | 'begun' } | null;
}

export type FollowAct =
  | { kind: 'quiet' }
  | { kind: 'begin'; key: string; text: string; finished: boolean }
  | { kind: 'update'; key: string; text: string; finished: boolean }
  | { kind: 'line'; key: string; line: Line };

export const FOLLOW_START: FollowState = { conversationId: null, lastKey: null, following: null };

/** Told to be quiet (the window went away): the answer being followed stays unspoken. */
export function unfollow(state: FollowState): FollowState {
  return { ...state, following: null };
}

export function followAnswer(before: FollowState, input: FollowInput): { state: FollowState; acts: FollowAct[] } {
  const acts: FollowAct[] = [];
  const { answer, conversationId } = input;
  let following = before.following;
  let sayingKey = input.sayingKey;
  const silence = () => {
    if (sayingKey !== null) acts.push({ kind: 'quiet' });
    sayingKey = null;
    following = null;
  };

  if (conversationId !== before.conversationId) silence();
  const isNew = answer !== null && answer.status === 'live' && answer.key !== before.lastKey;
  if (isNew) {
    // A new question: whatever was said before it stops.
    silence();
    if (input.speaks && answer.text.trim() === '') following = { key: answer.key, phase: 'waiting' };
  } else if (input.again && input.speaks && answer?.status === 'live') {
    silence();
    following = { key: answer.key, phase: 'waiting' };
  }

  if (following) {
    const { key, phase } = following;
    if (phase === 'begun' && sayingKey !== key) {
      // The user made it quiet, or listens to something else.
      following = null;
    } else if (!input.speaks || !answer || answer.key !== key || answer.status === 'stopping' || answer.status === 'stopped') {
      if (sayingKey === key) silence();
      following = null;
    } else if (phase === 'waiting' && sayingKey !== null) {
      following = null;
    } else {
      const finished = answer.status === 'done';
      if (phase === 'begun') acts.push({ kind: 'update', key, text: answer.text, finished });
      else if (answer.text.trim() !== '' || (input.line && !finished)) {
        acts.push({ kind: 'begin', key, text: answer.text, finished });
        following = { key, phase: 'begun' };
      }
      if (input.line && !finished) acts.push({ kind: 'line', key, line: input.line });
      if (finished) following = null;
    }
  }

  return { state: { conversationId, lastKey: answer?.key ?? before.lastKey, following }, acts };
}

/** The answer to words the user spoke. */
export interface Aloud {
  key: string;
  /** What it had said before they were spoken. */
  before: string;
}

export interface Spoken {
  /** The words the user spoke that were sent last, until their answer is found. */
  words: string | null;
  /** The newest answer: its key, its question, what was said into it, and its text so far. */
  answer: { key: string; live: boolean; question: string; steers: readonly string[]; text: string } | null;
  /** The newest answer seen before. */
  lastKey: string | null;
}

/** The answer to the words that were spoken, once it is there; `null`: not yet; `'other'`: something else was asked. */
export function aloudFor({ words, answer, lastKey }: Spoken): Aloud | 'other' | null {
  if (words === null || !answer || !answer.live) return null;
  if (answer.key !== lastKey) return answer.question.trim() === words.trim() ? { key: answer.key, before: '' } : 'other';
  // Into a running answer the words go with what they answer before them.
  return answer.steers.some(steer => steer.trim().endsWith(words.trim())) ? { key: answer.key, before: answer.text } : null;
}

/** What an answer says after the user spoke into it. Rewritten meanwhile, it is all new. */
export function saidSince(text: string, before: string): string {
  return text.startsWith(before) ? text.slice(before.length) : text;
}
