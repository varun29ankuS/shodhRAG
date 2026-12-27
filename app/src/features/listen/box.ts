/**
 * What becomes of spoken words in a message box, and what the box shows meanwhile.
 *
 * Pure: `app/tests/listenBox.test.ts`.
 */
import type { Phase } from './take.ts';

/** `before` with `words` after it. */
export function joined(before: string, words: string): string {
  return before === '' || /\s$/.test(before) ? before + words : `${before} ${words}`;
}

export interface Going {
  /** What was in the box before the words. */
  before: string;
  /** Nothing can be sent from the box now. */
  blocked: boolean;
  /** Something waits for the user's yes there: a step of the answer, or what the words reply to. */
  asks: boolean;
}

/**
 * Whether spoken words go by themselves. Not into a question that takes a yes: that takes a
 * press. And not with words that were typed: whether those were finished only the user knows.
 */
export function goByThemselves({ before, blocked, asks }: Going): boolean {
  return before.trim() === '' && !blocked && !asks;
}

export type TakeKey = 'ignore' | 'cancel' | 'edit';

/**
 * What a key does to a take: Esc ends it and nothing else. While the words are about to go,
 * any key that works on them keeps them there; Enter sends them at once.
 */
export function keyInTake(phase: Phase, { key, composing, inBox }: { key: string; composing: boolean; inBox: boolean }): TakeKey {
  if (phase === 'idle' || composing) return 'ignore';
  if (key === 'Escape') return 'cancel';
  return phase === 'sending' && inBox && !['Enter', 'Shift', 'Control', 'Alt', 'Meta'].includes(key) ? 'edit' : 'ignore';
}
