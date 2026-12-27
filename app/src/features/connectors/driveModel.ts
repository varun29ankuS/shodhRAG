/**
 * Google Drive, from the status the backend sends (`app/src-tauri/src/connectors/drive.rs`):
 * words and rules. Pure, so `node --test` loads it (`app/tests/driveConnector.test.ts`).
 */
import type { Pill } from './slackModel.ts';
import { tr } from '../../i18n/tr.ts';

export const DRIVE_STATUS_EVENT = 'connectors-drive-status';

/** A folder, or a shared drive whole; everything inside comes along. */
export interface Place {
  kind: 'folder' | 'drive';
  id: string;
  name: string;
  /** The shared drive a folder is in. */
  drive: string | null;
}

export type Choice = { is: 'everything' } | { is: 'places'; places: Place[] };

/** Where choosing starts. */
export interface Places {
  mine: Place;
  shared: Place[];
  drives: Place[];
}

export type Stage = 'localOnly' | 'signingIn' | 'notSignedIn' | 'reconnect' | 'choose' | 'connected';

export interface Counts {
  files: number;
  read: number;
  skipped: number;
  failed: number;
  waiting: number;
}

/** A file that is not in the Library, and why. */
export interface Trouble {
  name: string;
  source: string;
  reason: string;
}

export interface DriveStatus {
  /** Whether this copy of Shodh has a Google Drive at all. */
  available: boolean;
  stage: Stage;
  account: { name: string; email: string } | null;
  signInError: string | null;
  choice: Choice | null;
  counts: Counts;
  updated: string | null;
  progress: { done: number; total: number; title: string } | null;
  problem: string | null;
  trouble: Trouble[];
  /** Chosen places that are not in Drive any more, by name. */
  gone: string[];
  /** Disconnected here, and Google was not told. */
  stillAllowed: boolean;
  connectionsUrl: string;
}

export function filesText(count: number): string {
  return count === 1 ? tr('connectors.drive.filesOne') : tr('connectors.drive.filesMany', { count: count.toLocaleString() });
}

export function drivePill(status: DriveStatus): Pill {
  const team = status.account?.email ?? null;
  const pill = (kind: Pill['kind'], tone: Pill['tone'], label: string): Pill => ({ kind, tone, label, reason: null, team });
  switch (status.stage) {
    case 'localOnly':
      return pill('attention', 'neutral', tr('connectors.page.localOnly'));
    case 'signingIn':
      return pill('connecting', 'active', tr('connectors.drive.signingIn'));
    case 'notSignedIn':
      return pill('not_connected', 'neutral', tr('connectors.drive.notConnected'));
    case 'reconnect':
      return pill('attention', 'warning', tr('connectors.drive.reconnect'));
    case 'choose':
      return pill('attention', 'warning', tr('connectors.drive.nothingChosen'));
    case 'connected':
      if (status.progress) return pill('connected', 'ok', tr('connectors.drive.syncing'));
      if (status.problem) return pill('attention', 'warning', tr('connectors.drive.notSynced'));
      return pill('connected', 'ok', tr('connectors.drive.connected'));
  }
}

export function driveTileAction(status: DriveStatus): 'Connect' | 'Manage' {
  return status.account ? 'Manage' : 'Connect';
}

/** Every file that is not in the Library, also beyond those listed. */
export function troubleCount({ skipped, failed }: Counts): number {
  return skipped + failed;
}

// ── Choosing ────────────────────────────────────────────────────────

export function placeKey({ kind, id }: Pick<Place, 'kind' | 'id'>): string {
  return `${kind}:${id}`;
}

/** For each folder seen while choosing, the place it is in: by {@link placeKey}. */
export type Parents = Readonly<Record<string, string>>;

/** The places `key` is in, nearest first. */
function above(parents: Parents, key: string): string[] {
  const line: string[] = [];
  let at: string | undefined = parents[key];
  while (at !== undefined && at !== key && !line.includes(at)) {
    line.push(at);
    at = parents[at];
  }
  return line;
}

/** Whether `place` is inside a chosen one: it comes along, and cannot be left out alone. */
export function comesAlong(chosen: readonly Place[], parents: Parents, place: Place): boolean {
  const line = above(parents, placeKey(place));
  return chosen.some(c => line.includes(placeKey(c)));
}

/** `chosen` with `place` added, and those inside it left to it, or with `place` taken out. */
export function toggled(chosen: readonly Place[], parents: Parents, place: Place): Place[] {
  const key = placeKey(place);
  if (chosen.some(c => placeKey(c) === key)) return chosen.filter(c => placeKey(c) !== key);
  return [...chosen.filter(c => !above(parents, placeKey(c)).includes(key)), place];
}

/** The choice as it is sent; `null` while nothing is chosen. */
export function choiceOf(everything: boolean, chosen: readonly Place[]): Choice | null {
  if (everything) return { is: 'everything' };
  return chosen.length > 0 ? { is: 'places', places: [...chosen] } : null;
}
