/** Tauri commands of the Zotero connector (`connectors/zotero.rs`). */
import { invoke } from '@tauri-apps/api/core';
import { VIEW_CACHE_KEYS } from '../../lib/viewCache';
import { useConnectorStatus, type StatusSource } from './useConnectorStatus';
import { ZOTERO_STATUS_EVENT, type ChosenLibrary, type LibraryView, type ZoteroProblem, type ZoteroStatus } from './zoteroModel';

const SOURCE: StatusSource = {
  cache: VIEW_CACHE_KEYS.zoteroStatus,
  read: () => invoke<ZoteroStatus>('zotero_status'),
  event: ZOTERO_STATUS_EVENT,
};

export const useZoteroStatus = () => useConnectorStatus<ZoteroStatus>(SOURCE);

export const zoteroApi = {
  /** Rejects with a [`ZoteroProblem`]. */
  look: () => invoke<LibraryView[]>('zotero_look'),
  choose: (libraries: ChosenLibrary[]) => invoke<ZoteroStatus>('zotero_choose', { libraries }),
  /** `now`: the person asked; otherwise only when the last look is old. */
  sync: (now: boolean) => invoke<ZoteroStatus>('zotero_sync', { now }),
  startOver: () => invoke<ZoteroStatus>('zotero_start_over'),
  disconnect: () => invoke<ZoteroStatus>('zotero_disconnect'),
  open: (link: string) => invoke<void>('zotero_open', { link }),
};

/** What a failed look says, whatever it was rejected with. */
export function problemOf(error: unknown): ZoteroProblem {
  if (typeof error === 'object' && error !== null && 'kind' in error && 'text' in error) return error as ZoteroProblem;
  const text = String(error);
  return { kind: 'index', detail: text, text };
}
