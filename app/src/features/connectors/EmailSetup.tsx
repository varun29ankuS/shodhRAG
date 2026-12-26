import React, { useEffect, useId, useRef, useState } from 'react';
import { openUrl } from '@tauri-apps/plugin-opener';
import { Check, ExternalLink, Loader2 } from 'lucide-react';
import { cn } from '../../lib/utils';
import { notify } from '../../lib/notify';
import { tr } from '../../i18n/tr';
import { emailApi } from './emailApi';
import {
  EMPTY_EMAIL_WIZARD,
  GMAIL_IMAP_PAGE,
  afterLookup,
  connectRequest,
  emailError,
  emailSteps,
  looksLikeAddress,
  problemOf,
  serverLine,
  serverOf,
  type EmailStatus,
  type EmailStep,
  type EmailTile,
  type EmailWizardState,
  type Problem,
  type TypedServer,
} from './emailModel';
import { Callout, FOCUS_RING, INPUT, LABEL, OUTLINE_BUTTON, PRIMARY_BUTTON, QUIET_BUTTON } from './ui';

export function openPage(url: string) {
  void openUrl(url).catch(err => notify.error(tr('connectors.emailPage.pageNotOpened'), { description: emailError(err).message }));
}

/** A problem, what to know about it, and the one thing to do. */
export function ProblemCard({ problem, busy = false, onAct }: { problem: Problem; busy?: boolean; onAct: () => void }) {
  return (
    <Callout tone="warning" role="alert">
      <div className="flex flex-wrap items-center gap-3" data-email-problem="">
        <div className="min-w-0 flex-1">
          <p className="m-0 font-medium text-shodh-text">{problem.title}</p>
          {problem.help && <p className="m-0 mt-0.5 break-words">{problem.help}</p>}
        </div>
        <button type="button" className={OUTLINE_BUTTON} disabled={busy} onClick={onAct}>
          {busy && <Loader2 className="w-3.5 h-3.5 animate-spin motion-reduce:animate-none" aria-hidden="true" />}
          {problem.label}
        </button>
      </div>
    </Callout>
  );
}

function ServerFields({ label, server, disabled, onChange }: { label: string; server: TypedServer; disabled: boolean; onChange: (next: TypedServer) => void }) {
  const id = useId();
  const wrong = server.host.trim() !== '' && serverOf(server) === null;
  return (
    <fieldset className="m-0 p-0 border-0 flex flex-col gap-1.5" disabled={disabled}>
      <legend className={cn(LABEL, 'p-0 mb-1.5')}>{label}</legend>
      <div className="flex flex-wrap gap-2">
        <input
          id={`${id}-host`}
          aria-label={tr('connectors.emailPage.host', { label })}
          value={server.host}
          spellCheck={false}
          autoComplete="off"
          aria-invalid={wrong}
          onChange={e => onChange({ ...server, host: e.target.value })}
          className={cn(INPUT, 'flex-1 min-w-[180px]', wrong && 'border-shodh-error')}
        />
        <input
          aria-label={tr('connectors.emailPage.port', { label })}
          value={server.port}
          inputMode="numeric"
          autoComplete="off"
          onChange={e => onChange({ ...server, port: e.target.value })}
          className={cn(INPUT, 'max-w-[84px]')}
        />
        <select
          aria-label={tr('connectors.emailPage.encryption', { label })}
          value={server.security}
          onChange={e => onChange({ ...server, security: e.target.value === 'starttls' ? 'starttls' : 'tls' })}
          className={cn(INPUT, 'max-w-[130px]')}
        >
          <option value="tls">{tr('connectors.emailPage.tls')}</option>
          <option value="starttls">{tr('connectors.emailPage.starttls')}</option>
        </select>
      </div>
    </fieldset>
  );
}

/**
 * Connecting a mailbox, one step at a time: the address (its servers are found from its
 * domain), the app password page or the servers, then the password, which goes nowhere
 * before the person has seen which servers it is for.
 */
export function EmailSetup({
  tile,
  status,
  wizard,
  onWizard,
  onStatus,
}: {
  tile: EmailTile;
  status: EmailStatus;
  wizard: EmailWizardState;
  onWizard: (next: EmailWizardState) => void;
  onStatus: (status: EmailStatus) => void;
}) {
  const [busy, setBusy] = useState(false);
  const [password, setPassword] = useState('');
  const headingRef = useRef<HTMLHeadingElement>(null);
  const passwordRef = useRef<HTMLInputElement>(null);
  const firstRender = useRef(true);
  const id = useId();
  const steps = emailSteps(tile);
  const step = wizard.step;
  const current = steps[step - 1];
  const found = wizard.found?.kind === 'found' ? wizard.found : null;
  const appPasswordPage = found?.appPasswordPage ?? null;
  const localOnly = status.state === 'local_only';
  const request = connectRequest(wizard, tile);
  const problem = wizard.error ? problemOf(wizard.error.code, wizard.error.message, { gmail: tile === 'gmail', appPasswordPage }) : null;
  const other = status.address !== null ? status.address : null;

  useEffect(() => {
    if (firstRender.current) {
      firstRender.current = false;
      return;
    }
    if (step !== 3) headingRef.current?.focus();
  }, [step]);

  // Leaving the page stops a sign-in that is still being tried.
  const busyRef = useRef(false);
  useEffect(() => () => {
    if (busyRef.current) void emailApi.cancelConnect().catch(err => console.error('The sign-in could not be stopped:', err));
  }, []);

  const go = (next: EmailStep) => onWizard({ ...wizard, step: next, error: null });

  const lookup = async () => {
    setBusy(true);
    try {
      onWizard(afterLookup(wizard, await emailApi.lookup(wizard.address.trim(), tile === 'gmail')));
    } catch (err) {
      onWizard({ ...wizard, error: emailError(err) });
    } finally {
      setBusy(false);
    }
  };

  const connect = async () => {
    if (!request) return;
    setBusy(true);
    busyRef.current = true;
    onWizard({ ...wizard, error: null });
    try {
      const next = await emailApi.connect(request, password);
      setPassword('');
      onWizard(EMPTY_EMAIL_WIZARD);
      onStatus(next);
      notify.success(tr('connectors.emailPage.connected'), { description: next.address ?? undefined });
    } catch (err) {
      const error = emailError(err);
      onWizard({ ...wizard, error: error.code === 'cancelled' ? null : error });
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  };

  const ready = !localOnly && (step === 1 ? looksLikeAddress(wizard.address) : step === 2 ? request !== null : request !== null && password.trim() !== '');

  const submit = (e: React.FormEvent) => {
    e.preventDefault();
    if (busy || !ready) return;
    if (step === 1) void lookup();
    else if (step === 2) go(3);
    else void connect();
  };

  const act = () => {
    if (!problem) return;
    if (problem.action === 'app_password' && appPasswordPage) openPage(appPasswordPage);
    else if (problem.action === 'imap_page') openPage(GMAIL_IMAP_PAGE);
    else if (problem.action === 'servers') {
      go(2);
      return;
    } else if (problem.action === 'retry') {
      if (step === 1) void lookup();
      else if (password.trim() !== '') void connect();
      else passwordRef.current?.focus();
      return;
    }
    passwordRef.current?.select();
  };

  const servers = (
    <dl className="m-0 grid grid-cols-[auto_1fr] gap-x-3 gap-y-1 rounded-lg bg-shodh-raised px-3 py-2 text-small">
      <dt className="text-shodh-text-muted">{tr('connectors.emailPage.receiving')}</dt>
      <dd className="m-0 min-w-0 break-all text-shodh-text">{request ? serverLine(request.imap) : ''}</dd>
      <dt className="text-shodh-text-muted">{tr('connectors.emailPage.sending')}</dt>
      <dd className="m-0 min-w-0 break-all text-shodh-text">{request ? serverLine(request.smtp) : ''}</dd>
    </dl>
  );

  return (
    <div className="flex flex-col gap-5" data-email-setup={tile}>
      {localOnly && <Callout tone="neutral" role="status">{tr('connectors.emailPage.localOnly')}</Callout>}
      {other && !localOnly && (
        <Callout tone="neutral" role="status">{tr('connectors.emailPage.replaces', { address: other })}</Callout>
      )}

      <nav aria-label={tr('connectors.emailPage.progress')} className="flex flex-col gap-2">
        <p aria-live="polite" className="m-0 text-caption font-medium text-shodh-text-muted">
          {tr('connectors.emailPage.stepOf', { step, count: steps.length })}
        </p>
        <ol className="m-0 p-0 list-none grid grid-cols-3 gap-2">
          {steps.map(s => {
            const done = s.step < step;
            const here = s.step === step;
            return (
              <li key={s.step} className="min-w-0">
                <button
                  type="button"
                  disabled={!done || busy}
                  aria-current={here ? 'step' : undefined}
                  onClick={() => go(s.step)}
                  className={cn('w-full flex flex-col gap-1.5 text-start rounded-md disabled:cursor-default', FOCUS_RING)}
                >
                  <span
                    aria-hidden="true"
                    className={cn('block h-1 rounded-full', here && wizard.error ? 'bg-shodh-warning' : here || done ? 'bg-shodh-accent' : 'bg-shodh-raised-2')}
                  />
                  <span className={cn('hidden sm:block truncate text-caption', here ? 'text-shodh-text font-medium' : 'text-shodh-text-muted')}>
                    {done && <Check className="inline w-3 h-3 me-1 -mt-0.5" aria-hidden="true" />}
                    {s.title}
                  </span>
                </button>
              </li>
            );
          })}
        </ol>
      </nav>

      <form onSubmit={submit} aria-labelledby={`${id}-title`} className="flex flex-col gap-4 rounded-xl border border-shodh-border bg-shodh-surface p-5">
        <div className="flex flex-col gap-1">
          <h3 id={`${id}-title`} ref={headingRef} tabIndex={-1} className="m-0 text-body-lg font-semibold text-shodh-text focus:outline-none">
            {current.title}
          </h3>
          <p className="m-0 text-small text-shodh-text-secondary max-w-[64ch]">{current.detail}</p>
        </div>

        {step === 1 && (
          <div className="flex flex-col gap-3 max-w-[480px]">
            <div className="flex flex-col gap-1.5">
              <label htmlFor={`${id}-address`} className={LABEL}>{tr('connectors.emailPage.address')}</label>
              <input
                id={`${id}-address`}
                type="email"
                autoComplete="off"
                spellCheck={false}
                autoFocus
                value={wizard.address}
                disabled={busy || localOnly}
                onChange={e => onWizard({ ...wizard, address: e.target.value, found: null, error: null })}
                className={INPUT}
              />
            </div>
            <div className="flex flex-col gap-1.5">
              <label htmlFor={`${id}-name`} className={LABEL}>{tr('connectors.emailPage.name')}</label>
              <input
                id={`${id}-name`}
                autoComplete="off"
                value={wizard.name}
                disabled={busy || localOnly}
                onChange={e => onWizard({ ...wizard, name: e.target.value })}
                className={INPUT}
              />
              <p className="m-0 text-caption text-shodh-text-muted">{tr('connectors.emailPage.nameHint')}</p>
            </div>
            {wizard.found?.kind === 'unsupported' && (
              <Callout tone="warning" role="alert">
                {wizard.found.provider === 'microsoft' ? tr('connectors.emailPage.noMicrosoft') : tr('connectors.emailPage.noProton')}
              </Callout>
            )}
          </div>
        )}

        {step === 2 && tile === 'gmail' && (
          <div className="flex flex-col gap-3">
            {appPasswordPage && (
              <button type="button" className={cn(PRIMARY_BUTTON, 'self-start')} onClick={() => openPage(appPasswordPage)}>
                <ExternalLink className="w-4 h-4" aria-hidden="true" /> {tr('connectors.emailPage.openGoogle')}
              </button>
            )}
            <ol className="m-0 ps-5 list-decimal flex flex-col gap-1 text-small text-shodh-text-secondary max-w-[64ch]">
              <li>{tr('connectors.emailPage.googleStep1')}</li>
              <li>{tr('connectors.emailPage.googleStep2')}</li>
              <li>{tr('connectors.emailPage.googleStep3')}</li>
            </ol>
            {found?.twoStepPage && (
              <p className="m-0 flex flex-wrap items-center gap-x-2 text-small text-shodh-text-muted">
                {tr('connectors.emailPage.noSetting')}
                <button type="button" className={cn(QUIET_BUTTON, '-ms-2')} onClick={() => openPage(found.twoStepPage as string)}>
                  <ExternalLink className="w-3.5 h-3.5" aria-hidden="true" /> {tr('connectors.emailPage.twoStep')}
                </button>
              </p>
            )}
          </div>
        )}

        {step === 2 && tile === 'email' && (
          <div className="flex flex-col gap-4 max-w-[560px]">
            <p className="m-0 text-small text-shodh-text" role="status">
              {found
                ? found.providerName
                  ? tr('connectors.emailPage.foundAt', { provider: found.providerName })
                  : tr('connectors.emailPage.found')
                : tr('connectors.emailPage.notFound')}
            </p>
            <ServerFields label={tr('connectors.emailPage.receiving')} server={wizard.imap} disabled={busy} onChange={imap => onWizard({ ...wizard, imap })} />
            <ServerFields label={tr('connectors.emailPage.sending')} server={wizard.smtp} disabled={busy} onChange={smtp => onWizard({ ...wizard, smtp })} />
            <div className="flex flex-col gap-1.5">
              <label htmlFor={`${id}-user`} className={LABEL}>{tr('connectors.emailPage.user')}</label>
              <input
                id={`${id}-user`}
                autoComplete="off"
                spellCheck={false}
                value={wizard.user}
                onChange={e => onWizard({ ...wizard, user: e.target.value })}
                className={INPUT}
              />
            </div>
          </div>
        )}

        {step === 3 && (
          <div className="flex flex-col gap-3 max-w-[560px]">
            <div className="flex flex-col gap-1.5">
              <label htmlFor={`${id}-password`} className={LABEL}>
                {appPasswordPage ? tr('connectors.emailPage.appPassword') : tr('connectors.emailPage.password')}
              </label>
              <input
                id={`${id}-password`}
                ref={passwordRef}
                type="password"
                autoComplete="off"
                spellCheck={false}
                autoFocus
                value={password}
                disabled={busy || localOnly}
                onChange={e => setPassword(e.target.value)}
                className={cn(INPUT, 'font-mono')}
              />
              {tile === 'email' && appPasswordPage && !problem && (
                <button type="button" className={cn(QUIET_BUTTON, 'self-start -ms-2.5')} onClick={() => openPage(appPasswordPage)}>
                  <ExternalLink className="w-3.5 h-3.5" aria-hidden="true" /> {tr('connectors.emailAction.appPassword')}
                </button>
              )}
            </div>
            <p className="m-0 text-caption font-medium text-shodh-text-muted">{tr('connectors.emailPage.goesTo')}</p>
            {servers}
            <p className="m-0 text-small text-shodh-text-secondary">{tr('connectors.emailPage.cloudModel')}</p>
          </div>
        )}

        {problem && <ProblemCard problem={problem} busy={busy} onAct={act} />}

        <div className="flex items-center gap-2 pt-1">
          {step > 1 && (
            <button
              type="button"
              className={QUIET_BUTTON}
              onClick={() => {
                if (!busy) go((step - 1) as EmailStep);
                else void emailApi.cancelConnect().catch(err => notify.error(tr('connectors.emailPage.notStopped'), { description: emailError(err).message }));
              }}
            >
              {busy ? tr('connectors.emailPage.stop') : tr('connectors.emailPage.back')}
            </button>
          )}
          <button type="submit" className={cn(PRIMARY_BUTTON, 'ms-auto')} disabled={busy || !ready}>
            {busy && <Loader2 className="w-4 h-4 animate-spin motion-reduce:animate-none" aria-hidden="true" />}
            {step === 3
              ? busy ? tr('connectors.emailPage.connecting') : tr('connectors.emailPage.connect')
              : step === 2 && tile === 'gmail' ? tr('connectors.emailPage.haveIt') : tr('connectors.emailPage.next')}
          </button>
        </div>
      </form>
    </div>
  );
}
