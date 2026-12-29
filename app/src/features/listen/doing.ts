/**
 * What a conversation is doing. `waits`: words are in the box, or a question is on screen, and
 * it takes the user's click. Pure: the floating chat over the preview is told this and no more.
 */
export const DOINGS = ['opening', 'listening', 'thinking', 'speaking', 'waits'] as const;
export type Doing = typeof DOINGS[number];
