/**
 * Whether the user put the focus where it is, by a press or with Tab. A page that opens, or a
 * prompt that comes, may put it on a button: during a conversation Space and Enter are for
 * talking then, and press nothing nobody chose.
 */
export class PlacedFocus {
  private moving = false;
  private mine: EventTarget | null = null;

  /** The user moves the focus now, until {@link moved}. */
  moves(): void {
    this.moving = true;
  }

  moved(): void {
    this.moving = false;
  }

  /** The focus came to `target`. */
  came(target: EventTarget | null): void {
    this.mine = this.moving ? target : null;
  }

  /** The user is in `target`: they press it, or type in it. */
  taken(target: EventTarget | null): void {
    this.mine = target;
  }

  byUser(target: EventTarget | null): boolean {
    return target !== null && this.mine === target;
  }
}

export type KeyHere = 'interrupt' | 'nothing' | 'pass';

export interface KeyOn {
  key: string;
  /** It types text. `words`: in a message box that holds some, which Enter sends. */
  field: 'words' | 'other' | null;
  /** Nothing has the focus, or a part of the conversation has it. */
  free: boolean;
  /** The user put the focus there. */
  byUser: boolean;
  speaking: boolean;
}

/** What Space or Enter does during a conversation. */
export function keyInConversation({ key, field, free, byUser, speaking }: KeyOn): KeyHere {
  if (key === ' ') {
    if (field !== null) return 'pass';
    if (speaking && (free || !byUser)) return 'interrupt';
    return free || byUser ? 'pass' : 'nothing';
  }
  if (key === 'Enter') return free || byUser || field === 'words' ? 'pass' : 'nothing';
  return 'pass';
}
