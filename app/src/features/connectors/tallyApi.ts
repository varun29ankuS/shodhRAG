/** Tauri commands of the Tally page (`connectors/tally.rs`). Each is the user's own action. */
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { TALLY_STATUS_EVENT, type TallyFound, type TallyStatus } from './tallyModel';

export const tallyApi = {
  /** Does not reach for Tally. */
  status: () => invoke<TallyStatus>('tally_status'),
  /** The companies open in Tally; rejects with a `TallyProblem`. */
  look: (port: number) => invoke<TallyFound>('tally_look', { port }),
  /** `companies` are ids; rejects with a `TallyProblem`. */
  connect: (port: number, companies: string[]) => invoke<TallyStatus>('tally_connect', { port, companies }),
  check: () => invoke<TallyStatus>('tally_check'),
  disconnect: () => invoke<TallyStatus>('tally_disconnect'),
};

/** Calls `handler` with every status the backend emits; returns the unsubscribe. */
export function onTallyStatus(handler: (status: TallyStatus) => void): () => void {
  let disposed = false;
  let unlisten: (() => void) | null = null;
  listen<TallyStatus>(TALLY_STATUS_EVENT, event => handler(event.payload))
    .then(stop => {
      if (disposed) stop();
      else unlisten = stop;
    })
    .catch(err => console.error(`Failed to listen for ${TALLY_STATUS_EVENT}:`, err));
  return () => {
    disposed = true;
    unlisten?.();
  };
}
