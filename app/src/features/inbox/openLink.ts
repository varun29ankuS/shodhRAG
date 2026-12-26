/**
 * Going to what an Inbox item or a desktop notification is about. Both hold the same
 * link, so a click on the notification lands where the item's Open does. No Tauri or
 * React imports: Node's test runner loads it (`app/tests/openLink.test.ts`).
 */
import { parseTarget, publishTarget } from '../agent/navigation.ts';
import { parseConnectorTarget, requestConnectorPage } from '../connectors/navigation.ts';
import { requestSettingsSection } from '../memory/navigation.ts';
import { normalizeViewTab } from '../../lib/viewTabs.ts';
import type { ViewTab } from '../../lib/viewTabs.ts';
import { parseKind, parseLink, settingsSectionOf } from './model.ts';
import type { InboxKind, InboxLink } from './model.ts';

/** What the page around the Inbox does. */
export interface LinkHost {
  onNavigate: (view: ViewTab) => void;
  onOpenConversation: (id: string) => void;
}

/** Shows what `link` names. `kind` picks the Settings section of a link that names only the view. */
export function openLink(link: InboxLink, kind: InboxKind | null, host: LinkHost): void {
  const view = normalizeViewTab(link.view);
  const target = parseTarget(link.target);
  if (target?.kind === 'conversation') {
    host.onOpenConversation(target.conversationId);
    return;
  }
  if (target) publishTarget(target);
  // A connector's item opens its page, at the tab it names.
  const connectorPage = view === 'connectors' ? parseConnectorTarget(link.target) : null;
  if (connectorPage) requestConnectorPage(connectorPage);
  const section = kind ? settingsSectionOf({ kind, link }) : null;
  if (section) requestSettingsSection(section);
  if (view) host.onNavigate(view);
}

/** Emitted by the backend when a click on a notification asks the page to show something. */
export const NOTIFICATION_OPEN_EVENT = 'notification-open';

/** What a click asked for (`notifications/center.rs::Open`). */
export type NotificationOpen = { to: 'inbox' } | { to: 'link'; link: InboxLink; kind: InboxKind | null };

/** `take_notification_open`'s answer; `null` when no click waits or it names nothing known. */
export function parseNotificationOpen(value: unknown): NotificationOpen | null {
  if (typeof value !== 'object' || value === null) return null;
  const raw = value as Record<string, unknown>;
  if (raw.to === 'inbox') return { to: 'inbox' };
  if (raw.to !== 'link') return null;
  const link = parseLink(raw.link);
  return link && { to: 'link', link, kind: parseKind(raw.kind) };
}

/** The IPC call the page passes in (Tauri's `invoke`). */
export type Invoke = <T>(command: string, args?: Record<string, unknown>) => Promise<T>;

/** Takes the click that waits, if any, and shows what it asks for: each click once. */
export async function followNotification(call: Invoke, host: LinkHost & { openInbox: () => void }): Promise<void> {
  const open = parseNotificationOpen(await call<unknown>('take_notification_open'));
  if (open?.to === 'inbox') host.openInbox();
  if (open?.to === 'link') openLink(open.link, open.kind, host);
}
