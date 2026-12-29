import React, { useEffect, useRef, useState } from 'react';
import { FileText, Mail, TriangleAlert } from 'lucide-react';
import { cn } from '../../lib/utils';
import { useConversationOn } from '../listen/conversing';
import { formatNumber } from '../../i18n/format';
import { tr } from '../../i18n/tr';
import { APPROVAL_SETTLE_MS } from './approvalGuard';
import { outbox } from './outbox';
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

/** What holds `end` and has more than it can show, if anything does. */
function scrollerOf(end: HTMLElement | null): HTMLElement | null {
  for (let box = end?.parentElement; box; box = box.parentElement) {
    const { overflowY } = getComputedStyle(box);
    if (box.scrollHeight > box.clientHeight + 1 && (overflowY === 'auto' || overflowY === 'scroll')) return box;
  }
  return null;
}

/** Scrolls what holds `end` on by a little less than what it shows, so no line is skipped. */
function showMore(end: HTMLElement | null, covered: number): void {
  const box = scrollerOf(end);
  if (box) box.scrollBy({ top: Math.max(40, box.clientHeight - covered - 40) });
  else end?.scrollIntoView({ block: 'end' });
}

function fileSize(bytes: number): string {
  return bytes >= 1024 * 1024
    ? tr('ask.emailPrompt.mb', { size: formatNumber(Math.round(bytes / 104857.6) / 10) })
    : tr('ask.emailPrompt.kb', { size: formatNumber(Math.max(1, Math.ceil(bytes / 1024))) });
}

/**
 * Sending an email, or saving a draft to the mailbox: every recipient, the subject, the
 * files and the whole text, as they leave. "Don't send" has the focus, so nothing is sent
 * by an Enter meant for something else. The buttons stay in view while the message scrolls,
 * and there is a yes only once its end has been on screen for a moment (the wait of
 * `approvalGuard`, which starts when the prompt does); until then the button goes on.
 */
export function EmailPrompt({
  mail,
  onYes,
  onNo,
  promptRef,
  compact = false,
  plain = false,
}: {
  /** `null`: the message could not be shown whole, so there is no yes. */
  mail: EmailPreview | null;
  onYes: (() => void) | null;
  onNo: () => void;
  /** The prompt's element: `ApprovalPrompt` brings its start into view. */
  promptRef: React.Ref<HTMLDivElement>;
  compact?: boolean;
  /** `ApprovalPrompt`'s: no focus, and no keys named. */
  plain?: boolean;
}) {
  const noRef = useRef<HTMLButtonElement>(null);
  const keys = !useConversationOn() && !plain;
  useEffect(() => {
    if (plain) return;
    const active = document.activeElement;
    const typing = active !== null && (active.tagName === 'TEXTAREA' || active.tagName === 'INPUT' || (active as HTMLElement).isContentEditable);
    if (!typing) noRef.current?.focus({ preventScroll: true });
  }, [plain]);
  const endRef = useRef<HTMLDivElement>(null);
  const footerRef = useRef<HTMLDivElement>(null);
  const [seen, setSeen] = useState(false);
  const seenAt = useRef(Infinity);
  /**
   * There is more to show: the message is longer than its place, or its end is still not on
   * screen after the wait. Until one of the two is known the button is not drawn, so a message
   * that is only just coming into view never offers a "Show more" that goes away by itself.
   */
  const [more, setMore] = useState(false);
  useEffect(() => {
    const end = endRef.current;
    const box = scrollerOf(end);
    // Further down than the few pixels the prompt rises as it comes in.
    if (end && box && end.getBoundingClientRect().bottom > box.getBoundingClientRect().bottom + 8) setMore(true);
    const timer = window.setTimeout(() => setMore(true), APPROVAL_SETTLE_MS);
    return () => window.clearTimeout(timer);
  }, []);
  useEffect(() => {
    const end = endRef.current;
    if (!end) return;
    const observer = new IntersectionObserver(entries => {
      // The buttons come before `end`, so it shows only when they cover nothing.
      if (!entries.some(entry => entry.intersectionRatio > 0)) return;
      seenAt.current = Math.min(seenAt.current, performance.now());
      setSeen(true);
    }, { threshold: [0, 0.25, 0.5, 1] });
    observer.observe(end);
    return () => observer.disconnect();
  }, []);
  const sends = mail?.action !== 'saveDraft';
  useEffect(() => {
    if (mail && sends) outbox.expect();
  }, [mail, sends]);
  const yes = () => onYes?.();
  const press = (event: React.MouseEvent<HTMLButtonElement>) => {
    if (!seen) showMore(endRef.current, footerRef.current?.offsetHeight ?? 0);
    // The button may just have turned into the yes, under a click already on its way.
    else if (performance.now() - seenAt.current >= APPROVAL_SETTLE_MS) {
      // Only the user's own press of the button that sends is seen off.
      if (sends && event.nativeEvent.isTrusted) {
        const { left, top, width, height } = event.currentTarget.getBoundingClientRect();
        outbox.answer({ x: left, y: top, w: width, h: height }, yes);
      } else yes();
    }
  };
  const recipients = mail ? mail.to.length + mail.cc.length + mail.bcc.length : 0;
  const title = !mail
    ? tr('ask.emailPrompt.broken')
    : sends ? tr('ask.emailPrompt.send') : tr('ask.emailPrompt.saveDraft');
  return (
    <div
      ref={promptRef}
      role="group"
      aria-label={title}
      data-testid={EMAIL_PROMPT}
      // A key held down answers nothing: not this prompt, nor the ones that follow it.
      onKeyDown={event => {
        if (event.repeat && (event.key === 'Enter' || event.key === ' ')) event.preventDefault();
      }}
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
          <dl className="m-0 grid grid-cols-[auto_1fr] gap-x-3 gap-y-1 rounded-lg bg-shodh-raised px-3 py-2 text-small">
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
            role="region"
            aria-label={tr('ask.emailPrompt.text')}
            className="rounded-lg border border-shodh-border-subtle px-3 py-2 text-small leading-[1.55] text-shodh-text whitespace-pre-wrap break-words"
          >
            {revealInMail(mail.text) || tr('ask.emailPrompt.noText')}
          </div>
        </>
      )}
      <div ref={footerRef} className="sticky bottom-0 -my-1 py-1.5 flex items-center gap-2 bg-shodh-surface">
        {onYes && mail && (
          <button
            type="button"
            onClick={press}
            className={cn(
              'inline-flex items-center gap-2 h-8 px-3 rounded-lg text-small font-semibold transition-colors duration-micro',
              seen ? 'approval-settle bg-shodh-accent text-shodh-on-accent hover:bg-shodh-accent-hover' : 'border border-shodh-border text-shodh-text hover:bg-shodh-raised-2',
              !seen && !more && 'invisible',
              FOCUS_RING,
            )}
          >
            {!seen && more ? tr('ask.emailPrompt.more') : sends ? tr('ask.emailPrompt.yesSend') : tr('ask.emailPrompt.yesDraft')}
          </button>
        )}
        <button
          ref={noRef}
          type="button"
          onClick={onNo}
          className={cn('inline-flex items-center gap-2 h-8 px-3 rounded-lg text-small font-medium text-shodh-text-secondary bg-shodh-raised-2 hover:bg-shodh-pressed hover:text-shodh-text transition-colors duration-micro', FOCUS_RING)}
        >
          {sends ? tr('ask.emailPrompt.noSend') : tr('ask.emailPrompt.noDraft')}
          {keys && <kbd className="font-mono text-caption opacity-70">{tr('ask.emailPrompt.esc')}</kbd>}
        </button>
      </div>
      <div ref={endRef} aria-hidden="true" className="h-px -mt-2 shrink-0" />
    </div>
  );
}
