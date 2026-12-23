import { useEffect, useId, useRef, useState } from 'react';
import type React from 'react';
import { listen } from '@tauri-apps/api/event';
import { openUrl } from '@tauri-apps/plugin-opener';
import { Check, ExternalLink, KeyRound, Loader2, LogIn, Monitor } from 'lucide-react';
import { cn } from '../../lib/utils';
import { notify } from '../../lib/notify';
import type { ModelPickerHandle, SignInEvent } from './modelApi';
import { SIGN_IN_EVENT, connectApi, modelApi, toConnectError } from './modelApi';
import { lmStudioStatus } from './modelFormat';
import { BUTTON, INPUT, PRIMARY_BUTTON } from './controls';
import { YourOwnApiRow } from './EndpointCards';
import { isEndpointProvider } from './endpointSetup';
import type { PickerView, ProviderId, SubscriptionStatus } from './modelTypes';
import { KEY_PROVIDERS, PROVIDER_LABELS } from './modelTypes';
import { FIX_KEY_EVENT, peekFixKeyRequest, takeFixKeyRequest } from './navigation';

export { BUTTON, FOCUS_RING, INPUT, PRIMARY_BUTTON } from './controls';

/** A running sign-in, as the panel shows it. */
interface SignInProgress {
  provider: ProviderId;
  page: string | null;
  /** The sign-in also takes the code (or the browser's whole address) pasted here. */
  paste: boolean;
  message: string | null;
}

/** A sign-in that failed: which provider, why, and the page it points to (Google's verification). */
interface SignInFailure {
  provider: ProviderId;
  message: string;
  link: string | null;
}

/** The sign-in warning's block, for the launch tour (`launch_probe.rs`). */
export const SIGN_IN_WARNING = 'sign-in-warning';

function statusText(s: SubscriptionStatus): string | null {
  switch (s.state) {
    case 'connected':
      return s.accounts.length > 0 ? `Connected as ${s.accounts[0]}` : 'Connected';
    case 'expired':
      return 'Sign-in expired. Sign in again.';
    case 'signed_out':
      return null;
  }
}

/**
 * The provider whose row "Fix key" for `provider` shows. A Claude Pro/Max
 * sign-in answers as `anthropic` too, so without an Anthropic key a rejected
 * `anthropic` answer came from the sign-in.
 */
function fixTargetOf(provider: ProviderId, view: PickerView | null): ProviderId {
  if (provider !== 'anthropic' || !view) return provider;
  const hasKey = view.keys.some(k => k.provider === 'anthropic');
  const signedIn = view.subscriptions.some(s => s.provider === 'claude-sub' && s.state !== 'signed_out');
  return !hasKey && signedIn ? 'claude-sub' : provider;
}

/**
 * Settings → Model → Connect: sign in with a subscription, paste an API
 * key, run a model on this computer, or connect your own API (Sarvam or an
 * OpenAI-compatible server). The first-run setup uses it too.
 */
export function ConnectPanel({ picker }: { picker: ModelPickerHandle }) {
  const { view, reload } = picker;
  const [signIn, setSignIn] = useState<SignInProgress | null>(null);
  const [starting, setStarting] = useState<ProviderId | null>(null);
  // The failed sign-in's message, shown under the provider that failed.
  const [signInError, setSignInError] = useState<SignInFailure | null>(null);
  // "Fix key" elsewhere (the top bar, an answer's error card) asked for one provider's row.
  // Read, not taken, during render: the first render may run again before it shows.
  const [fixFor, setFixFor] = useState<ProviderId | null>(() => peekFixKeyRequest());
  const containerRef = useRef<HTMLDivElement>(null);
  const ready = view !== null;
  const fixTarget = fixFor ? fixTargetOf(fixFor, view) : null;

  useEffect(() => {
    const onRequest = () => {
      const provider = takeFixKeyRequest();
      if (provider) setFixFor(provider);
    };
    // The request made before the panel mounted (shown by the first render) is taken here.
    onRequest();
    window.addEventListener(FIX_KEY_EVENT, onRequest);
    return () => window.removeEventListener(FIX_KEY_EVENT, onRequest);
  }, []);

  // Bring the requested provider's row into view and focus it: the key field,
  // the subscription's sign-in button, or the local servers.
  useEffect(() => {
    if (!fixTarget || !ready) return;
    const target = KEY_PROVIDERS.includes(fixTarget) ? 'key' : fixTarget === 'lmstudio' || fixTarget === 'ollama' ? 'local' : fixTarget;
    // The built-in model's card is beside this panel, not in it.
    const row = (fixTarget === 'builtin' ? document : containerRef.current)?.querySelector<HTMLElement>(`[data-connect-target="${target}"]`);
    if (!row) return;
    row.scrollIntoView({ block: 'center' });
    const focusable = row.matches('input, button') ? row : row.querySelector<HTMLElement>('input:not([disabled]), button:not([disabled])');
    focusable?.focus({ preventScroll: true });
  }, [fixTarget, ready]);

  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | null = null;
    listen<SignInEvent>(SIGN_IN_EVENT, event => {
      const e = event.payload;
      if (e.phase === 'step' && e.step) {
        const step = e.step;
        setSignIn(current => {
          const base: SignInProgress = current && current.provider === e.provider ? current : { provider: e.provider, page: null, paste: false, message: null };
          if (step.kind === 'open_page') return { ...base, page: step.url };
          if (step.kind === 'paste_code') return { ...base, paste: true };
          if (step.kind === 'progress') return { ...base, message: step.message };
          return base;
        });
        return;
      }
      setSignIn(null);
      if (e.phase === 'connected') {
        notify.success(`${PROVIDER_LABELS[e.provider]} is connected`);
        void reload(false);
      } else if (e.phase === 'failed') {
        setSignInError({ provider: e.provider, message: e.message ?? 'The sign-in did not finish. Try again.', link: e.link ?? null });
      }
    })
      .then(fn => {
        if (disposed) fn();
        else unlisten = fn;
      })
      .catch(error => console.error('Sign-in listener failed:', error));
    return () => {
      disposed = true;
      if (unlisten) unlisten();
    };
  }, [reload]);

  const startSignIn = async (provider: ProviderId) => {
    setSignInError(null);
    setStarting(provider);
    try {
      try {
        await connectApi.signIn(provider);
      } catch (error) {
        const e = toConnectError(error);
        if (e.code !== 'runtime_missing') throw e;
        notify.info('Downloading the assistant runtime first');
        await connectApi.installRuntime();
        await connectApi.signIn(provider);
      }
      setSignIn({ provider, page: null, paste: false, message: 'Opening the sign-in page in your browser.' });
    } catch (error) {
      setSignInError({ provider, message: toConnectError(error).message, link: null });
    } finally {
      setStarting(null);
    }
  };

  if (!view) {
    return (
      <p role="status" className="flex items-center gap-2 text-small text-shodh-text-muted">
        <Loader2 className="w-4 h-4 animate-spin motion-reduce:animate-none" aria-hidden="true" />
        Checking your connections…
      </p>
    );
  }

  return (
    <div ref={containerRef} className="flex flex-col divide-y divide-shodh-border-subtle">
      <SubscriptionsRow
        subscriptions={view.subscriptions}
        signIn={signIn}
        starting={starting}
        error={signInError}
        localOnly={view.localOnly}
        onSignIn={provider => void startSignIn(provider)}
        onCancel={() => {
          void connectApi.cancelSignIn();
          setSignIn(null);
        }}
      />
      <ApiKeyRow
        picker={picker}
        fixFor={fixTarget && KEY_PROVIDERS.includes(fixTarget) ? fixTarget : null}
        onSaved={() => setFixFor(null)}
      />
      <LocalRow picker={picker} />
      <YourOwnApiRow
        picker={picker}
        fixFor={fixTarget && isEndpointProvider(fixTarget) ? fixTarget : null}
        onFixed={() => setFixFor(null)}
      />
    </div>
  );
}

function RowHeading({ icon: Icon, title, children }: { icon: typeof KeyRound; title: string; children: React.ReactNode }) {
  return (
    <div className="flex items-start gap-3">
      <Icon className="w-4 h-4 mt-0.5 shrink-0 text-shodh-text-muted" aria-hidden="true" />
      <div className="min-w-0">
        <h4 className="m-0 text-body font-semibold text-shodh-text">{title}</h4>
        <p className="m-0 mt-0.5 text-small text-shodh-text-muted max-w-[65ch]">{children}</p>
      </div>
    </div>
  );
}

function SubscriptionsRow({
  subscriptions,
  signIn,
  starting,
  error,
  localOnly,
  onSignIn,
  onCancel,
}: {
  subscriptions: SubscriptionStatus[];
  signIn: SignInProgress | null;
  starting: ProviderId | null;
  error: SignInFailure | null;
  localOnly: boolean;
  onSignIn: (provider: ProviderId) => void;
  onCancel: () => void;
}) {
  // The sign-in whose warning is shown: it opens only once the person continues.
  const [confirming, setConfirming] = useState<ProviderId | null>(null);
  const busyElsewhere = (provider: ProviderId) => (signIn !== null && signIn.provider !== provider) || starting !== null;
  return (
    <section className="py-4 first:pt-0 flex flex-col gap-3" aria-label="Sign in with a subscription">
      <RowHeading icon={LogIn} title="Sign in with a subscription">
        Use a plan you already pay for. Shodh opens the provider&apos;s page in your browser.
      </RowHeading>
      <ul className="flex flex-col gap-2 ps-7">
        {subscriptions.map(s => {
          const status = statusText(s);
          const busy = starting === s.provider || signIn?.provider === s.provider;
          const warning = s.warning ?? null;
          const showWarning = confirming === s.provider && warning !== null && !busy;
          return (
            <li key={s.provider} data-connect-target={s.provider} className="flex flex-col gap-1">
              <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
                <span className="min-w-[10rem] text-small font-medium text-shodh-text">{s.label}</span>
                {status && (
                  <span className={cn('inline-flex items-center gap-1 text-caption', s.state === 'connected' ? 'text-shodh-success' : 'text-shodh-warning')}>
                    {s.state === 'connected' && <Check className="w-3.5 h-3.5" aria-hidden="true" />}
                    {status}
                  </span>
                )}
                {s.state !== 'connected' && (
                  <button
                    type="button"
                    data-sign-in-button={s.provider}
                    className={cn(BUTTON, 'ms-auto')}
                    disabled={localOnly || busy || showWarning || busyElsewhere(s.provider)}
                    onClick={() => {
                      if (warning) setConfirming(s.provider);
                      else onSignIn(s.provider);
                    }}
                    aria-label={`Sign in with ${s.label}`}
                  >
                    {busy && <Loader2 className="w-3.5 h-3.5 animate-spin motion-reduce:animate-none" aria-hidden="true" />}
                    {busy ? 'Signing in' : 'Sign in'}
                  </button>
                )}
              </div>
              {s.note && <p className="m-0 text-caption text-shodh-text-muted max-w-[65ch]">{s.note}</p>}
              {showWarning && (
                <div data-testid={SIGN_IN_WARNING} className="flex flex-wrap items-center gap-x-3 gap-y-1.5">
                  <p role="status" className="m-0 text-caption text-shodh-text-muted max-w-[65ch]">
                    {warning}
                  </p>
                  <div className="flex gap-2 ms-auto">
                    <button
                      type="button"
                      className={PRIMARY_BUTTON}
                      disabled={localOnly || busyElsewhere(s.provider)}
                      onClick={() => {
                        setConfirming(null);
                        onSignIn(s.provider);
                      }}
                    >
                      Continue
                    </button>
                    <button type="button" className={BUTTON} onClick={() => setConfirming(null)}>
                      Cancel
                    </button>
                  </div>
                </div>
              )}
              {error?.provider === s.provider && <FailureLine failure={error} />}
            </li>
          );
        })}
      </ul>
      {localOnly && <p className="m-0 ps-7 text-caption text-shodh-text-muted">Local-only mode is on, so cloud sign-ins are off.</p>}
      {signIn && <SignInPanel signIn={signIn} onCancel={onCancel} />}
      {/* A provider no longer listed (the list changed while it failed) keeps its message here. */}
      {error && !subscriptions.some(s => s.provider === error.provider) && (
        <div className="ps-7">
          <FailureLine failure={{ ...error, message: `${PROVIDER_LABELS[error.provider]}: ${error.message}` }} />
        </div>
      )}
    </section>
  );
}

/** Why a sign-in failed, with the page it points to (Google's account verification) as a button. */
function FailureLine({ failure }: { failure: SignInFailure }) {
  return (
    <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
      <p role="alert" className="m-0 text-small text-shodh-error max-w-[65ch] break-words">
        {failure.message}
      </p>
      {failure.link && (
        <button type="button" className={BUTTON} title="Opens Google's page in your browser" onClick={() => void openUrl(failure.link ?? '')}>
          <ExternalLink className="w-3.5 h-3.5" aria-hidden="true" />
          Verify account
        </button>
      )}
    </div>
  );
}

/**
 * A running sign-in: waiting for the browser, with the page to open again, and, once the
 * sign-in takes one, a field for the code or the browser's whole address (for a browser
 * that cannot reach this computer's sign-in callback).
 */
function SignInPanel({ signIn, onCancel }: { signIn: SignInProgress; onCancel: () => void }) {
  const [pasting, setPasting] = useState(false);
  const [code, setCode] = useState('');
  const [sending, setSending] = useState(false);
  const [pasteError, setPasteError] = useState<string | null>(null);
  const codeId = useId();
  const send = async () => {
    if (!code.trim()) return;
    setSending(true);
    setPasteError(null);
    try {
      await connectApi.pasteSignInCode(code);
      setCode('');
      setPasting(false);
    } catch (e) {
      setPasteError(toConnectError(e).message);
    } finally {
      setSending(false);
    }
  };
  return (
    <div role="status" className="ms-7 p-3 rounded-lg bg-shodh-raised flex flex-col gap-2 text-small text-shodh-text-secondary">
      <p className="m-0 flex items-center gap-2">
        <Loader2 className="w-3.5 h-3.5 shrink-0 animate-spin motion-reduce:animate-none" aria-hidden="true" />
        Finish signing in to {PROVIDER_LABELS[signIn.provider]} in your browser.
      </p>
      {signIn.message && <p className="m-0 text-caption text-shodh-text-muted">{signIn.message}</p>}
      {pasting && (
        <form
          className="flex flex-wrap items-center gap-2"
          onSubmit={e => {
            e.preventDefault();
            void send();
          }}
        >
          <label htmlFor={codeId} className="sr-only">
            Code or address
          </label>
          <input
            id={codeId}
            type="password"
            autoComplete="off"
            spellCheck={false}
            value={code}
            onChange={e => {
              setCode(e.target.value);
              setPasteError(null);
            }}
            placeholder="Code or address"
            className={cn(INPUT, 'flex-1 min-w-[14rem] font-mono')}
          />
          <button type="submit" className={PRIMARY_BUTTON} disabled={sending || !code.trim()}>
            {sending && <Loader2 className="w-3.5 h-3.5 animate-spin motion-reduce:animate-none" aria-hidden="true" />}
            Send
          </button>
        </form>
      )}
      {pasteError && (
        <p role="alert" className="m-0 text-small text-shodh-error">
          {pasteError}
        </p>
      )}
      <div className="flex flex-wrap gap-2">
        {signIn.page && (
          <button type="button" className={BUTTON} onClick={() => void openUrl(signIn.page ?? '')}>
            Open the page again
          </button>
        )}
        {signIn.paste && !pasting && (
          <button type="button" className={BUTTON} title="Browser stuck? Paste its address here." onClick={() => setPasting(true)}>
            Paste code
          </button>
        )}
        <button type="button" className={BUTTON} onClick={onCancel}>
          Cancel
        </button>
      </div>
    </div>
  );
}

function ApiKeyRow({ picker, fixFor, onSaved }: { picker: ModelPickerHandle; fixFor: ProviderId | null; onSaved: () => void }) {
  const { view, reload } = picker;
  const [key, setKey] = useState('');
  const [candidates, setCandidates] = useState<ProviderId[]>([]);
  const [chosen, setChosen] = useState<ProviderId | ''>('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const inputRef = useRef<HTMLInputElement>(null);
  const keyId = useId();
  const helpId = useId();
  const errorId = useId();
  const providerId = useId();

  const save = async () => {
    if (!key.trim()) return;
    setBusy(true);
    setError(null);
    try {
      const saved = await connectApi.saveKey(key, chosen || null);
      setKey('');
      setCandidates([]);
      setChosen('');
      notify.success(`${saved.label} is connected`);
      onSaved();
      await reload(false);
    } catch (e) {
      const err = toConnectError(e);
      if (err.code === 'ambiguous') {
        setCandidates(err.candidates);
        setChosen(err.candidates[0] ?? '');
        setError(err.message);
      } else {
        setError(err.message);
      }
    } finally {
      setBusy(false);
    }
  };

  return (
    <section className="py-4 flex flex-col gap-3" aria-label="Paste an API key">
      <RowHeading icon={KeyRound} title="Paste an API key">
        The provider is recognised from the key. It is checked once with that provider and kept in the system credential store.
      </RowHeading>
      <form
        className="ps-7 flex flex-col gap-2"
        onSubmit={e => {
          e.preventDefault();
          void save();
        }}
      >
        <label htmlFor={keyId} className="text-small font-medium text-shodh-text-secondary">
          {fixFor ? `New ${PROVIDER_LABELS[fixFor]} API key` : 'API key'}
        </label>
        {fixFor && (
          <p className="m-0 text-caption text-shodh-text-muted max-w-[65ch]">
            {`Paste a new ${PROVIDER_LABELS[fixFor]} key. It is checked once with ${PROVIDER_LABELS[fixFor]}, saved in the system keychain and used from the next answer.`}
          </p>
        )}
        <div className="flex flex-wrap gap-2">
          <input
            ref={inputRef}
            id={keyId}
            data-connect-target="key"
            type="password"
            autoComplete="off"
            spellCheck={false}
            value={key}
            onChange={e => {
              setKey(e.target.value);
              setCandidates([]);
              setChosen('');
              setError(null);
            }}
            placeholder="sk-or-…, sk-ant-…, sk-proj-…, AIza…, xai-…"
            aria-describedby={error ? `${helpId} ${errorId}` : helpId}
            aria-invalid={error !== null && candidates.length === 0}
            disabled={view?.localOnly}
            className={cn(INPUT, 'flex-1 min-w-[16rem] font-mono')}
          />
          <button type="submit" className={PRIMARY_BUTTON} disabled={busy || !key.trim() || view?.localOnly}>
            {busy && <Loader2 className="w-3.5 h-3.5 animate-spin motion-reduce:animate-none" aria-hidden="true" />}
            {busy ? 'Checking' : 'Connect'}
          </button>
        </div>
        {candidates.length > 0 && (
          <div className="flex flex-col gap-1">
            <label htmlFor={providerId} className="text-small font-medium text-shodh-text-secondary">
              Provider
            </label>
            <select
              id={providerId}
              value={chosen}
              onChange={e => setChosen(e.target.value as ProviderId)}
              className={cn(INPUT, 'max-w-[16rem]')}
            >
              {candidates.map(p => (
                <option key={p} value={p}>
                  {PROVIDER_LABELS[p]}
                </option>
              ))}
            </select>
          </div>
        )}
        <p id={helpId} className="m-0 text-caption text-shodh-text-muted">
          {view && view.keys.length > 0
            ? `Keys: ${view.keys.map(k => (k.source === 'environment' ? `${k.label} (from the environment)` : k.label)).join(', ')}. Whether each one works shows in the top bar.`
            : 'OpenRouter, Anthropic, OpenAI, Google and xAI keys work.'}
        </p>
        {error && (
          <p id={errorId} role="alert" className={cn('m-0 text-small', candidates.length > 0 ? 'text-shodh-text-secondary' : 'text-shodh-error')}>
            {error}
          </p>
        )}
      </form>
    </section>
  );
}

/** LM Studio's state in plain words, with the fix it needs: its API token, or the address. */
function LmStudioRow({ picker }: { picker: ModelPickerHandle }) {
  const { view, reload } = picker;
  const [token, setToken] = useState('');
  const [address, setAddress] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const tokenId = useId();
  const addressId = useId();
  if (!view) return null;
  const server = view.lmstudio;
  const status = lmStudioStatus(server);
  const saved = view.prefs.baseUrls.find(b => b.provider === 'lmstudio')?.url ?? '';

  const run = async (action: () => Promise<unknown>) => {
    setSaving(true);
    setError(null);
    try {
      await action();
      await reload(false);
      return true;
    } catch (e) {
      setError(toConnectError(e).message);
      return false;
    } finally {
      setSaving(false);
    }
  };

  return (
    <div className="flex flex-col gap-1.5">
      <span className="font-medium text-shodh-text">LM Studio</span>
      <span
        role="status"
        className={status.tone === 'ok' ? 'text-shodh-text-secondary' : status.tone === 'warn' ? 'text-shodh-text' : 'text-shodh-text-muted'}
      >
        {status.text}
      </span>
      {status.fix === 'token' && (
        <form
          className="flex flex-wrap items-center gap-2"
          onSubmit={e => {
            e.preventDefault();
            void run(() => connectApi.setLmStudioToken(token)).then(ok => { if (ok) setToken(''); });
          }}
        >
          <label htmlFor={tokenId} className="sr-only">LM Studio API token</label>
          <input
            id={tokenId}
            type="password"
            autoComplete="off"
            spellCheck={false}
            value={token}
            onChange={e => setToken(e.target.value)}
            placeholder="LM Studio API token"
            className={cn(INPUT, 'flex-1 min-w-[12rem]')}
          />
          <button type="submit" className={PRIMARY_BUTTON} disabled={saving || token.trim().length === 0}>
            Save token
          </button>
        </form>
      )}
      {status.fix === 'address' && address === null && (
        <div>
          <button type="button" className={BUTTON} onClick={() => setAddress(saved || server.address || '')}>
            Change the address
          </button>
        </div>
      )}
      {status.fix === 'address' && address !== null && (
        <form
          className="flex flex-wrap items-center gap-2"
          onSubmit={e => {
            e.preventDefault();
            void run(() => modelApi.setBaseUrl('lmstudio', address.trim() || null)).then(ok => { if (ok) setAddress(null); });
          }}
        >
          <label htmlFor={addressId} className="text-small text-shodh-text-secondary">LM Studio server address</label>
          <input
            id={addressId}
            spellCheck={false}
            value={address}
            onChange={e => setAddress(e.target.value)}
            placeholder="http://127.0.0.1:1234/v1"
            className={cn(INPUT, 'flex-1 min-w-[14rem] font-mono')}
          />
          <button type="submit" className={PRIMARY_BUTTON} disabled={saving}>
            Save
          </button>
          <button type="button" className={BUTTON} onClick={() => setAddress(null)} disabled={saving}>
            Cancel
          </button>
        </form>
      )}
      {server.hasToken && status.fix !== 'token' && (
        <div>
          <button type="button" className={BUTTON} disabled={saving} onClick={() => void run(() => connectApi.setLmStudioToken(''))}>
            Remove the saved token
          </button>
        </div>
      )}
      {error && <p role="alert" className="m-0 text-small text-shodh-error">{error}</p>}
    </div>
  );
}

function LocalRow({ picker }: { picker: ModelPickerHandle }) {
  const { view, reload, loading } = picker;
  if (!view) return null;
  const { ollama } = view;
  return (
    <section data-connect-target="local" className="py-4 flex flex-col gap-3" aria-label="Run locally">
      <RowHeading icon={Monitor} title="Run locally">
        Models on this computer answer without anything leaving it.
      </RowHeading>
      <div className="ps-7 flex flex-col gap-3 text-small">
        <LmStudioRow picker={picker} />
        <div className="flex flex-col gap-1">
          <span className="font-medium text-shodh-text">Ollama</span>
          {ollama.running ? (
            <>
              <ul className="m-0 p-0 list-none flex flex-wrap gap-1.5" aria-label="Ollama models (not available)">
                {ollama.models.map(m => (
                  <li key={m} aria-disabled="true" className="px-2 py-0.5 rounded-md bg-shodh-raised text-shodh-text-faint">
                    {m}
                  </li>
                ))}
              </ul>
              <span className="text-shodh-text-muted">{view.ollamaNote}</span>
            </>
          ) : (
            <span className="text-shodh-text-muted">Not running. {view.ollamaNote}</span>
          )}
        </div>
        <div>
          <button type="button" className={BUTTON} disabled={loading} onClick={() => void reload(false)}>
            {loading && <Loader2 className="w-3.5 h-3.5 animate-spin motion-reduce:animate-none" aria-hidden="true" />}
            Check again
          </button>
        </div>
      </div>
    </section>
  );
}
