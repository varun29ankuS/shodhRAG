/**
 * Google Drive as a source of the Library: what the index holds of it, and whether answers
 * use it. Like Zotero's (`zoteroSource.ts`), it is kept apart from the folders. Pure apart
 * from the window's storage, so `node --test` loads it (`app/tests/driveConnector.test.ts`).
 */

/** The index's id of everything from Google Drive (`connectors::drive::SPACE`). */
export const DRIVE_SOURCE = 'google-drive';

export interface DriveHoldings {
  files: number;
}

/** Splits what `list_indexed_sources` lists into Drive's and everything else. */
export function splitDrive(docs: unknown): { others: unknown[]; drive: DriveHoldings | null } {
  if (!Array.isArray(docs)) return { others: [], drive: null };
  const others = docs.filter(doc => (doc as { connector?: unknown } | null)?.connector !== DRIVE_SOURCE);
  const files = docs.length - others.length;
  return { others, drive: files > 0 ? { files } : null };
}

const STORAGE_KEY = 'driveInAsk';

export function readDriveInAsk(): boolean {
  try {
    return localStorage.getItem(STORAGE_KEY) !== 'no';
  } catch {
    return true;
  }
}

export function saveDriveInAsk(included: boolean): void {
  try {
    localStorage.setItem(STORAGE_KEY, included ? 'yes' : 'no');
  } catch {
    // Storage unavailable: the choice lasts for this session.
  }
}
