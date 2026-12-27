/**
 * The connectors the Connectors view lists, in order: one tile each in the gallery, and
 * one page. A connector adds an entry here and its tile and page in `ConnectorsView.tsx`.
 * Pure, so `node --test` loads it directly.
 */

export type ConnectorId = 'slack' | 'telegram' | 'github' | 'gmail' | 'email' | 'calendar' | 'zotero' | 'tally' | 'drive';

export interface ConnectorInfo {
  id: ConnectorId;
  name: string;
  /** What it does for the user, in one line (the tile). */
  summary: string;
}

export const CONNECTORS: readonly ConnectorInfo[] = [
  {
    id: 'slack',
    name: 'Slack',
    summary: 'Your team asks @shodh in Slack and gets cited answers from one workspace you choose.',
  },
  {
    id: 'telegram',
    name: 'Telegram',
    summary: 'Ask Shodh from your phone, with your whole library and memories. Others only if you invite them.',
  },
  {
    id: 'github',
    name: 'GitHub',
    summary: 'Shodh fetches, pushes its own branches and opens pull requests on the repositories you choose, each write with your yes.',
  },
  {
    id: 'gmail',
    name: 'Gmail',
    summary: 'Search, read and draft. Nothing is sent without your yes.',
  },
  {
    id: 'email',
    name: 'Other email',
    summary: 'Yahoo, iCloud, Zoho or your own domain. Nothing is sent without your yes.',
  },
  {
    id: 'calendar',
    name: 'Calendar',
    summary: 'Google Calendar and others beside your own, read-only. Works with Outlook.com, iCloud and Zoho.',
  },
  {
    id: 'zotero',
    name: 'Zotero',
    summary: 'Your papers, notes and highlights in the Library, read from the Zotero app on this computer.',
  },
  {
    id: 'tally',
    name: 'Tally',
    summary: 'Ask about dues, sales, cash and stock in TallyPrime. Read-only.',
  },
];

/** Only in a copy of Shodh built with a Google client (`DriveStatus.available`). */
export const GOOGLE_DRIVE: ConnectorInfo = {
  id: 'drive',
  name: 'Google Drive',
  summary: 'The folders you choose, in the Library. Read-only.',
};

/** The connectors this copy of Shodh has. */
export function connectorsHere(drive: boolean): readonly ConnectorInfo[] {
  return drive ? [...CONNECTORS, GOOGLE_DRIVE] : CONNECTORS;
}
