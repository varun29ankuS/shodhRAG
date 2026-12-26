import React from 'react';
import { Check, Mail as MailIcon, TriangleAlert, X } from 'lucide-react';
import { cn } from '../../lib/utils';
import { notify } from '../../lib/notify';
import { tr } from '../../i18n/tr';
import { emailApi } from '../connectors/emailApi';
import { requestConnectorPage } from '../connectors/navigation';
import { mailWords } from './mailOutcome';
import { outbox } from './outbox';
import { useMails } from './useOutbox';

const BUTTON =
  'h-7 inline-flex items-center justify-center rounded-md text-small font-medium text-shodh-text-secondary hover:bg-shodh-raised-2 hover:text-shodh-text transition-colors duration-micro focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring';

/** The connected mailbox's drafts, where a message that was not sent still is. */
async function openDrafts(): Promise<void> {
  try {
    const { gmail } = await emailApi.status();
    requestConnectorPage({ connector: gmail ? 'gmail' : 'email', tab: 'drafts' });
    window.dispatchEvent(new CustomEvent('switchTab', { detail: 'connectors' }));
  } catch (error) {
    notify.error(tr('ask.mail.draftsClosed'), { description: String(error) });
  }
}

/**
 * How each email the user just sent from this conversation went, where they pressed "Send":
 * sending, sent, or not sent and why. A failure stays until it is put away or the next question.
 */
export function MailNotice({ conversationId }: { conversationId: string | null }) {
  const mails = useMails(conversationId);
  if (mails.length === 0) return null;
  return (
    <ul className="m-0 p-0 list-none flex flex-col gap-1.5" role="status">
      {mails.map(mail => {
        const trouble = mail.phase === 'notSent' || mail.phase === 'unsure';
        const Icon = trouble ? TriangleAlert : mail.phase === 'sent' ? Check : MailIcon;
        const words = mailWords(mail);
        return (
          <li
            key={mail.id}
            data-mail={mail.phase}
            className={cn('flex items-center gap-2 min-h-9 ps-3 pe-1.5 rounded-xl border bg-shodh-surface text-small text-shodh-text', trouble ? 'border-shodh-warning/60' : 'border-shodh-border')}
          >
            <span data-mail-home="" className="inline-flex shrink-0">
              <Icon className={cn('w-4 h-4', trouble ? 'text-shodh-warning' : mail.phase === 'sent' ? 'text-shodh-success' : 'text-shodh-text-muted')} aria-hidden="true" />
            </span>
            <span className="min-w-0 truncate me-auto font-medium" title={words}>{words}</span>
            {trouble && (
              <>
                <button type="button" className={cn(BUTTON, 'px-2')} title={tr('ask.mail.reviewTitle')} onClick={() => void openDrafts()}>{tr('ask.mail.review')}</button>
                <button type="button" className={cn(BUTTON, 'w-7')} aria-label={tr('ask.mail.dismiss')} title={tr('ask.mail.dismiss')} onClick={() => outbox.dismiss(mail.id)}>
                  <X className="w-3.5 h-3.5" aria-hidden="true" />
                </button>
              </>
            )}
          </li>
        );
      })}
    </ul>
  );
}
