/**
 * Esc that belongs to a control inside a panel rather than to the panel: a find field
 * (`role="search"`) or an element that cancels itself on Esc (`data-esc-local`: an
 * editor, the PDF viewer while it is in snippet mode). The panel's own Esc handler
 * leaves such a key to it. No imports: unit-tested under Node.
 */

export const ESC_LOCAL_SELECTOR = '[role="search"], [data-esc-local]';

interface ClosestTarget {
  closest(selector: string): unknown;
}

interface Container<T> {
  contains(node: T | null): boolean;
}

/** Whether Esc on `target` is handled by a control inside `container`. */
export function escapeStaysLocal<T extends ClosestTarget>(target: T | null, container: Container<T> | null): boolean {
  if (!target || !container || !container.contains(target)) return false;
  return target.closest(ESC_LOCAL_SELECTOR) !== null;
}

/**
 * Whether Esc on `target` belongs to another dialog than `container`: the target is
 * outside it and inside some `[role="dialog"]` (the feedback dialog, the Instructions
 * popover, the palette, over the source preview). That dialog closes, not this one.
 */
export function insideOtherDialog<T extends ClosestTarget>(target: T | null, container: Container<T> | null): boolean {
  if (!target) return false;
  if (container && container.contains(target)) return false;
  return target.closest('[role="dialog"]') !== null;
}

/**
 * Whether a key in the PDF viewer leaves snippet mode: Esc while snipping (or drawing
 * a rectangle), also when a focus pop-out already marked it handled (the viewer is
 * `data-esc-local` while snipping), except in the find bar, which closes itself.
 */
export function leavesSnippetMode(input: { key: string; snipping: boolean; inFindBar: boolean }): boolean {
  return input.key === 'Escape' && input.snipping && !input.inFindBar;
}

export type VoiceEscapeAction = 'ignore' | 'quiet' | 'quiet-and-take';

export interface VoiceEscapeInput {
  key: string;
  /** Something before marked the key handled. */
  handled: boolean;
  /** An answer or a voice's sample is being said. */
  speaking: boolean;
  /** It is heard at this moment, and not between two sentences. */
  heard?: boolean;
  /** The key is in a dialog, or a control that cancels itself on Esc. */
  elsewhere: boolean;
  /** An answer is being written in the chat: the next Esc stops it, or denies what it asks. */
  live: boolean;
}

/**
 * What Esc does to the voice: it goes quiet. The key is used up by that, except when nothing
 * is heard while an answer is written: then the same key also reaches the chat.
 */
export function voiceEscape(input: VoiceEscapeInput): VoiceEscapeAction {
  if (input.key !== 'Escape' || input.handled || !input.speaking || input.elsewhere) return 'ignore';
  return input.live && !input.heard ? 'quiet' : 'quiet-and-take';
}

/** Where Esc closes or cancels what the user is in: a menu, a list that is open, a dialog over the page. */
const ESC_CLOSES_SELECTOR = `[role="menu"], [role="alertdialog"], [role="dialog"][aria-modal="true"], [role="combobox"][aria-expanded="true"], [aria-haspopup][aria-expanded="true"], ${ESC_LOCAL_SELECTOR}`;

/** Whether Esc on `target` is not for the conversation that is on, which any other Esc ends. */
export function escapeIsElsewhere(target: ClosestTarget | null): boolean {
  return target !== null && target.closest(ESC_CLOSES_SELECTOR) !== null;
}

/** A trigger whose dialog is open (the Instructions button while its popover shows). */
export const OPEN_DIALOG_TRIGGER_SELECTOR = '[aria-expanded="true"][aria-haspopup="dialog"]';

/** Whether Esc on `target` belongs to the dialog of an open trigger it is (or is inside). */
export function onOpenDialogTrigger(target: ClosestTarget | null): boolean {
  return target !== null && target.closest(OPEN_DIALOG_TRIGGER_SELECTOR) !== null;
}

export type InstructionsEscapeAction = 'ignore' | 'cancel-edit' | 'close';

export interface InstructionsEscapeInput {
  key: string;
  /** Something before marked the key handled. */
  handled: boolean;
  /** An instruction is being edited. */
  editing: boolean;
  /** The key is in another dialog on top (see `insideOtherDialog`). */
  inOtherDialog: boolean;
}

/**
 * What Esc does while the Instructions popover is open, wherever focus is: it cancels an
 * edit first, else closes the popover. Keys another dialog or handler owns are left alone.
 */
export function instructionsEscape(input: InstructionsEscapeInput): InstructionsEscapeAction {
  if (input.key !== 'Escape' || input.handled || input.inOtherDialog) return 'ignore';
  return input.editing ? 'cancel-edit' : 'close';
}
