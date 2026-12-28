/**
 * What talking with Shodh needs, downloaded together: the model that listens and, if it is
 * missing, the voice that answers. One after the other, so that Stop stops both.
 *
 * Pure: the downloads are ports (`app/tests/listenDownload.test.ts`).
 */
export type Part = 'listening' | 'voice';

export interface PartPorts {
  install: () => Promise<void>;
  stop: () => Promise<void>;
}

/** Rust's `INSTALL_STOPPED` and `INSTALL_IN_PROGRESS`. */
const STOPPED = 'install_stopped';
const IN_PROGRESS = 'install_in_progress';
/** How Rust's `DOWNLOADS_OFF` begins. */
const LOCAL_ONLY = 'Local-only mode is on';

export interface DownloadState {
  /** What is being downloaded now. */
  part: Part | null;
  /** What was asked for, in order. */
  parts: readonly Part[];
  problem: 'localOnly' | 'failed' | null;
}

const NONE: DownloadState = { part: null, parts: [], problem: null };

export class Download {
  private readonly ports: Record<Part, PartPorts>;
  private state: DownloadState = NONE;
  private stopped = false;
  private readonly listeners = new Set<() => void>();

  constructor(ports: Record<Part, PartPorts>) {
    this.ports = ports;
  }

  readonly get = (): DownloadState => this.state;

  readonly subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener);
    return () => { this.listeners.delete(listener); };
  };

  private show(next: DownloadState): void {
    this.state = next;
    for (const listener of [...this.listeners]) listener();
  }

  /** Downloads `parts`; asked again while it runs, it goes on. */
  async run(parts: readonly Part[]): Promise<void> {
    if (this.state.part !== null) return;
    this.stopped = false;
    let problem: DownloadState['problem'] = null;
    for (const part of parts) {
      this.show({ part, parts, problem: null });
      try {
        await this.ports[part].install();
      } catch (error) {
        const said = String(error);
        if (said === STOPPED) break;
        // Begun in Settings: it is on its way.
        if (said === IN_PROGRESS) continue;
        console.error(`Downloading what ${part === 'voice' ? 'speaks' : 'listens'} failed:`, error);
        problem = said.includes(LOCAL_ONLY) ? 'localOnly' : 'failed';
        break;
      }
      if (this.stopped) break;
    }
    this.show({ part: null, parts, problem });
  }

  /** Stops what runs, and what would come after it. What arrived is kept. */
  async stop(): Promise<void> {
    const { part } = this.state;
    if (part === null) return;
    this.stopped = true;
    await this.ports[part].stop();
  }
}

export interface PartSize {
  installed: boolean;
  presentBytes: number;
  totalBytes: number;
}

/** How much of `sizes` is there, in whole percent. All of it only when all is installed. */
export function percentOf(sizes: readonly PartSize[]): number {
  const total = sizes.reduce((sum, size) => sum + size.totalBytes, 0);
  if (total === 0) return 0;
  const present = sizes.reduce((sum, size) => sum + (size.installed ? size.totalBytes : Math.min(size.presentBytes, size.totalBytes)), 0);
  const percent = Math.floor((present / total) * 100);
  return sizes.every(size => size.installed) ? 100 : Math.min(99, percent);
}

export const megabytes = (bytes: number): number => Math.round(bytes / 1_000_000);
