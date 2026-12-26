/**
 * The email connector's words and rules (`connectors/email.rs`): its states, what each
 * problem says and the one thing to do about it, and the steps of the two setups. Pure, so
 * `node --test` loads it (`app/tests/email.test.ts`).
 */
import { tr } from '../../i18n/tr.ts';
import type { Pill } from './slackModel.ts';

export const EMAIL_STATUS_EVENT = 'connectors-email-status';

/** The two tiles: Gmail, and every other mailbox. */
export type EmailTile = 'gmail' | 'email';
export type EmailTabId = 'overview' | 'drafts' | 'activity';

export interface MailServer {
  host: string;
  port: number;
  security: 'tls' | 'starttls';
}

export interface EmailStatus {
  state: 'not_connected' | 'connected' | 'problem' | 'local_only';
  address: string | null;
  name: string | null;
  provider: string | null;
  gmail: boolean;
  imap: MailServer | null;
  smtp: MailServer | null;
  user: string | null;
  connectedAt: string | null;
  problem: string | null;
  appPasswordPage: string | null;
  twoStepPage: string | null;
  drafts: number;
  /** Shodh looks for waiting mail by itself, and whether a refused sign-in stopped that. */
  watch: boolean;
  watchStopped: boolean;
}

/** What the setup found for an address; no password is involved yet. */
export type EmailLookup =
  | {
      kind: 'found';
      provider: string | null;
      providerName: string | null;
      imap: MailServer;
      smtp: MailServer;
      user: string;
      appPasswordPage: string | null;
      twoStepPage: string | null;
    }
  | { kind: 'unsupported'; provider: 'microsoft' | 'proton' }
  | { kind: 'unknown'; user: string };

/** The page of Gmail's own settings where IMAP is. */
export const GMAIL_IMAP_PAGE = 'https://mail.google.com/mail/u/0/#settings/fwdandpop';

/** What one button does about a problem. */
export type ProblemAction = 'password' | 'app_password' | 'imap_page' | 'servers' | 'retry';

export interface Problem {
  title: string;
  help: string;
  action: ProblemAction;
  /** The button's word. */
  label: string;
}

const PROBLEMS: Record<string, [title: () => string, help: () => string, action: ProblemAction]> = {
  wrong_password: [() => tr('connectors.emailProblem.wrongPassword'), () => tr('connectors.emailProblem.wrongPasswordHelp'), 'password'],
  app_password_needed: [() => tr('connectors.emailProblem.appPassword'), () => tr('connectors.emailProblem.appPasswordHelp'), 'app_password'],
  imap_off: [() => tr('connectors.emailProblem.imapOff'), () => tr('connectors.emailProblem.imapOffHelp'), 'imap_page'],
  blocked: [() => tr('connectors.emailProblem.blocked'), () => tr('connectors.emailProblem.blockedHelp'), 'retry'],
  rate_limited: [() => tr('connectors.emailProblem.rateLimited'), () => tr('connectors.emailProblem.rateLimitedHelp'), 'retry'],
  expired: [() => tr('connectors.emailProblem.expired'), () => tr('connectors.emailProblem.expiredHelp'), 'password'],
  offline: [() => tr('connectors.emailProblem.offline'), () => tr('connectors.emailProblem.offlineHelp'), 'retry'],
  timeout: [() => tr('connectors.emailProblem.timeout'), () => tr('connectors.emailProblem.timeoutHelp'), 'retry'],
  connection_lost: [() => tr('connectors.emailProblem.offline'), () => tr('connectors.emailProblem.offlineHelp'), 'retry'],
  no_such_server: [() => tr('connectors.emailProblem.noServer'), () => tr('connectors.emailProblem.noServerHelp'), 'servers'],
  not_secure: [() => tr('connectors.emailProblem.notSecure'), () => tr('connectors.emailProblem.notSecureHelp'), 'servers'],
  no_tls: [() => tr('connectors.emailProblem.noTls'), () => tr('connectors.emailProblem.noTlsHelp'), 'servers'],
  local_only: [() => tr('connectors.emailProblem.localOnly'), () => tr('connectors.emailProblem.localOnlyHelp'), 'retry'],
};

const ACTION_LABELS: Record<ProblemAction, () => string> = {
  password: () => tr('connectors.emailAction.password'),
  app_password: () => tr('connectors.emailAction.appPassword'),
  imap_page: () => tr('connectors.emailAction.imapPage'),
  servers: () => tr('connectors.emailAction.servers'),
  retry: () => tr('connectors.emailAction.retry'),
};

/**
 * A problem in words, with its one action. What needs a page the provider does not have
 * (another provider's IMAP switch, an app password page) falls back to one that works.
 */
export function problemOf(code: string, message: string | null, on: { gmail: boolean; appPasswordPage: string | null }): Problem {
  const known = Object.prototype.hasOwnProperty.call(PROBLEMS, code) ? PROBLEMS[code] : null;
  if (!known) return { title: tr('connectors.emailProblem.failed'), help: message ?? '', action: 'retry', label: ACTION_LABELS.retry() };
  const [title, help] = known;
  let action = known[2];
  if (action === 'imap_page' && !on.gmail) action = 'retry';
  if (action === 'app_password' && !on.appPasswordPage) action = 'password';
  const wrongGoogle = code === 'wrong_password' && on.appPasswordPage !== null;
  return {
    title: title(),
    help: wrongGoogle ? tr('connectors.emailProblem.wrongAppPasswordHelp') : help(),
    action,
    label: ACTION_LABELS[action](),
  };
}

/** `{code, message}` of a refused command, or its text. */
export function emailError(error: unknown): { code: string; message: string } {
  if (typeof error === 'object' && error !== null && 'code' in error && 'message' in error) {
    return { code: String(error.code), message: String(error.message) };
  }
  return { code: 'failed', message: error instanceof Error ? error.message : String(error) };
}

/** Whether this tile's kind of mailbox is the one connected. */
export function tileConnected(status: EmailStatus, tile: EmailTile): boolean {
  return status.address !== null && status.gmail === (tile === 'gmail');
}

export function emailPill(status: EmailStatus, tile: EmailTile): Pill {
  const mine = tileConnected(status, tile);
  const team = mine ? status.address : null;
  if (status.state === 'local_only') {
    return { kind: 'off', tone: 'neutral', label: tr('connectors.emailPill.off'), reason: tr('connectors.emailProblem.localOnly'), team };
  }
  if (!mine) return { kind: 'not_connected', tone: 'neutral', label: tr('connectors.emailPill.notConnected'), reason: null, team: null };
  if (status.state === 'problem' && status.problem) {
    const { title } = problemOf(status.problem, null, status);
    return { kind: 'attention', tone: 'warning', label: tr('connectors.emailPill.attention'), reason: title, team };
  }
  return { kind: 'connected', tone: 'ok', label: tr('connectors.emailPill.connected'), reason: null, team };
}

export function emailTileAction(status: EmailStatus, tile: EmailTile): 'Connect' | 'Manage' {
  return tileConnected(status, tile) ? 'Manage' : 'Connect';
}

/** `imap.example.com:993`, with how it is encrypted. */
export function serverLine(server: MailServer): string {
  return `${server.host}:${server.port} · ${server.security === 'tls' ? 'TLS' : 'STARTTLS'}`;
}

// ── Setup ───────────────────────────────────────────────────────────

export type EmailStep = 1 | 2 | 3;

/** A server as it is typed. */
export interface TypedServer {
  host: string;
  port: string;
  security: 'tls' | 'starttls';
}

/** The setup's place, in memory while the view is open. The password is never in it. */
export interface EmailWizardState {
  step: EmailStep;
  address: string;
  name: string;
  found: EmailLookup | null;
  user: string;
  imap: TypedServer;
  smtp: TypedServer;
  /** Why the last try did not work. */
  error: { code: string; message: string } | null;
}

export const EMPTY_EMAIL_WIZARD: EmailWizardState = {
  step: 1,
  address: '',
  name: '',
  found: null,
  user: '',
  imap: { host: '', port: '993', security: 'tls' },
  smtp: { host: '', port: '465', security: 'tls' },
  error: null,
};

export function emailSteps(tile: EmailTile): readonly { step: EmailStep; title: string; detail: string }[] {
  return [
    { step: 1, title: tr('connectors.emailSetup.address'), detail: tile === 'gmail' ? tr('connectors.emailSetup.gmailAddressDetail') : tr('connectors.emailSetup.addressDetail') },
    tile === 'gmail'
      ? { step: 2, title: tr('connectors.emailSetup.appPassword'), detail: tr('connectors.emailSetup.appPasswordDetail') }
      : { step: 2, title: tr('connectors.emailSetup.servers'), detail: tr('connectors.emailSetup.serversDetail') },
    { step: 3, title: tr('connectors.emailSetup.connect'), detail: tr('connectors.emailSetup.connectDetail') },
  ];
}

/** Whether it has the shape of an address; the backend decides. */
export function looksLikeAddress(text: string): boolean {
  return /^[^\s@<>"(),:;[\]\\]+@[^\s@]+\.[^\s@.]+$/.test(text.trim());
}

function typed(server: MailServer): TypedServer {
  return { host: server.host, port: String(server.port), security: server.security };
}

/** A typed server, or `null` while its name or port is not usable. */
export function serverOf(server: TypedServer): MailServer | null {
  const host = server.host.trim();
  const port = Number(server.port);
  if (!/^[A-Za-z0-9-]+(\.[A-Za-z0-9-]+)+$/.test(host) || !Number.isInteger(port) || port < 1 || port > 65535) return null;
  return { host, port, security: server.security };
}

/** The setup after an address was looked up: its next step, or why there is none. */
export function afterLookup(wizard: EmailWizardState, found: EmailLookup): EmailWizardState {
  if (found.kind === 'unsupported') return { ...wizard, step: 1, found, error: null };
  if (found.kind === 'unknown') {
    return { ...wizard, step: 2, found, user: found.user, imap: EMPTY_EMAIL_WIZARD.imap, smtp: EMPTY_EMAIL_WIZARD.smtp, error: null };
  }
  return { ...wizard, step: 2, found, user: found.user, imap: typed(found.imap), smtp: typed(found.smtp), error: null };
}

/** What connecting sends, without the password; `null` while something is missing. */
export function connectRequest(wizard: EmailWizardState, tile: EmailTile) {
  const imap = serverOf(wizard.imap);
  const smtp = serverOf(wizard.smtp);
  if (!imap || !smtp || !wizard.user.trim() || !looksLikeAddress(wizard.address)) return null;
  const found = wizard.found?.kind === 'found' ? wizard.found : null;
  // A provider's own rules hold only for its own servers.
  const own = found !== null && found.imap.host === imap.host && found.smtp.host === smtp.host;
  return {
    address: wizard.address.trim(),
    name: wizard.name.trim(),
    user: wizard.user.trim(),
    imap,
    smtp,
    provider: own ? found.provider : null,
    gmail: tile === 'gmail',
  };
}

// ── Drafts and activity ─────────────────────────────────────────────

export interface DraftPerson {
  name: string;
  address: string;
}

export interface EmailDraft {
  id: string;
  to: DraftPerson[];
  cc: DraftPerson[];
  bcc: DraftPerson[];
  subject: string;
  text: string;
  files: string[];
  updatedAt: string;
  maybeSent: boolean;
}

export interface EmailActivityItem {
  at: string;
  action: string;
  ok: boolean;
  to: string[];
  error: string | null;
}

const ACTIVITY: Record<string, [done: () => string, failed: () => string]> = {
  look: [() => tr('connectors.emailActivity.look'), () => tr('connectors.emailActivity.lookFailed')],
  search: [() => tr('connectors.emailActivity.search'), () => tr('connectors.emailActivity.searchFailed')],
  read: [() => tr('connectors.emailActivity.read'), () => tr('connectors.emailActivity.readFailed')],
  send: [() => tr('connectors.emailActivity.send'), () => tr('connectors.emailActivity.sendFailed')],
  // Recorded only when the copy is missing.
  sent_copy: [() => tr('connectors.emailActivity.noSentCopy'), () => tr('connectors.emailActivity.noSentCopy')],
  save_draft: [() => tr('connectors.emailActivity.saveDraft'), () => tr('connectors.emailActivity.saveDraftFailed')],
  save_attachment: [() => tr('connectors.emailActivity.saveAttachment'), () => tr('connectors.emailActivity.saveAttachmentFailed')],
  declined: [() => tr('connectors.emailActivity.declined'), () => tr('connectors.emailActivity.declined')],
  connect: [() => tr('connectors.emailActivity.connect'), () => tr('connectors.emailActivity.connect')],
  disconnect: [() => tr('connectors.emailActivity.disconnect'), () => tr('connectors.emailActivity.disconnect')],
  connect_failed: [() => tr('connectors.emailActivity.connectFailed'), () => tr('connectors.emailActivity.connectFailed')],
};

/** One line of the activity: what was done, and to whom. */
export function activityLine(item: EmailActivityItem): string {
  const words = Object.prototype.hasOwnProperty.call(ACTIVITY, item.action) ? ACTIVITY[item.action] : null;
  const did = words ? words[item.ok ? 0 : 1]() : item.action.replace(/_/g, ' ');
  return item.to.length > 0 ? `${did} · ${item.to.join(', ')}` : did;
}
