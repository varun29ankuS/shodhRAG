/**
 * Zotero, from the status the backend sends (`app/src-tauri/src/connectors/zotero.rs`):
 * words and rules. Pure, so `node --test` loads it (`app/tests/zoteroConnector.test.ts`).
 */
import type { Pill } from './slackModel.ts';
import { tr } from '../../i18n/tr.ts';

export const ZOTERO_STATUS_EVENT = 'connectors-zotero-status';

/** A whole library, or collections by key with the ones inside them. */
export type Part = 'whole' | { collections: string[] };

export interface ChosenLibrary {
  /** `mine`, or `group:<number>`. */
  library: string;
  name: string;
  part: Part;
}

export interface Collection {
  key: string;
  name: string;
  parent: string | null;
}

/** A library as Zotero has it, to choose from. */
export interface LibraryView {
  library: string;
  name: string;
  collections: Collection[];
}

/** Why Zotero could not be read (`ZoteroError`). */
export type ZoteroErrorKind = 'closed' | 'off' | 'tooOld' | 'slow' | 'notReady' | 'unreadable' | 'tooLarge' | 'missing';

/** `SyncError`, with the text to show. */
export type ZoteroProblem = { text: string } & (
  | { kind: 'zotero'; detail: ZoteroErrorKind }
  | { kind: 'anotherLibrary' }
  | { kind: 'noSearchModels' }
  | { kind: 'stopped' }
  | { kind: 'index'; detail: string }
);

/** Why a PDF is not in the Library (`FileState`). */
export type TroubleState = { is: 'notDownloaded' } | { is: 'moved' } | { is: 'failed'; reason: string };

export interface Trouble {
  paper: string;
  file: string;
  link: string;
  state: TroubleState;
}

export interface Counts {
  papers: number;
  read: number;
  inLibrary: number;
  notDownloaded: number;
  moved: number;
  failed: number;
  waiting: number;
}

export interface ZoteroStatus {
  libraries: ChosenLibrary[];
  counts: Counts;
  updated: string | null;
  progress: { done: number; total: number; title: string } | null;
  problem: ZoteroProblem | null;
  trouble: Trouble[];
}

export function connected(status: ZoteroStatus): boolean {
  return status.libraries.length > 0;
}

export function papersText(papers: number): string {
  return papers === 1 ? tr('connectors.zotero.papersOne') : tr('connectors.zotero.papersMany', { count: papers.toLocaleString() });
}

export function zoteroPill(status: ZoteroStatus): Pill {
  if (!connected(status)) {
    return { kind: 'not_connected', tone: 'neutral', label: tr('connectors.zotero.notConnected'), reason: null, team: null };
  }
  const team = papersText(status.counts.papers);
  const { problem, progress } = status;
  if (progress) return { kind: 'connected', tone: 'ok', label: tr('connectors.zotero.syncing'), reason: null, team };
  // Zotero being closed is an ordinary evening, not something to put right.
  if (problem?.kind === 'zotero' && problem.detail === 'closed') {
    return { kind: 'connected', tone: 'neutral', label: tr('connectors.zotero.closed'), reason: null, team };
  }
  if (problem) return { kind: 'attention', tone: 'warning', label: tr('connectors.zotero.notSynced'), reason: null, team };
  return { kind: 'connected', tone: 'ok', label: tr('connectors.zotero.connected'), reason: null, team };
}

export function zoteroTileAction(status: ZoteroStatus): 'Connect' | 'Manage' {
  return connected(status) ? 'Manage' : 'Connect';
}

/** What the person does about a problem, in one line; `null` when its text says it all. */
export function adviceFor(problem: ZoteroProblem): string | null {
  switch (problem.kind) {
    case 'zotero':
      switch (problem.detail) {
        case 'closed':
          return tr('connectors.zotero.adviceClosed');
        case 'off':
          return tr('connectors.zotero.adviceOff');
        case 'tooOld':
          return tr('connectors.zotero.adviceTooOld');
        case 'tooLarge':
          return tr('connectors.zotero.adviceTooLarge');
        default:
          return null;
      }
    case 'anotherLibrary':
      return tr('connectors.zotero.adviceAnother');
    default:
      return null;
  }
}

export function troubleText(state: TroubleState): string {
  switch (state.is) {
    case 'notDownloaded':
      return tr('connectors.zotero.notDownloaded');
    case 'moved':
      return tr('connectors.zotero.moved');
    case 'failed':
      return state.reason;
  }
}

/** Every PDF that is not in the Library, also beyond those listed. */
export function troubleCount({ notDownloaded, moved, failed }: Counts): number {
  return notDownloaded + moved + failed;
}

export function libraryName({ library, name }: { library: string; name: string }): string {
  return library === 'mine' ? tr('connectors.zotero.myLibrary') : name;
}

export function partText(part: Part): string {
  if (part === 'whole') return tr('connectors.zotero.whole');
  const count = part.collections.length;
  return count === 1 ? tr('connectors.zotero.collectionsOne') : tr('connectors.zotero.collectionsMany', { count });
}

export interface TreeRow extends Collection {
  depth: number;
}

/** The collections as a tree, by name; one whose parent is not there, or in a ring, is at the top. */
export function treeOf(collections: readonly Collection[]): TreeRow[] {
  const known = new Set(collections.map(c => c.key));
  const inside = new Map<string | null, Collection[]>();
  for (const c of collections) {
    const parent = c.parent !== null && known.has(c.parent) ? c.parent : null;
    inside.set(parent, [...(inside.get(parent) ?? []), c]);
  }
  const rows: TreeRow[] = [];
  const seen = new Set<string>();
  const add = (list: readonly Collection[], depth: number) => {
    for (const c of [...list].sort((a, b) => a.name.localeCompare(b.name))) {
      if (seen.has(c.key)) continue;
      seen.add(c.key);
      rows.push({ ...c, depth });
      add(inside.get(c.key) ?? [], depth + 1);
    }
  };
  add(inside.get(null) ?? [], 0);
  add(collections.filter(c => !seen.has(c.key)), 0);
  return rows;
}

/** The keys of `key`'s collection and of every one it is in. */
function lineOf(collections: readonly Collection[], key: string): Set<string> {
  const line = new Set<string>();
  let at: string | null = key;
  while (at !== null && !line.has(at)) {
    line.add(at);
    at = collections.find(c => c.key === at)?.parent ?? null;
  }
  return line;
}

/** Whether `key` is chosen by one it is in: it comes along, and cannot be left out alone. */
export function comesAlong(collections: readonly Collection[], chosen: readonly string[], key: string): boolean {
  const line = lineOf(collections, key);
  line.delete(key);
  return chosen.some(c => line.has(c));
}

/** `chosen` with `key` added, and those inside it left to it, or with `key` taken out. */
export function toggled(collections: readonly Collection[], chosen: readonly string[], key: string): string[] {
  if (chosen.includes(key)) return chosen.filter(c => c !== key);
  return [...chosen.filter(c => !lineOf(collections, c).has(key)), key];
}

/**
 * What was chosen before, over what Zotero has now: gone libraries and collections drop
 * out. With nothing chosen before, the person's own whole library.
 */
export function startingChoice(libraries: readonly LibraryView[], before: readonly ChosenLibrary[]): Record<string, Part> {
  if (before.length === 0) return { mine: 'whole' };
  const choice: Record<string, Part> = {};
  for (const { library, part } of before) {
    const now = libraries.find(l => l.library === library);
    if (!now) continue;
    if (part === 'whole') {
      choice[library] = part;
      continue;
    }
    const collections = part.collections.filter(key => now.collections.some(c => c.key === key));
    if (collections.length > 0) choice[library] = { collections };
  }
  return choice;
}

/** The choice as it is sent: only libraries of which something is chosen. */
export function chosenLibraries(libraries: readonly LibraryView[], choice: Readonly<Record<string, Part>>): ChosenLibrary[] {
  return libraries.flatMap(({ library, name }) => {
    const part = choice[library];
    if (part === undefined || (part !== 'whole' && part.collections.length === 0)) return [];
    return [{ library, name, part }];
  });
}
