/**
 * The Tally connector, from the status the backend sends
 * (`app/src-tauri/src/connectors/tally.rs`): words and rules. Pure, so `node --test` loads
 * it (`app/tests/tally.test.ts`).
 */
import type { Pill } from './slackModel.ts';
import { tr } from '../../i18n/tr.ts';

export const TALLY_STATUS_EVENT = 'connectors-tally-status';

/** The ports `checked_port` takes. */
const PORTS = { min: 1024, max: 65535 };

/** A company in Tally, by Tally's own id. */
export interface TallyCompany {
  id: string;
  name: string;
}

export interface TallyStatus {
  state: 'not_connected' | 'connected' | 'problem';
  port: number;
  companies: TallyCompany[];
  education: boolean;
  connectedAt: string | null;
  /** The last problem's code (`TallyError::code`). */
  problem: string | null;
}

/** What a look at Tally found, to choose from. */
export interface TallyFound {
  companies: TallyCompany[];
  education: boolean;
}

export interface TallyProblem {
  code: string;
  message: string;
}

/** What the launch tour shows instead of this computer's Tally (`launch_probe.rs`). */
export interface TallySample {
  status: TallyStatus;
  /** Why the setup did not find Tally. */
  problem: TallyProblem | null;
}

/** What a rejected command says, whatever it was rejected with. */
export function problemOf(error: unknown): TallyProblem {
  if (typeof error === 'object' && error !== null && 'code' in error && 'message' in error) return error as TallyProblem;
  return { code: 'failed', message: error instanceof Error ? error.message : String(error) };
}

/** What is wrong, in a few words, and the one thing to do about it. */
export interface TallyAdvice {
  title: string;
  /** `null` when the title says it all. */
  todo: string | null;
}

/** `port` is the one that was tried; `message` is what the backend said. */
export function adviceFor(code: string, port: number, message = ''): TallyAdvice {
  switch (code) {
    case 'not_running':
      return { title: tr('connectors.tally.notRunning', { port: String(port) }), todo: tr('connectors.tally.notRunningTodo') };
    case 'other_program':
      return { title: tr('connectors.tally.otherProgram', { port: String(port) }), todo: tr('connectors.tally.otherProgramTodo') };
    case 'too_old':
      return { title: tr('connectors.tally.tooOld'), todo: tr('connectors.tally.tooOldTodo') };
    case 'no_company':
      return { title: tr('connectors.tally.noCompany'), todo: tr('connectors.tally.noCompanyTodo') };
    case 'company_closed':
      return { title: tr('connectors.tally.companyClosed'), todo: tr('connectors.tally.companyClosedTodo') };
    case 'busy':
      return { title: tr('connectors.tally.busy'), todo: tr('connectors.tally.busyTodo') };
    case 'bad_port':
      return { title: tr('connectors.tally.badPort'), todo: null };
    case 'failed':
      return { title: tr('connectors.tally.failed'), todo: message || null };
    default:
      return { title: tr('connectors.tally.unread'), todo: tr('connectors.tally.unreadTodo') };
  }
}

export function companiesText(count: number): string {
  return count === 1 ? tr('connectors.tally.companyOne') : tr('connectors.tally.companyMany', { count });
}

export function tallyPill(status: TallyStatus): Pill {
  if (status.state === 'not_connected') {
    return { kind: 'not_connected', tone: 'neutral', label: tr('connectors.tally.notConnected'), reason: null, team: null };
  }
  const team = status.companies.length === 1 ? status.companies[0].name : companiesText(status.companies.length);
  if (status.state === 'problem') {
    // Tally closed or busy is an ordinary evening, not something broken.
    const ordinary = ['not_running', 'busy', 'no_company', 'company_closed'].includes(status.problem ?? '');
    return {
      kind: 'attention',
      tone: ordinary ? 'neutral' : 'warning',
      label: ordinary ? tr('connectors.tally.notAvailable') : tr('connectors.tally.needsLook'),
      reason: null,
      team,
    };
  }
  return { kind: 'connected', tone: 'ok', label: tr('connectors.tally.connected'), reason: null, team };
}

export function tallyTileAction(status: TallyStatus): 'Connect' | 'Manage' {
  return status.state === 'not_connected' ? 'Connect' : 'Manage';
}

/** The port typed, or `null` when it is none. */
export function portOf(typed: string): number | null {
  const text = typed.trim();
  if (!/^\d{1,5}$/.test(text)) return null;
  const port = Number(text);
  return port >= PORTS.min && port <= PORTS.max ? port : null;
}

/** The companies to choose from: the open ones, and those allowed before that are closed now. */
export function choicesOf(found: TallyFound, before: readonly TallyCompany[]): (TallyCompany & { open: boolean })[] {
  const open = found.companies.map(c => ({ ...c, open: true }));
  const closed = before.filter(b => !found.companies.some(c => c.id === b.id)).map(c => ({ ...c, open: false }));
  return [...open, ...closed];
}

/** What is ticked at first: what was allowed before, or the only company there is. */
export function startingChoice(found: TallyFound, before: readonly TallyCompany[]): string[] {
  if (before.length > 0) return before.map(c => c.id);
  return found.companies.length === 1 ? [found.companies[0].id] : [];
}
