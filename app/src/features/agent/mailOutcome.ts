/**
 * What became of an email the user sent, in one to three words, from how the backend's step
 * ended. Pure (`app/tests/mailOutcome.test.ts`, which also finds each text below in the
 * backend's sources, so that a change of words there is seen here).
 */
import { tr } from '../../i18n/tr.ts';
import type { TranscriptStep } from './reducer';

export type Outcome =
  | { phase: 'sent' }
  | { phase: 'notSent'; reason: string }
  /** It may have left: only the mailbox knows. */
  | { phase: 'unsure' };

export const SEND_TOOL = 'email_send';

/** The backend's words for each way a message certainly did not leave, and ours. */
export const NOT_SENT: readonly (readonly [said: string, reason: () => string])[] = [
  ['The mail server could not be reached', () => tr('ask.mail.offline')],
  ['The connection to the mail server was lost', () => tr('ask.mail.lost')],
  ['The mail server took too long to answer', () => tr('ask.mail.slow')],
  ['There is no mail server with that name', () => tr('ask.mail.noServer')],
  ['No secure connection', () => tr('ask.mail.notSecure')],
  ['The server offers no encryption', () => tr('ask.mail.notSecure')],
  ['The mail server did not accept the password', () => tr('ask.mail.password')],
  ['This account needs an app password', () => tr('ask.mail.appPassword')],
  ['The password has expired', () => tr('ask.mail.expired')],
  ['IMAP is off for this account', () => tr('ask.mail.imapOff')],
  ['administrator or provider blocks this access', () => tr('ask.mail.blocked')],
  ['The mail server is limiting this account', () => tr('ask.mail.limited')],
  ['The server refused a recipient', () => tr('ask.mail.recipient')],
  ['The server refused the message', () => tr('ask.mail.refused')],
  ['The mail server refused the request', () => tr('ask.mail.refused')],
  ['Another mailbox is connected now', () => tr('ask.mail.otherMailbox')],
  ['This is not what the user was shown', () => tr('ask.mail.changed')],
  ['The draft changed after it was shown', () => tr('ask.mail.changed')],
  ['The mail server sent an answer that could not be read', () => tr('ask.mail.unclear')],
  ['An address is not usable', () => tr('ask.mail.address')],
  ['The message is not ready to send', () => tr('ask.mail.notReady')],
  ['There is nothing to send', () => tr('ask.mail.notReady')],
  ['The drafts could not be read or saved', () => tr('ask.mail.draftsFailed')],
  ['No mailbox is connected', () => tr('ask.mail.noMailbox')],
];

/**
 * How the send ended, or null while it goes on. Sending goes on by itself when an answer is
 * stopped or the app loses it, so an end the backend did not give a known reason for is
 * never called "not sent": sending again could send it twice.
 */
export function mailOutcome(step: Pick<TranscriptStep, 'status' | 'summary'>): Outcome | null {
  if (step.status === 'done') return { phase: 'sent' };
  if (step.status !== 'failed' && step.status !== 'retried') return null;
  const summary = step.summary ?? '';
  const known = NOT_SENT.find(([said]) => summary.includes(said));
  return known ? { phase: 'notSent', reason: known[1]() } : { phase: 'unsure' };
}

/** The words for it. */
export function mailWords(mail: { phase: 'sending' } | Outcome): string {
  switch (mail.phase) {
    case 'sending': return tr('ask.mail.sending');
    case 'sent': return tr('ask.mail.sent');
    case 'unsure': return tr('ask.mail.checkSent');
    case 'notSent': return tr('ask.mail.notSent', { reason: mail.reason });
  }
}
