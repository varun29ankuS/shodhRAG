/**
 * The emails the user sent from this window with a click on "Send": where the click was, and
 * how each went. It only watches: what is sent, and whether, is decided by `approvalGuard`
 * and the backend, which know nothing of it.
 *
 * No React, no DOM (`app/tests/outbox.test.ts`).
 */
import { SEND_TOOL, mailOutcome } from './mailOutcome.ts';
import type { Outcome } from './mailOutcome.ts';
import type { TranscriptStep } from './reducer';

export interface PressedBox {
  x: number;
  y: number;
  w: number;
  h: number;
}

/** An email on its way, or how it went. */
export type Mail = {
  id: string;
  conversationId: string;
  from: PressedBox;
  /** The draft it is: sent again after a failure, it is the same message. */
  draftId: string | null;
  /** How it went is not from the backend, which may say yet. */
  guess?: boolean;
} & ({ phase: 'sending' } | Outcome);

export interface OutboxState {
  /** An email waits for the user's yes: what shows it leaving can be fetched. */
  expecting: boolean;
  mails: readonly Mail[];
}

/** The draft an `email_send` step is about. */
function draftOf(args: unknown): string | null {
  const id = typeof args === 'object' && args !== null ? (args as { draft_id?: unknown }).draft_id : null;
  return typeof id === 'string' && id.length > 0 ? id : null;
}

/** "Sent" shows this long. */
export const SENT_SHOWN_MS = 4000;

export class Outbox {
  private state: OutboxState = { expecting: false, mails: [] };
  private pressed: PressedBox | null = null;
  private readonly listeners = new Set<() => void>();

  readonly subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  };

  readonly read = (): OutboxState => this.state;

  private set(next: Partial<OutboxState>): void {
    this.state = { ...this.state, ...next };
    this.listeners.forEach(listener => listener());
  }

  /** A prompt that sends an email is on screen. */
  expect(): void {
    if (!this.state.expecting) this.set({ expecting: true });
  }

  /** Runs `yes` as the answer of a click on the button at `box`. */
  answer(box: PressedBox, yes: () => void): void {
    this.pressed = box;
    try {
      yes();
    } finally {
      this.pressed = null;
    }
  }

  /**
   * The yes to `stepId` (with its `args`) was taken, and is on its way. Nothing, unless a click
   * gave it. What was said of the same message before is over; another one's failure stays.
   */
  left(stepId: string, conversationId: string, args: unknown): void {
    if (this.pressed === null) return;
    const draftId = draftOf(args);
    const mail: Mail = { id: stepId, conversationId, from: this.pressed, draftId, phase: 'sending' };
    this.pressed = null;
    this.set({ mails: [...this.state.mails.filter(m => m.id !== stepId && (draftId === null || m.draftId !== draftId)), mail] });
  }

  /** Reads how those on their way went from their answer's steps. */
  follow(steps: Readonly<Record<string, TranscriptStep>>): void {
    for (const mail of this.state.mails) {
      if (mail.phase !== 'sending' && !mail.guess) continue;
      const step = steps[mail.id];
      const outcome = step?.tool === SEND_TOOL ? mailOutcome(step) : null;
      if (outcome) this.settle(mail.id, outcome);
    }
  }

  /** The yes to `id` got no reply: it may have been taken all the same. */
  unanswered(id: string): void {
    this.settle(id, { phase: 'unsure' }, true);
  }

  private settle(id: string, outcome: Outcome, guess = false): void {
    const mail = this.state.mails.find(m => m.id === id && (m.phase === 'sending' || m.guess));
    if (!mail) return;
    const { conversationId, from, draftId } = mail;
    const settled: Mail = { id, conversationId, from, draftId, ...(guess ? { guess } : {}), ...outcome };
    this.set({ mails: this.state.mails.map(m => (m.id === id ? settled : m)) });
    if (outcome.phase === 'sent') setTimeout(() => this.dismiss(id), SENT_SHOWN_MS);
  }

  dismiss(id: string): void {
    if (this.state.mails.some(m => m.id === id)) this.set({ mails: this.state.mails.filter(m => m.id !== id) });
  }

  /** The conversation went on to another question: what was said of the last one goes. */
  moveOn(conversationId: string): void {
    const mails = this.state.mails.filter(m => m.phase === 'sending' || m.conversationId !== conversationId);
    if (mails.length !== this.state.mails.length) this.set({ mails });
  }
}

export const outbox = new Outbox();

const MATTERS: Record<Mail['phase'], number> = { notSent: 3, unsure: 2, sending: 1, sent: 0 };

/** The one to say when there is room for one: a failure before all else. */
export function foremost(mails: readonly Mail[]): Mail | null {
  return mails.reduce<Mail | null>((first, mail) => (first === null || MATTERS[mail.phase] >= MATTERS[first.phase] ? mail : first), null);
}
