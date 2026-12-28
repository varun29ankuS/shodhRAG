/**
 * Space held down, where nothing has the focus, is talked into; pressed briefly it scrolls, as
 * it always did. The browser would scroll as soon as it goes down, so it is kept from that, and
 * a short press is carried out when it is let go.
 *
 * Pure: `app/tests/holdSpace.test.ts`.
 */

/** Held this long, it was not meant to scroll. */
export const HOLD_MS = 250;

export interface HoldPorts {
  begin: () => void;
  /** It was let go after being held. */
  end: () => void;
  /** It can never be let go now: the window lost the keyboard. */
  drop: () => void;
  scroll: () => void;
  after: (ms: number, run: () => void) => () => void;
}

export class HoldSpace {
  private readonly ports: HoldPorts;
  private state: 'up' | 'pressed' | 'held' = 'up';
  private stop: (() => void) | null = null;

  constructor(ports: HoldPorts) {
    this.ports = ports;
  }

  /** It is down, and every key event of it is ours until it is let go. */
  get down(): boolean {
    return this.state !== 'up';
  }

  press(): void {
    if (this.down) return;
    this.state = 'pressed';
    this.stop = this.ports.after(HOLD_MS, () => {
      this.state = 'held';
      this.ports.begin();
    });
  }

  release(): void {
    const { state } = this;
    this.reset();
    if (state === 'pressed') this.ports.scroll();
    else if (state === 'held') this.ports.end();
  }

  leave(): void {
    const { state } = this;
    this.reset();
    if (state === 'held') this.ports.drop();
  }

  private reset(): void {
    this.stop?.();
    this.stop = null;
    this.state = 'up';
  }
}
