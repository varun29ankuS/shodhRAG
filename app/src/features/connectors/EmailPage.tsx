import React, { useCallback, useEffect, useId, useRef, useState } from 'react';
import { ArrowLeft, CheckCircle2, ChevronRight, KeyRound, LogOut, RefreshCw, Trash2, XCircle } from 'lucide-react';
import { cn } from '../../lib/utils';
import { notify } from '../../lib/notify';
import { formatDate } from '../../i18n/format';
import { tr } from '../../i18n/tr';
import { StaleNotice } from '../../components/ui/StaleNotice';
import { SwitchRow } from '../../components/PrivacySettings';
import { emailApi } from './emailApi';
import {
  GMAIL_IMAP_PAGE,
  activityLine,
  emailError,
  emailPill,
  problemOf,
  serverLine,
  tileConnected,
  type EmailActivityItem,
  type EmailDraft,
  type EmailStatus,
  type EmailTabId,
  type EmailTile,
  type EmailWizardState,
} from './emailModel';
import { ServiceMark } from './ServiceMark';
import { EmailSetup, ProblemCard, openPage } from './EmailSetup';
import { EMAIL_TABS, emailTabLabel, moveTab } from './navigation';
import { stalePill } from './slackModel';
import { Callout, DANGER_BUTTON, INPUT, LABEL, OUTLINE_BUTTON, PRIMARY_BUTTON, QUIET_BUTTON, Section, Skeleton, StatusPill, TABLIST, tabClass } from './ui';
import type { EmailStatusState } from './useEmailStatus';

const WHEN: Intl.DateTimeFormatOptions = { day: 'numeric', month: 'short', hour: '2-digit', minute: '2-digit' };

/** Loads a list when its tab opens and when asked again. */
function useList<T>(read: () => Promise<T[]>) {
  const [items, setItems] = useState<T[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  const load = useCallback(async () => {
    setLoading(true);
    try {
      setItems(await read());
      setError(null);
    } catch (err) {
      setError(emailError(err).message);
    } finally {
      setLoading(false);
    }
  }, [read]);
  useEffect(() => {
    void load();
  }, [load]);
  return { items, error, loading, load };
}

function ListState({ items, error, empty }: { items: unknown[] | null; error: string | null; empty: string }) {
  if (error) return <Callout tone="error" role="alert">{error}</Callout>;
  if (items === null) return <Skeleton className="h-10 w-full" />;
  return items.length === 0 ? <p className="m-0 text-small text-shodh-text-muted">{empty}</p> : null;
}

function RefreshButton({ loading, onClick }: { loading: boolean; onClick: () => void }) {
  return (
    <button type="button" className={QUIET_BUTTON} disabled={loading} onClick={onClick}>
      <RefreshCw className={cn('w-3.5 h-3.5', loading && 'animate-spin motion-reduce:animate-none')} aria-hidden="true" /> {tr('connectors.emailPage.refresh')}
    </button>
  );
}

function PasswordForm({ status, onStatus, onClose }: { status: EmailStatus; onStatus: (s: EmailStatus) => void; onClose: () => void }) {
  const [password, setPassword] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<{ code: string; message: string } | null>(null);
  const id = useId();
  const save = async (e: React.FormEvent) => {
    e.preventDefault();
    if (busy || password.trim() === '') return;
    setBusy(true);
    setError(null);
    try {
      onStatus(await emailApi.newPassword(password));
      setPassword('');
      onClose();
    } catch (err) {
      setError(emailError(err));
    } finally {
      setBusy(false);
    }
  };
  const problem = error ? problemOf(error.code, error.message, status) : null;
  return (
    <form onSubmit={e => void save(e)} className="flex flex-col gap-3 rounded-xl border border-shodh-border bg-shodh-surface p-5 max-w-[560px]">
      <label htmlFor={id} className={LABEL}>{status.appPasswordPage ? tr('connectors.emailPage.appPassword') : tr('connectors.emailPage.password')}</label>
      <input
        id={id}
        type="password"
        autoComplete="off"
        autoFocus
        value={password}
        disabled={busy}
        onChange={e => setPassword(e.target.value)}
        className={cn(INPUT, 'font-mono')}
      />
      {problem && (
        <p role="alert" className="m-0 text-small text-shodh-warning">
          <span className="font-medium">{problem.title}</span>{problem.help ? ` · ${problem.help}` : ''}
        </p>
      )}
      <div className="flex items-center gap-2">
        <button type="button" className={QUIET_BUTTON} disabled={busy} onClick={onClose}>{tr('connectors.emailPage.cancel')}</button>
        <button type="submit" className={cn(PRIMARY_BUTTON, 'ms-auto')} disabled={busy || password.trim() === ''}>
          {busy ? tr('connectors.emailPage.connecting') : tr('connectors.emailPage.connect')}
        </button>
      </div>
    </form>
  );
}

function OverviewTab({ status, onStatus }: { status: EmailStatus; onStatus: (s: EmailStatus) => void }) {
  const [busy, setBusy] = useState(false);
  const [asking, setAsking] = useState<'password' | 'disconnect' | null>(null);
  const [deleteDrafts, setDeleteDrafts] = useState(false);
  const problem = status.state === 'problem' && status.problem ? problemOf(status.problem, null, status) : null;

  const run = async (action: () => Promise<EmailStatus>, failure: string) => {
    setBusy(true);
    try {
      onStatus(await action());
    } catch (err) {
      notify.error(failure, { description: emailError(err).message });
    } finally {
      setBusy(false);
    }
  };
  const act = () => {
    if (problem?.action === 'retry') void run(() => emailApi.retry(), tr('connectors.emailPage.retryFailed'));
    else if (problem?.action === 'servers') setAsking('disconnect');
    else if (problem?.action === 'imap_page') openPage(GMAIL_IMAP_PAGE);
    else {
      if (problem?.action === 'app_password' && status.appPasswordPage) openPage(status.appPasswordPage);
      setAsking('password');
    }
  };

  return (
    <div className="flex flex-col gap-6">
      {status.state === 'local_only' && <Callout tone="neutral" role="status">{tr('connectors.emailPage.localOnly')}</Callout>}
      {problem && <ProblemCard problem={problem} busy={busy} onAct={act} />}
      {asking === 'password' && <PasswordForm status={status} onStatus={onStatus} onClose={() => setAsking(null)} />}
      {asking === 'disconnect' && (
        <div role="alertdialog" aria-labelledby="email-disconnect-title" className="flex flex-col gap-3 rounded-xl border border-shodh-error/40 bg-shodh-surface p-5">
          <h3 id="email-disconnect-title" className="m-0 text-body font-semibold text-shodh-text">{tr('connectors.emailPage.disconnectAsk')}</h3>
          <p className="m-0 text-small text-shodh-text-secondary">{tr('connectors.emailPage.disconnectDetail')}</p>
          {status.drafts > 0 && (
            <label className="flex items-center gap-2 text-small text-shodh-text">
              <input type="checkbox" checked={deleteDrafts} onChange={e => setDeleteDrafts(e.target.checked)} />
              {tr('connectors.emailPage.deleteDrafts', { count: status.drafts })}
            </label>
          )}
          <div className="flex flex-wrap items-center gap-2">
            <button type="button" className={DANGER_BUTTON} disabled={busy} onClick={() => void run(() => emailApi.disconnect(deleteDrafts), tr('connectors.emailPage.disconnectFailed'))}>
              <LogOut className="w-3.5 h-3.5" aria-hidden="true" /> {tr('connectors.emailPage.disconnect')}
            </button>
            <button type="button" className={QUIET_BUTTON} autoFocus disabled={busy} onClick={() => setAsking(null)}>{tr('connectors.emailPage.cancel')}</button>
          </div>
        </div>
      )}

      <Section title={tr('connectors.emailPage.mailbox')}>
        <dl className="m-0 grid grid-cols-[auto_1fr] gap-x-4 gap-y-1.5 rounded-lg border border-shodh-border-subtle bg-shodh-surface p-4 text-small">
          <dt className="text-shodh-text-muted">{tr('connectors.emailPage.address')}</dt>
          <dd className="m-0 min-w-0 break-all text-shodh-text">{status.address}</dd>
          {status.name && (
            <>
              <dt className="text-shodh-text-muted">{tr('connectors.emailPage.name')}</dt>
              <dd className="m-0 min-w-0 break-words text-shodh-text">{status.name}</dd>
            </>
          )}
          <dt className="text-shodh-text-muted">{tr('connectors.emailPage.receiving')}</dt>
          <dd className="m-0 min-w-0 break-all text-shodh-text">{status.imap ? serverLine(status.imap) : ''}</dd>
          <dt className="text-shodh-text-muted">{tr('connectors.emailPage.sending')}</dt>
          <dd className="m-0 min-w-0 break-all text-shodh-text">{status.smtp ? serverLine(status.smtp) : ''}</dd>
        </dl>
        {asking === null && (
          <div className="flex flex-wrap items-center gap-2">
            {status.state !== 'local_only' && (
              <button type="button" className={OUTLINE_BUTTON} disabled={busy} onClick={() => setAsking('password')}>
                <KeyRound className="w-3.5 h-3.5" aria-hidden="true" /> {tr('connectors.emailAction.password')}
              </button>
            )}
            <button type="button" className={DANGER_BUTTON} disabled={busy} onClick={() => setAsking('disconnect')}>
              <LogOut className="w-3.5 h-3.5" aria-hidden="true" /> {tr('connectors.emailPage.disconnect')}
            </button>
          </div>
        )}
      </Section>

      <Section title={tr('connectors.emailPage.byItself')}>
        <SwitchRow
          label={tr('connectors.emailPage.watch')}
          checked={status.watch}
          disabled={busy || status.state === 'local_only'}
          onChange={on => void run(() => emailApi.setWatch(on), tr('connectors.emailPage.watchFailed'))}
        />
        {status.watchStopped && (
          <div role="status" className="flex flex-wrap items-center gap-2 text-small text-shodh-warning">
            {tr('connectors.emailPage.watchStopped')}
            {/* With a problem on the page, its card has the way on. */}
            {!problem && status.state !== 'local_only' && (
              <button type="button" className={OUTLINE_BUTTON} disabled={busy} onClick={() => void run(() => emailApi.retry(), tr('connectors.emailPage.retryFailed'))}>
                {tr('connectors.emailAction.retry')}
              </button>
            )}
          </div>
        )}
      </Section>

      <Section title={tr('connectors.emailPage.rules')}>
        <ul className="m-0 ps-5 list-disc flex flex-col gap-1 text-small text-shodh-text-secondary max-w-[70ch]">
          <li>{tr('connectors.emailPage.ruleSend')}</li>
          <li>{tr('connectors.emailPage.ruleChange')}</li>
          <li>{tr('connectors.emailPage.ruleCopy')}</li>
          <li>{tr('connectors.emailPage.ruleWatch')}</li>
          <li>{tr('connectors.emailPage.cloudModel')}</li>
        </ul>
      </Section>
    </div>
  );
}

const readDrafts = () => emailApi.drafts();
const readActivity = () => emailApi.activity(100);

function DraftsTab() {
  const { items, error, loading, load } = useList<EmailDraft>(readDrafts);
  const [busy, setBusy] = useState<string | null>(null);
  const remove = async (id: string) => {
    setBusy(id);
    try {
      await emailApi.deleteDraft(id);
      await load();
    } catch (err) {
      notify.error(tr('connectors.emailPage.draftNotDeleted'), { description: emailError(err).message });
    } finally {
      setBusy(null);
    }
  };
  return (
    <Section title={tr('connectors.emailTab.drafts')} description={tr('connectors.emailPage.draftsDetail')} actions={<RefreshButton loading={loading} onClick={() => void load()} />}>
      <ListState items={items} error={error} empty={tr('connectors.emailPage.noDrafts')} />
      {items && items.length > 0 && (
        <ul className="m-0 p-0 list-none flex flex-col gap-2">
          {items.map(draft => (
            <li key={draft.id} className="rounded-lg border border-shodh-border-subtle">
              <details className="px-3 py-2.5">
                <summary className="cursor-pointer text-small text-shodh-text break-words">
                  <span className="font-medium">{draft.subject || tr('ask.emailPrompt.noSubject')}</span>
                  <span className="text-shodh-text-muted">
                    {` · ${[...draft.to, ...draft.cc, ...draft.bcc].map(p => p.address).join(', ')} · ${formatDate(new Date(draft.updatedAt), WHEN)}`}
                  </span>
                  {draft.maybeSent && <span className="ms-2 text-shodh-warning">{tr('connectors.emailPage.checkSent')}</span>}
                </summary>
                <p className="m-0 mt-2 whitespace-pre-wrap break-words text-small text-shodh-text-secondary max-h-80 overflow-y-auto scrollbar-thin">{draft.text}</p>
                <button type="button" className={cn(DANGER_BUTTON, 'mt-2')} disabled={busy !== null} onClick={() => void remove(draft.id)}>
                  <Trash2 className="w-3.5 h-3.5" aria-hidden="true" /> {tr('connectors.emailPage.deleteDraft')}
                </button>
              </details>
            </li>
          ))}
        </ul>
      )}
    </Section>
  );
}

function ActivityTab() {
  const { items, error, loading, load } = useList<EmailActivityItem>(readActivity);
  return (
    <Section title={tr('connectors.emailTab.activity')} description={tr('connectors.emailPage.activityDetail')} actions={<RefreshButton loading={loading} onClick={() => void load()} />}>
      <ListState items={items} error={error} empty={tr('connectors.emailPage.nothingYet')} />
      {items && items.length > 0 && (
        <ul className="m-0 p-0 list-none flex flex-col rounded-lg border border-shodh-border-subtle divide-y divide-shodh-border-subtle">
          {items.map((item, i) => (
            <li key={`${item.at}-${i}`} className="flex items-start gap-2.5 px-3 py-2.5">
              {item.ok
                ? <CheckCircle2 className="w-4 h-4 mt-0.5 shrink-0 text-shodh-success" aria-hidden="true" />
                : <XCircle className="w-4 h-4 mt-0.5 shrink-0 text-shodh-error" aria-hidden="true" />}
              <span className="min-w-0 flex-1 text-small text-shodh-text break-words">{activityLine(item)}</span>
              <span className="shrink-0 text-caption text-shodh-text-muted tabular-nums">{formatDate(new Date(item.at), WHEN)}</span>
            </li>
          ))}
        </ul>
      )}
    </Section>
  );
}

/**
 * The page of the Gmail or the Other email tile: its setup until that kind of mailbox is
 * connected, then the mailbox, the drafts kept in Shodh and what was done.
 */
export function EmailPage({
  tile,
  name,
  email,
  wizard,
  onWizard,
  tab,
  onTab,
  onBack,
}: {
  tile: EmailTile;
  name: string;
  email: EmailStatusState;
  wizard: EmailWizardState;
  onWizard: (next: EmailWizardState) => void;
  tab: EmailTabId;
  onTab: (tab: EmailTabId) => void;
  onBack: () => void;
}) {
  const { status, loadError, setStatus, retry } = email;
  const tabRefs = useRef<Partial<Record<EmailTabId, HTMLButtonElement | null>>>({});
  const pill = status ? (loadError ? stalePill(emailPill(status, tile)) : emailPill(status, tile)) : null;
  return (
    <div className="flex flex-col gap-5">
      <nav aria-label={tr('connectors.emailPage.breadcrumb')} className="flex items-center gap-1 text-small">
        <button type="button" className={cn(QUIET_BUTTON, '-ms-2.5')} data-connectors-back="" onClick={onBack}>
          <ArrowLeft className="w-3.5 h-3.5" aria-hidden="true" /> {tr('connectors.emailPage.connectors')}
        </button>
        <ChevronRight className="w-3.5 h-3.5 text-shodh-text-faint" aria-hidden="true" />
        <span aria-current="page" className="text-shodh-text font-medium">{name}</span>
      </nav>
      {status && loadError && <StaleNotice error={loadError} onRetry={retry} />}
      <header className="flex items-start gap-3.5">
        <ServiceMark service={tile} size="lg" />
        <div className="flex-1 min-w-0">
          <div className="flex flex-wrap items-center gap-x-2.5 gap-y-1">
            <h2 className="m-0 text-title font-semibold text-shodh-text">{name}</h2>
            <span role="status" aria-live="polite">{pill && <StatusPill pill={pill} />}</span>
          </div>
          <p className="m-0 mt-0.5 text-small text-shodh-text-secondary break-words">{pill?.team ?? tr('connectors.emailPage.lede')}</p>
        </div>
      </header>
      {!status ? (
        loadError ? (
          <Callout tone="error" role="alert">
            <p className="m-0">{loadError}</p>
            <button type="button" className={cn(OUTLINE_BUTTON, 'mt-2')} onClick={retry}>{tr('connectors.emailAction.retry')}</button>
          </Callout>
        ) : (
          <Skeleton className="h-48 w-full" />
        )
      ) : !tileConnected(status, tile) ? (
        <EmailSetup key={tile} tile={tile} status={status} wizard={wizard} onWizard={onWizard} onStatus={setStatus} />
      ) : (
        <>
          <div role="tablist" aria-label={tr('connectors.emailPage.sections', { name })} className={TABLIST}>
            {EMAIL_TABS.map(t => (
              <button
                key={t}
                ref={el => { tabRefs.current[t] = el; }}
                type="button"
                role="tab"
                id={`email-tab-${t}`}
                aria-selected={tab === t}
                aria-controls={`email-panel-${t}`}
                tabIndex={tab === t ? 0 : -1}
                onClick={() => onTab(t)}
                onKeyDown={e => {
                  const next = moveTab(t, e.key, EMAIL_TABS);
                  if (!next) return;
                  e.preventDefault();
                  onTab(next);
                  tabRefs.current[next]?.focus();
                }}
                className={tabClass(tab === t)}
              >
                {emailTabLabel(t)}
              </button>
            ))}
          </div>
          <div role="tabpanel" id={`email-panel-${tab}`} aria-labelledby={`email-tab-${tab}`}>
            {tab === 'drafts' ? <DraftsTab /> : tab === 'activity' ? <ActivityTab /> : <OverviewTab status={status} onStatus={setStatus} />}
          </div>
        </>
      )}
    </div>
  );
}
