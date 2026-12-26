/**
 * Tauri commands of the email pages (`connectors/email.rs`). Every call is the user's own
 * action; a password goes in once and never comes back.
 */
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { EMAIL_STATUS_EVENT, type EmailActivityItem, type EmailDraft, type EmailLookup, type EmailStatus, type connectRequest } from './emailModel';

type ConnectRequest = NonNullable<ReturnType<typeof connectRequest>>;

export const emailApi = {
  status: () => invoke<EmailStatus>('email_connector_status'),
  /** Finds the servers; nobody but the address's own domain is asked. */
  lookup: (address: string, gmail: boolean) => invoke<EmailLookup>('email_lookup', { address, gmail }),
  connect: (account: ConnectRequest, password: string) =>
    invoke<EmailStatus>('email_connect', { account: { ...account, password } }),
  cancelConnect: () => invoke<void>('email_connect_cancel'),
  newPassword: (password: string) => invoke<EmailStatus>('email_new_password', { password }),
  retry: () => invoke<EmailStatus>('email_retry'),
  /** Whether Shodh looks for waiting mail by itself. */
  setWatch: (on: boolean) => invoke<EmailStatus>('email_watch_set', { on }),
  disconnect: (deleteDrafts: boolean) => invoke<EmailStatus>('email_disconnect', { deleteDrafts }),
  drafts: () => invoke<EmailDraft[]>('email_drafts'),
  deleteDraft: (id: string) => invoke<void>('email_delete_draft', { id }),
  activity: (limit: number) => invoke<EmailActivityItem[]>('email_activity', { limit }),
};

/** Calls `handler` with every status the backend emits; returns the unsubscribe. */
export function onEmailStatus(handler: (status: EmailStatus) => void): () => void {
  let disposed = false;
  let unlisten: (() => void) | null = null;
  listen<EmailStatus>(EMAIL_STATUS_EVENT, event => handler(event.payload))
    .then(fn => {
      if (disposed) fn();
      else unlisten = fn;
    })
    .catch(err => console.error(`Failed to listen for ${EMAIL_STATUS_EVENT}:`, err));
  return () => {
    disposed = true;
    if (unlisten) unlisten();
  };
}
