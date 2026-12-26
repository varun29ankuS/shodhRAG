/**
 * Settings → Tools & connections, "Library sharing": the shapes of
 * `library_sharing_status` (`library_share.rs`) and what the card says.
 *
 * Pure module (no runtime imports) so it is unit-tested directly with Node
 * (`app/tests/libraryShare.test.ts`).
 */

/** Sent when sharing starts or stops, or another app asks something. */
export const LIBRARY_SHARING_CHANGED = 'library_sharing_changed';

/** The card's root, and the button that shows how to connect an app (the launch tour uses both). */
export const LIBRARY_SHARING_CARD = 'library-sharing';
export const CONNECT_BUTTON = 'data-connect-app';

/** An app that connected, by its own name for itself. */
export interface SeenApp {
  name: string;
  lastSeen: string;
}

/** How to connect one app: a command for a terminal, or (with `file`) an entry for its config file. */
export interface ConnectStep {
  id: string;
  name: string;
  text: string;
  file: string | null;
}

export interface LibrarySharingStatus {
  enabled: boolean;
  workspaces: string[];
  localOnly: boolean;
  running: boolean;
  error: string | null;
  apps: SeenApp[];
  connect: ConnectStep[];
}

/** What sharing does right now; every state has words on the card. */
export type ShareState = 'off' | 'localOnly' | 'error' | 'starting' | 'nothingPicked' | 'on';

/** `known`: the workspaces that exist (a deleted or archived one shares nothing). */
export function shareState(status: LibrarySharingStatus, known: readonly string[]): ShareState {
  if (status.localOnly) return 'localOnly';
  if (!status.enabled) return 'off';
  if (status.error) return 'error';
  if (!status.running) return 'starting';
  return status.workspaces.some(id => known.includes(id)) ? 'on' : 'nothingPicked';
}

/** The picked workspaces after a click on one of them. */
export function withWorkspace(picked: readonly string[], id: string, on: boolean): string[] {
  const others = picked.filter(other => other !== id);
  return on ? [...others, id] : others;
}
