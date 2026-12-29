/**
 * A yes counts only for a prompt the person could have seen. When one prompt is answered
 * the next one takes its place, so the second click of a double click, or a key already
 * on its way down, would answer a question nobody read. A no always counts.
 */

/** Longer than a double click (500 ms by default on Windows). */
export const APPROVAL_SETTLE_MS = 700;

export class ApprovalGuard {
  private readonly askedAt = new Map<string, number>();
  private answeredAt = Number.NEGATIVE_INFINITY;

  private readonly now: () => number;

  constructor(now: () => number = () => performance.now()) {
    this.now = now;
  }

  /** The step `id` asks the person now. */
  asked(id: string): void {
    this.askedAt.set(id, this.now());
  }

  /**
   * Whether an answer to `id` counts. One that does starts the wait for the prompt that
   * comes next; a yes that comes too soon changes nothing, and the prompt stays.
   */
  answer(id: string, approved: boolean): boolean {
    const now = this.now();
    if (approved) {
      const since = Math.max(this.answeredAt, this.askedAt.get(id) ?? Number.NEGATIVE_INFINITY);
      if (now - since < APPROVAL_SETTLE_MS) return false;
    }
    this.askedAt.delete(id);
    this.answeredAt = now;
    return true;
  }

  /**
   * The same for one answer to all of `ids`. A yes counts for all of them or for none: with
   * one among them that only just came, the list is not the one the person read.
   */
  answerAll(ids: readonly string[], approved: boolean): boolean {
    const now = this.now();
    if (approved) {
      const since = Math.max(this.answeredAt, ...ids.map(id => this.askedAt.get(id) ?? Number.NEGATIVE_INFINITY));
      if (now - since < APPROVAL_SETTLE_MS) return false;
    }
    for (const id of ids) this.askedAt.delete(id);
    this.answeredAt = now;
    return true;
  }
}

/** One for the window: its chat, side chats and Inbox can each put a prompt under the pointer. */
export const approvalGuard = new ApprovalGuard();
