/**
 * Zotero as a source of the Library: what the index holds of it, and whether answers use
 * it. It is not a folder, so it is kept apart from them. Pure apart from the window's
 * storage, so `node --test` loads it (`app/tests/zoteroConnector.test.ts`).
 */

/** The index's id of everything from Zotero (`connectors::zotero::SPACE`). */
export const ZOTERO_SOURCE = 'zotero';

export interface ZoteroHoldings {
  /** Papers and notes, by their entry. */
  papers: number;
  /** PDFs read for it, as `list_indexed_sources` names them. */
  files: number;
}

/** Splits what `list_indexed_sources` lists into Zotero's and everything else. */
export function splitZotero(docs: unknown): { others: unknown[]; zotero: ZoteroHoldings | null } {
  if (!Array.isArray(docs)) return { others: [], zotero: null };
  const others: unknown[] = [];
  const zotero: ZoteroHoldings = { papers: 0, files: 0 };
  for (const doc of docs) {
    const { connector, source } = (doc ?? {}) as { connector?: unknown; source?: unknown };
    if (connector !== ZOTERO_SOURCE) others.push(doc);
    else if (typeof source === 'string' && source.startsWith('zotero://')) zotero.papers += 1;
    else zotero.files += 1;
  }
  return { others, zotero: zotero.papers + zotero.files > 0 ? zotero : null };
}

const STORAGE_KEY = 'zoteroInAsk';

export function readZoteroInAsk(): boolean {
  try {
    return localStorage.getItem(STORAGE_KEY) !== 'no';
  } catch {
    return true;
  }
}

export function saveZoteroInAsk(included: boolean): void {
  try {
    localStorage.setItem(STORAGE_KEY, included ? 'yes' : 'no');
  } catch {
    // Storage unavailable: the choice lasts for this session.
  }
}
