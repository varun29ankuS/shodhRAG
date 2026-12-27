/**
 * The marks (`data-agent-item`) of what a visit points to, written once for the pages that
 * draw them and for `visit.ts`, which looks for them. Tasks, automations and the sidebar's
 * pages are marked by their plain ids (`task:…`, `automation:…`, `view:…`).
 *
 * Pure: Node's tests load it.
 */
import { agentItemKey } from '../../lib/agentItem.ts';
import { pathKey } from '../library/fileTree.ts';

/** An event: the user's own, or one of the linked calendar `calendarId`. */
export function eventMark(id: string, calendarId: string | null = null): string {
  return agentItemKey('event', calendarId ? `${calendarId}:${id}` : id);
}

/** A file of the Library, however its path is spelled. */
export function fileMark(path: string): string {
  return agentItemKey('file', pathKey(path));
}

/** A folder of the Library: a source's card, or a folder in its files. */
export function folderMark(path: string): string {
  return agentItemKey('folder', pathKey(path));
}

/** The folders `path` is in, nearest first. */
export function folderMarksOf(path: string): string[] {
  const parts = pathKey(path).split('/');
  const marks: string[] = [];
  for (let n = parts.length - 1; n > 0; n -= 1) {
    const folder = parts.slice(0, n).join('/');
    if (folder.replace(/\//g, '')) marks.push(agentItemKey('folder', folder));
  }
  return marks;
}
