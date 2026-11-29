/**
 * The issue views' entries in the command palette: while the Tasks view shows issues it
 * publishes its commands (the same actions as its keys, `keys.ts`) and its issues ("Open
 * issue THE-12"); the shell's palette reads them. Nothing is published while the view is
 * not shown.
 *
 * No React, so Node loads it.
 */

export interface IssuePaletteCommand {
  id: string;
  label: string;
  /** The key, as `keys.ts` writes it ("S", "G P"), or empty. */
  hint: string;
  run: () => void;
}

export interface IssuePaletteIssue {
  id: string;
  key: string;
  title: string;
  run: () => void;
}

export interface IssuePalette {
  commands: IssuePaletteCommand[];
  issues: IssuePaletteIssue[];
}

const EMPTY: IssuePalette = { commands: [], issues: [] };

let current: IssuePalette = EMPTY;
const listeners = new Set<() => void>();

export function publishIssuePalette(palette: IssuePalette | null): void {
  current = palette ?? EMPTY;
  for (const listener of listeners) listener();
}

export function subscribeIssuePalette(listener: () => void): () => void {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

export function issuePalette(): IssuePalette {
  return current;
}
