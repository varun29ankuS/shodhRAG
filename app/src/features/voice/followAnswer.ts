/**
 * "Speak answers": which answer is spoken as it is written. Only one whose beginning was seen
 * in the open chat, never one found half written after a switch, and never again once the
 * user made it quiet. Pure (`app/tests/followAnswer.test.ts`).
 */
export interface FollowInput {
  /** The chat that is shown. */
  conversationId: string | null;
  /** Its newest answer, if its last message is one. */
  answer: { key: string; status: 'live' | 'stopping' | 'done' | 'stopped'; text: string } | null;
  /** The voice is there, "Speak answers" is on and the window can be seen. */
  speaks: boolean;
  /** What is being said now. */
  sayingKey: string | null;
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
  | { kind: 'update'; key: string; text: string; finished: boolean };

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
      else if (answer.text.trim() !== '') {
        acts.push({ kind: 'begin', key, text: answer.text, finished });
        following = { key, phase: 'begun' };
      }
      if (finished) following = null;
    }
  }

  return { state: { conversationId, lastKey: answer?.key ?? before.lastKey, following }, acts };
}
