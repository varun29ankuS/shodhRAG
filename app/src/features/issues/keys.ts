/**
 * The issue views' keyboard map (plan PR 7, section 5): one table of key -> action, read by
 * the key handler, the tooltips and the command palette, so a key, its hint and its menu
 * entry can never disagree. Keys come from the app's registry (`lib/shortcuts.ts`); `G`
 * starts a two-key sequence (`G` then `I`, `P` or `B`).
 *
 * The focus rule: a key acts only while the focus is in the Tasks view and not in a field,
 * so typing never triggers one and the composer keeps its keys.
 *
 * Pure (no React) so Node runs its tests (`app/tests/issuesKeys.test.ts`).
 */
import { matchesShortcut, shortcutText } from '../../lib/shortcuts.ts';
import type { KeyChord, ShortcutId } from '../../lib/shortcuts.ts';
import { tr } from '../../i18n/tr.ts';

export type IssueAction =
  | 'newIssue' | 'down' | 'up' | 'open' | 'back' | 'select' | 'extendDown' | 'extendUp'
  | 'editTitle' | 'status' | 'priority' | 'assignee' | 'labels' | 'project' | 'due'
  | 'newProject' | 'filter' | 'goMy' | 'goProjects' | 'goBoard'
  | 'assignShodh' | 'assignMe';

export interface KeyBinding {
  action: IssueAction;
  /** The key, or the first of a sequence; null for a palette-only action. */
  shortcut: ShortcutId | null;
  /** The second key of a `G` sequence (a letter). */
  then?: string;
  /** Offered in the command palette. */
  palette: boolean;
  /** Acts on the focused or selected issues, so it needs one. */
  needsIssue: boolean;
}

/** The map of section 5, in its order, then the palette-only actions. */
export const ISSUE_KEYS: readonly KeyBinding[] = [
  { action: 'newIssue', shortcut: 'issueNew', palette: true, needsIssue: false },
  { action: 'down', shortcut: 'issueDown', palette: false, needsIssue: false },
  { action: 'up', shortcut: 'issueUp', palette: false, needsIssue: false },
  { action: 'open', shortcut: 'issueOpen', palette: false, needsIssue: true },
  { action: 'back', shortcut: 'issueBack', palette: false, needsIssue: false },
  { action: 'select', shortcut: 'issueSelect', palette: false, needsIssue: true },
  { action: 'extendDown', shortcut: 'issueExtendDown', palette: false, needsIssue: true },
  { action: 'extendUp', shortcut: 'issueExtendUp', palette: false, needsIssue: true },
  { action: 'editTitle', shortcut: 'issueEditTitle', palette: true, needsIssue: true },
  { action: 'status', shortcut: 'issueStatus', palette: true, needsIssue: true },
  { action: 'priority', shortcut: 'issuePriority', palette: true, needsIssue: true },
  { action: 'assignee', shortcut: 'issueAssignee', palette: true, needsIssue: true },
  { action: 'labels', shortcut: 'issueLabels', palette: true, needsIssue: true },
  { action: 'project', shortcut: 'issueProject', palette: true, needsIssue: true },
  { action: 'due', shortcut: 'issueDue', palette: true, needsIssue: true },
  { action: 'newProject', shortcut: 'projectNew', palette: true, needsIssue: false },
  { action: 'filter', shortcut: 'issueFilter', palette: true, needsIssue: false },
  { action: 'goMy', shortcut: 'issueGo', then: 'i', palette: true, needsIssue: false },
  { action: 'goProjects', shortcut: 'issueGo', then: 'p', palette: true, needsIssue: false },
  { action: 'goBoard', shortcut: 'issueGo', then: 'b', palette: true, needsIssue: false },
  { action: 'assignShodh', shortcut: null, palette: true, needsIssue: true },
  { action: 'assignMe', shortcut: null, palette: true, needsIssue: true },
];

/** What an action is called, in menus and the palette. */
export function actionLabel(action: IssueAction): string {
  switch (action) {
    case 'newIssue': return tr('tasks.keys.newIssue');
    case 'down': return tr('tasks.keys.moveDown');
    case 'up': return tr('tasks.keys.moveUp');
    case 'open': return tr('tasks.keys.open');
    case 'back': return tr('tasks.keys.backToList');
    case 'select': return tr('tasks.keys.select');
    case 'extendDown': return tr('tasks.keys.extendDown');
    case 'extendUp': return tr('tasks.keys.extendUp');
    case 'editTitle': return tr('tasks.keys.editTitle');
    case 'status': return tr('tasks.keys.setStatus');
    case 'priority': return tr('tasks.keys.setPriority');
    case 'assignee': return tr('tasks.keys.assign');
    case 'labels': return tr('tasks.keys.setLabels');
    case 'project': return tr('tasks.keys.moveToProject');
    case 'due': return tr('tasks.keys.setDueDate');
    case 'newProject': return tr('tasks.keys.newProject');
    case 'filter': return tr('tasks.keys.filter');
    case 'goMy': return tr('tasks.keys.goToMyIssues');
    case 'goProjects': return tr('tasks.keys.goToProjects');
    case 'goBoard': return tr('tasks.keys.goToBoard');
    case 'assignShodh': return tr('tasks.keys.assignToShodh');
    case 'assignMe': return tr('tasks.keys.assignToMe');
  }
}

/** An action's key as people read it: "S", "Shift+J", "G I"; empty for a palette-only one. */
export function actionHint(action: IssueAction, mac: boolean): string {
  const binding = ISSUE_KEYS.find(b => b.action === action);
  if (!binding?.shortcut) return '';
  const first = shortcutText(binding.shortcut, mac);
  return binding.then ? `${first} ${binding.then.toUpperCase()}` : first;
}

/** The binding of `action`. */
export function bindingOf(action: IssueAction): KeyBinding {
  const found = ISSUE_KEYS.find(b => b.action === action);
  if (!found) throw new Error(`No binding for ${action}`);
  return found;
}

/** The parts of an element the focus rule reads. */
export interface FocusTarget {
  tagName?: string;
  isContentEditable?: boolean;
  getAttribute?: (name: string) => string | null;
}

const FIELD_TAGS = new Set(['INPUT', 'TEXTAREA', 'SELECT']);
const FIELD_ROLES = new Set(['textbox', 'combobox', 'searchbox', 'spinbutton', 'menu', 'menuitem', 'listbox', 'option', 'dialog']);

/** Whether the focus is in a field, a menu or a dialog: no issue key acts then. */
export function isTypingTarget(target: FocusTarget | null): boolean {
  if (!target) return false;
  if (target.tagName && FIELD_TAGS.has(target.tagName.toUpperCase())) return true;
  if (target.isContentEditable) return true;
  const role = target.getAttribute?.('role');
  return role !== null && role !== undefined && FIELD_ROLES.has(role);
}

/** The key handler's memory between two keys: whether `G` was just pressed. */
export interface KeyState {
  pendingGo: boolean;
}

export const KEY_STATE: KeyState = { pendingGo: false };

/**
 * The action a key press is, and the state after it. `G` waits for its second key; any
 * other key after it ends the wait (and is not taken).
 */
export function resolveKey(e: KeyChord, state: KeyState, mac: boolean): { action: IssueAction | null; state: KeyState } {
  if (state.pendingGo) {
    const letter = e.key.length === 1 ? e.key.toLowerCase() : '';
    const code = /^Key([A-Z])$/.exec(e.code)?.[1]?.toLowerCase() ?? '';
    const typed = /^[a-z]$/.test(letter) ? letter : code;
    const go = ISSUE_KEYS.find(b => b.then && b.then === typed);
    return { action: go && !e.ctrlKey && !e.metaKey && !e.altKey ? go.action : null, state: KEY_STATE };
  }
  if (matchesShortcut(e, 'issueGo', mac)) return { action: null, state: { pendingGo: true } };
  for (const binding of ISSUE_KEYS) {
    if (!binding.shortcut || binding.then) continue;
    if (matchesShortcut(e, binding.shortcut, mac)) return { action: binding.action, state: KEY_STATE };
  }
  return { action: null, state: KEY_STATE };
}

/** A command palette entry of the issue views: the same action as its key. */
export interface IssuePaletteEntry {
  action: IssueAction;
  label: string;
  hint: string;
}

/** The palette's issue entries; those that need an issue only when one is focused or selected. */
export function paletteEntries(hasIssue: boolean, mac: boolean): IssuePaletteEntry[] {
  return ISSUE_KEYS
    .filter(b => b.palette && (hasIssue || !b.needsIssue))
    .map(b => ({ action: b.action, label: actionLabel(b.action), hint: actionHint(b.action, mac) }));
}
