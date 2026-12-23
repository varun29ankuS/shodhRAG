import React, { useEffect, useRef } from 'react';
import { FileText, Mail, TriangleAlert } from 'lucide-react';
import { cn } from '../../lib/utils';
import { formatNumber } from '../../i18n/format';
import { tr } from '../../i18n/tr';
import { revealInMail, type EmailPerson, type EmailPreview } from './emailPreview';

const FOCUS_RING =
  'focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2 focus-visible:ring-offset-shodh-surface';

/** The prompt that shows a whole message (the launch tour looks for it). */
export const EMAIL_PROMPT = 'email-prompt';

function Note({ children }: { children: React.ReactNode }) {
  return (
    <span className="shrink-0 rounded px-1.5 text-caption font-medium bg-shodh-warning-soft text-shodh-warning">{children}</span>
  );
}

/** One person: the name as sent, and always the address the message goes to. */
function PersonLine({ person }: { person: EmailPerson }) {
  return (
    <li className="flex flex-wrap items-baseline gap-x-2 gap-y-0.5 min-w-0">
      {person.name && <span className="text-shodh-text break-words min-w-0">{revealInMail(person.name)}</span>}
      <span className={cn('break-all min-w-0', person.name ? 'text-shodh-text-secondary' : 'text-shodh-text')}>{revealInMail(person.address)}</span>
      {person.misleading && <Note>{tr('ask.emailPrompt.misleading')}</Note>}
      {person.isNew && <Note>{tr('ask.emailPrompt.new')}</Note>}
    </li>
  );
}

function People({ label, people }: { label: string; people: EmailPerson[] }) {
  if (people.length === 0) return null;
  return (
    <>
      <dt className="text-shodh-text-muted whitespace-nowrap">{label}</dt>
      <dd className="m-0 min-w-0">
        <ul className="m-0 p-0 list-none flex flex-col gap-0.5">
          {people.map((person, i) => <PersonLine key={`${person.address}-${i}`} person={person} />)}
        </ul>
      </dd>
    </>
  );
}

function fileSize(bytes: number): string {
  return bytes >= 1024 * 1024
    ? tr('ask.emailPrompt.mb', { size: formatNumber(Math.round(bytes / 104857.6) / 10) })
    : tr('ask.emailPrompt.kb', { size: formatNumber(Math.max(1, Math.ceil(bytes / 1024))) });
}

/**
 * Sending an email, or saving a draft to the mailbox: every recipient, the subject, the
 * files and the whole text, as they leave. "Don't send" has the focus, so nothing is sent
 * by an Enter meant for something else.
 */
export function EmailPrompt({
  mail,
  onYes,
  onNo,
  compact = false,
}: {
  /** `null`: the message could not be shown whole, so there is no yes. */
  mail: EmailPreview | null;
  onYes: (() => void) | null;
  onNo: () => void;
  compact?: boolean;
}) {
  const noRef = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    const active = document.activeElement;
    const typing = active !== null && (active.tagName === 'TEXTAREA' || active.tagName === 'INPUT' || (active as HTMLElement).isContentEditable);
    if (!typing) noRef.current?.focus({ preventScroll: true });
  }, []);
  const sends = mail?.action !== 'saveDraft';
  const recipients = mail ? mail.to.length + mail.cc.length + mail.bcc.length : 0;
  const title = !mail
    ? tr('ask.emailPrompt.broken')
    : sends ? tr('ask.emailPrompt.send') : tr('ask.emailPrompt.saveDraft');
  return (
    <div
      role="group"
      aria-label={title}
      data-testid={EMAIL_PROMPT}
      className={cn('ask-rise rounded-xl border border-shodh-warning/60 bg-shodh-surface flex flex-col gap-2.5', compact ? 'p-2.5' : 'p-3.5')}
    >
      <div className="flex items-start gap-2">
        <Mail className="w-4 h-4 mt-px shrink-0 text-shodh-warning" aria-hidden="true" />
        <div className="min-w-0">
          <p className="m-0 text-small font-semibold text-shodh-text">{title}</p>
          <p className="m-0 text-caption text-shodh-text-muted break-words">
            {!mail
              ? tr('ask.emailPrompt.brokenDetail')
              : sends ? (recipients === 1 ? tr('ask.emailPrompt.onePerson') : tr('ask.emailPrompt.people', { count: recipients })) : tr('ask.emailPrompt.toMailbox')}
          </p>
        </div>
      </div>
      {mail?.maybeSent && (
        <p role="alert" className="m-0 flex items-start gap-1.5 text-small text-shodh-warning">
          <TriangleAlert className="w-3.5 h-3.5 mt-0.5 shrink-0" aria-hidden="true" />
          {tr('ask.emailPrompt.maybeSent')}
        </p>
      )}
      {mail && (
        <>
          <dl className="m-0 grid grid-cols-[auto_1fr] gap-x-3 gap-y-1 rounded-lg bg-shodh-raised px-3 py-2 text-small max-h-64 overflow-y-auto scrollbar-thin">
            <dt className="text-shodh-text-muted whitespace-nowrap">{tr('ask.emailPrompt.from')}</dt>
            <dd className="m-0 min-w-0 text-shodh-text break-all">
              {mail.from.name ? `${revealInMail(mail.from.name)} · ${mail.from.address}` : mail.from.address}
            </dd>
            <People label={tr('ask.emailPrompt.to')} people={mail.to} />
            <People label={tr('ask.emailPrompt.cc')} people={mail.cc} />
            <People label={tr('ask.emailPrompt.bcc')} people={mail.bcc} />
            {mail.answers && (
              <>
                <dt className="text-shodh-text-muted whitespace-nowrap">{tr('ask.emailPrompt.answers')}</dt>
                <dd className="m-0 min-w-0 text-shodh-text break-words">{revealInMail(mail.answers)}</dd>
              </>
            )}
            <dt className="text-shodh-text-muted whitespace-nowrap">{tr('ask.emailPrompt.subject')}</dt>
            <dd className="m-0 min-w-0 text-shodh-text font-medium break-words">{revealInMail(mail.subject) || tr('ask.emailPrompt.noSubject')}</dd>
            {mail.files.length > 0 && (
              <>
                <dt className="text-shodh-text-muted whitespace-nowrap">{tr('ask.emailPrompt.files')}</dt>
                <dd className="m-0 min-w-0">
                  <ul className="m-0 p-0 list-none flex flex-col gap-0.5">
                    {mail.files.map((file, i) => (
                      <li key={`${file.name}-${i}`} className="flex items-baseline gap-1.5 min-w-0 text-shodh-text">
                        <FileText className="w-3.5 h-3.5 shrink-0 self-center text-shodh-text-muted" aria-hidden="true" />
                        <span className="break-all min-w-0">{revealInMail(file.name)}</span>
                        <span className="shrink-0 text-caption text-shodh-text-muted">{fileSize(file.size)}</span>
                      </li>
                    ))}
                  </ul>
                </dd>
              </>
            )}
          </dl>
          <div
            tabIndex={0}
            role="region"
            aria-label={tr('ask.emailPrompt.text')}
            className={cn('rounded-lg border border-shodh-border-subtle px-3 py-2 text-small leading-[1.55] text-shodh-text whitespace-pre-wrap break-words overflow-y-auto scrollbar-thin', compact ? 'max-h-48' : 'max-h-80', FOCUS_RING)}
          >
            {revealInMail(mail.text) || tr('ask.emailPrompt.noText')}
          </div>
        </>
      )}
      <div className="flex items-center gap-2">
        {onYes && mail && (
          <button
            type="button"
            onClick={onYes}
            className={cn('inline-flex items-center gap-2 h-8 px-3 rounded-lg text-small font-semibold bg-shodh-accent text-shodh-on-accent hover:bg-shodh-accent-hover transition-colors duration-micro', FOCUS_RING)}
          >
            {sends ? tr('ask.emailPrompt.yesSend') : tr('ask.emailPrompt.yesDraft')}
          </button>
        )}
        <button
          ref={noRef}
          type="button"
          onClick={onNo}
          className={cn('inline-flex items-center gap-2 h-8 px-3 rounded-lg text-small font-medium text-shodh-text-secondary bg-shodh-raised-2 hover:bg-shodh-pressed hover:text-shodh-text transition-colors duration-micro', FOCUS_RING)}
        >
          {sends ? tr('ask.emailPrompt.noSend') : tr('ask.emailPrompt.noDraft')}
          <kbd className="font-mono text-caption opacity-70">{tr('ask.emailPrompt.esc')}</kbd>
        </button>
      </div>
    </div>
  );
}
