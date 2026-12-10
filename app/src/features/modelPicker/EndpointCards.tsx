import { useEffect, useId, useRef, useState } from 'react';
import type React from 'react';
import { Check, KeyRound, Loader2, Lock, LockOpen, Plug, Search } from 'lucide-react';
import { cn } from '../../lib/utils';
import { notify } from '../../lib/notify';
import { SarvamMark } from '../connectors/SarvamLogo';
import { DANGER_BUTTON } from '../connectors/ui';
import type { ModelPickerHandle } from './modelApi';
import { announceModelChange, connectApi, toConnectError } from './modelApi';
import { BUTTON, FOCUS_RING, INPUT, PRIMARY_BUTTON } from './controls';
import { formatContext } from './modelFormat';
import type { Endpoint, ProviderId } from './modelTypes';
import { PROVIDER_LABELS, sameModel } from './modelTypes';
import type { CardSummary, EndpointProvider, RemovalImpact, SetupPhase, SetupStatus, Tone } from './endpointSetup';
import {
  ENDPOINT_ADDRESS_FIELD,
  ENDPOINT_CARDS,
  MODEL_PICKS_PART,
  OWN_API_ROW,
  IDLE,
  MODEL_SEARCH_FROM,
  SARVAM_ADDRESS,
  cardSummary,
  endpointModels,
  endpointTitle,
  filterModels,
  isEndpointProvider,
  isNotEncrypted,
  removalImpact,
  removalWarning,
  setupStatus,
} from './endpointSetup';

const TONE_TEXT: Record<Tone, string> = {
  neutral: 'text-shodh-text-muted',
  busy: 'text-shodh-text-secondary',
  ok: 'text-shodh-success',
  warn: 'text-shodh-warning',
  error: 'text-shodh-error',
};

type FocusTarget = 'key' | 'address';

interface FocusRequest {
  target: FocusTarget;
  seq: number;
}

/** What a removal left behind: shown until the person moves on. */
interface Removed {
  provider: EndpointProvider;
  title: string;
  impact: RemovalImpact;
}

const PHASES: Record<EndpointProvider, SetupPhase> = { sarvam: IDLE, custom: IDLE };

function savedEndpoint(endpoints: readonly Endpoint[], provider: EndpointProvider): Endpoint | null {
  return endpoints.find(e => e.provider === provider) ?? null;
}

/**
 * Settings → Model → Connect → Your own API: a card for Sarvam and one for any
 * OpenAI-compatible server, each opening its guided setup below the cards.
 */
export function YourOwnApiRow({
  picker,
  fixFor,
  onFixed,
}: {
  picker: ModelPickerHandle;
  fixFor: ProviderId | null;
  onFixed: () => void;
}) {
  const { view } = picker;
  const [open, setOpen] = useState<EndpointProvider | null>(null);
  const [phases, setPhases] = useState<Record<EndpointProvider, SetupPhase>>(PHASES);
  const [removed, setRemoved] = useState<Removed | null>(null);
  const [focus, setFocus] = useState<FocusRequest | null>(null);
  const setupId = useId();

  // "Fix key" for Sarvam or the own server opens its setup at the key field.
  useEffect(() => {
    if (!isEndpointProvider(fixFor)) return;
    setOpen(fixFor);
    setFocus(f => ({ target: 'key', seq: (f?.seq ?? 0) + 1 }));
  }, [fixFor]);

  if (!view) return null;
  const endpoints = view.prefs.endpoints;
  const setPhase = (provider: EndpointProvider, phase: SetupPhase) => setPhases(p => ({ ...p, [provider]: phase }));

  return (
    <section data-testid={OWN_API_ROW} className="py-4 last:pb-0 flex flex-col gap-3" aria-label="Your own API">
      <div className="flex items-start gap-3">
        <Plug className="w-4 h-4 mt-0.5 shrink-0 text-shodh-text-muted" aria-hidden="true" />
        <div className="min-w-0">
          <h4 className="m-0 text-body font-semibold text-shodh-text">Your own API</h4>
          <p className="m-0 mt-0.5 text-small text-shodh-text-muted">Sarvam, or any OpenAI-compatible server.</p>
        </div>
      </div>
      {/* One card per row, full width; two side by side only where the row gives each 20rem,
          so a card's name and status always have their line. */}
      <ul className="m-0 ps-7 list-none grid grid-cols-[repeat(auto-fit,minmax(min(20rem,100%),1fr))] gap-3 max-w-[44rem]">
        {ENDPOINT_CARDS.map(provider => {
          const saved = savedEndpoint(endpoints, provider);
          const summary = cardSummary({ provider, saved, keyOk: view.connected.includes(provider), localOnly: view.localOnly });
          const plainHttp = saved !== null && isNotEncrypted(saved.url);
          return (
            <EndpointCard
              key={provider}
              provider={provider}
              title={saved ? endpointTitle(saved) : PROVIDER_LABELS[provider]}
              summary={summary}
              plainHttp={plainHttp}
              expanded={open === provider}
              controls={setupId}
              onOpen={() => {
                setRemoved(null);
                setFocus(null);
                setOpen(o => (o === provider ? null : provider));
              }}
            />
          );
        })}
      </ul>
      {view.localOnly && <p className="m-0 ps-7 text-caption text-shodh-text-muted">Local-only mode is on: only a server on this computer works.</p>}
      {removed && <RemovedLine removed={removed} onDone={() => setRemoved(null)} />}
      {open && (
        <div id={setupId} className="ps-7">
          <EndpointSetup
            key={open}
            provider={open}
            picker={picker}
            phase={phases[open]}
            onPhase={phase => setPhase(open, phase)}
            focus={focus}
            onFocus={target => setFocus(f => ({ target, seq: (f?.seq ?? 0) + 1 }))}
            onConnected={() => {
              if (fixFor === open) onFixed();
            }}
            onRemoved={next => {
              setPhase(open, IDLE);
              setOpen(null);
              setRemoved(next);
            }}
          />
        </div>
      )}
    </section>
  );
}

function EndpointCard({
  provider,
  title,
  summary,
  plainHttp,
  expanded,
  controls,
  onOpen,
}: {
  provider: EndpointProvider;
  title: string;
  summary: CardSummary;
  plainHttp: boolean;
  expanded: boolean;
  controls: string;
  onOpen: () => void;
}) {
  const name = PROVIDER_LABELS[provider];
  const line = summary.label === 'Connected' && title !== name ? `Connected · ${title}` : summary.label;
  return (
    <li data-connect-target={provider} className="min-w-0">
      <button
        type="button"
        data-endpoint-card={provider}
        onClick={onOpen}
        disabled={summary.disabled}
        aria-expanded={expanded}
        aria-controls={expanded ? controls : undefined}
        aria-label={`${name}: ${line}${plainHttp ? ', not encrypted' : ''}. ${summary.action}`}
        title={summary.reason ?? undefined}
        className={cn(
          'w-full h-full flex items-center gap-3 p-3 rounded-xl border bg-shodh-surface text-start hover:border-shodh-border-strong hover:bg-shodh-raised transition-colors duration-micro disabled:opacity-60 disabled:pointer-events-none',
          expanded ? 'border-shodh-accent' : 'border-shodh-border',
          FOCUS_RING,
        )}
      >
        {provider === 'sarvam' ? (
          <SarvamMark size="md" />
        ) : (
          <span aria-hidden="true" className="shrink-0 w-10 h-10 rounded-[10px] inline-flex items-center justify-center bg-shodh-raised border border-shodh-border">
            <Plug className="w-5 h-5 text-shodh-text-secondary" />
          </span>
        )}
        <span className="min-w-0 flex-1 flex flex-col gap-0.5">
          <span className="truncate text-body font-semibold text-shodh-text" title={name}>
            {name}
          </span>
          <span className={cn('flex items-center gap-1 min-w-0 text-caption', TONE_TEXT[summary.tone])}>
            {summary.tone === 'ok' && <Check className="w-3.5 h-3.5 shrink-0" aria-hidden="true" />}
            <span className="truncate" title={line}>
              {line}
            </span>
          </span>
          {plainHttp && <NotEncryptedBadge />}
        </span>
        <span
          aria-hidden="true"
          className={cn(
            'shrink-0 h-8 px-3 inline-flex items-center rounded-lg border text-small font-semibold',
            summary.action === 'Connect' ? 'border-transparent bg-shodh-accent text-shodh-on-accent' : 'border-shodh-border text-shodh-text-secondary',
          )}
        >
          {summary.action}
        </span>
      </button>
    </li>
  );
}

/** Plain http (to this computer or a private network): the key and prompts are not encrypted. */
function NotEncryptedBadge() {
  return (
    <span
      title="Plain http: the key and prompts cross the network unencrypted."
      className="self-start inline-flex items-center gap-1 h-6 px-2 rounded-full bg-shodh-warning-soft text-caption font-medium text-shodh-warning"
    >
      <LockOpen className="w-3 h-3" aria-hidden="true" />
      Not encrypted
    </span>
  );
}

function StatusLine({ status, plainHttp }: { status: SetupStatus; plainHttp: boolean }) {
  const alert = status.tone === 'error';
  return (
    <div role={alert ? 'alert' : 'status'} className="flex flex-wrap items-center gap-x-2 gap-y-1">
      <span className={cn('inline-flex items-center gap-1.5 text-small font-medium', TONE_TEXT[status.tone])}>
        {status.tone === 'busy' && <Loader2 className="w-3.5 h-3.5 animate-spin motion-reduce:animate-none" aria-hidden="true" />}
        {status.tone === 'ok' && <Check className="w-3.5 h-3.5" aria-hidden="true" />}
        {status.label}
      </span>
      {plainHttp && <NotEncryptedBadge />}
      {status.detail && <span className="basis-full text-caption text-shodh-text-muted break-words">{status.detail}</span>}
    </div>
  );
}

function EndpointSetup({
  provider,
  picker,
  phase,
  onPhase,
  focus,
  onFocus,
  onConnected,
  onRemoved,
}: {
  provider: EndpointProvider;
  picker: ModelPickerHandle;
  phase: SetupPhase;
  onPhase: (phase: SetupPhase) => void;
  focus: FocusRequest | null;
  onFocus: (target: FocusTarget) => void;
  onConnected: () => void;
  onRemoved: (removed: Removed) => void;
}) {
  const { view, reload } = picker;
  const saved = view ? savedEndpoint(view.prefs.endpoints, provider) : null;
  const keyOk = view?.connected.includes(provider) ?? false;
  const localOnly = view?.localOnly ?? false;
  const status = setupStatus({ provider, saved, keyOk, localOnly, phase });
  const [address, setAddress] = useState(saved?.url ?? '');
  const [key, setKey] = useState('');
  const [name, setName] = useState(saved?.name ?? '');
  // A connected endpoint shows its models; "Change" shows the form again.
  const [editing, setEditing] = useState(false);
  const [confirmRemove, setConfirmRemove] = useState(false);
  const [busy, setBusy] = useState(false);
  const keyRef = useRef<HTMLInputElement>(null);
  const addressRef = useRef<HTMLInputElement>(null);
  const keyId = useId();
  const addressId = useId();
  const nameId = useId();
  const checking = phase.kind === 'checking';
  const blocked = provider === 'sarvam' && localOnly;
  // The form shows until it is connected, and again for a key or an address to fix.
  const showForm = !saved || editing || status.action === 'fix_key' || status.action === 'fix_address';

  useEffect(() => {
    if (!focus) return;
    (focus.target === 'key' ? keyRef : addressRef).current?.focus();
  }, [focus]);

  if (!view) return null;

  const connect = async () => {
    if (checking || blocked) return;
    onPhase({ kind: 'checking' });
    try {
      const result = await connectApi.connectEndpoint(
        provider,
        provider === 'custom' ? address.trim() || null : null,
        key.trim() || null,
        provider === 'custom' ? name.trim() || null : null,
      );
      // The key is in the system credential store now; it is never shown again.
      setKey('');
      setEditing(false);
      onPhase({ kind: 'done', result });
      onConnected();
      notify.success(`${endpointTitle(result.endpoint)} is connected`);
      await reload(false);
      announceModelChange();
    } catch (e) {
      const error = toConnectError(e);
      onPhase({ kind: 'failed', error });
      const next = setupStatus({ provider, saved, keyOk, localOnly, phase: { kind: 'failed', error } });
      if (next.action === 'fix_key') onFocus('key');
      else if (next.action === 'fix_address' && provider === 'custom') onFocus('address');
    }
  };

  const refresh = async () => {
    onPhase({ kind: 'checking' });
    try {
      const result = await connectApi.refreshEndpoint(provider);
      onPhase({ kind: 'done', result });
      await reload(false);
    } catch (e) {
      onPhase({ kind: 'failed', error: toConnectError(e) });
    }
  };

  const remove = async () => {
    if (!saved) return;
    setBusy(true);
    const impact = removalImpact(provider, view.active?.model, view.prefs);
    const title = endpointTitle(saved);
    try {
      await connectApi.removeEndpoint(provider);
      notify.success(`${title} is disconnected`);
      onRemoved({ provider, title, impact });
      await reload(false);
      announceModelChange();
    } catch (e) {
      notify.error('Not disconnected', { description: toConnectError(e).message });
    } finally {
      setBusy(false);
      setConfirmRemove(false);
    }
  };

  const primary = status.action;

  return (
    <div className="p-4 rounded-xl border border-shodh-border bg-shodh-ground flex flex-col gap-3">
      <StatusLine status={status} plainHttp={saved !== null && !showForm && isNotEncrypted(saved.url)} />

      {showForm && (
        <form
          className="flex flex-col gap-2.5"
          onSubmit={e => {
            e.preventDefault();
            void connect();
          }}
        >
          {provider === 'sarvam' ? (
            <div className="flex flex-col gap-1">
              <span className="text-caption font-medium text-shodh-text-secondary">Address</span>
              <span className="inline-flex items-center gap-1.5 text-small font-mono text-shodh-text-secondary" title="Sarvam's Token Factory address">
                <Lock className="w-3.5 h-3.5 shrink-0 text-shodh-text-muted" aria-hidden="true" />
                {SARVAM_ADDRESS}
              </span>
            </div>
          ) : (
            <div className="flex flex-col gap-1">
              <label htmlFor={addressId} className="text-caption font-medium text-shodh-text-secondary">
                Address
              </label>
              <input
                ref={addressRef}
                id={addressId}
                data-testid={ENDPOINT_ADDRESS_FIELD}
                type="text"
                inputMode="url"
                spellCheck={false}
                autoComplete="off"
                value={address}
                onChange={e => setAddress(e.target.value)}
                placeholder="https://host:8000/v1"
                title="Base URL, e.g. https://host/v1"
                disabled={checking}
                aria-invalid={status.action === 'fix_address'}
                className={cn(INPUT, 'w-full max-w-[28rem] font-mono')}
              />
            </div>
          )}
          <div className="flex flex-col gap-1">
            <label htmlFor={keyId} className="text-caption font-medium text-shodh-text-secondary">
              {provider === 'sarvam' ? 'API key' : 'Key (optional)'}
            </label>
            <input
              ref={keyRef}
              id={keyId}
              type="password"
              autoComplete="off"
              spellCheck={false}
              value={key}
              onChange={e => setKey(e.target.value)}
              placeholder={provider === 'sarvam' ? 'Sarvam API key' : 'Leave empty if none'}
              title={provider === 'sarvam' ? 'From the Sarvam dashboard' : saved?.keyRequired ? 'Empty: the saved key is removed' : 'Only if the server needs one'}
              disabled={checking || blocked}
              aria-invalid={status.action === 'fix_key'}
              className={cn(INPUT, 'w-full max-w-[28rem] font-mono')}
            />
          </div>
          {provider === 'custom' && (
            <div className="flex flex-col gap-1">
              <label htmlFor={nameId} className="text-caption font-medium text-shodh-text-secondary">
                Name (optional)
              </label>
              <input
                id={nameId}
                type="text"
                autoComplete="off"
                maxLength={40}
                value={name}
                onChange={e => setName(e.target.value)}
                placeholder="Shown in the picker"
                disabled={checking}
                className={cn(INPUT, 'w-full max-w-[18rem]')}
              />
            </div>
          )}
          <div className="flex flex-wrap items-center gap-2">
            <button
              type="submit"
              className={PRIMARY_BUTTON}
              disabled={checking || blocked || (provider === 'sarvam' ? !key.trim() : !address.trim())}
            >
              {checking && <Loader2 className="w-3.5 h-3.5 animate-spin motion-reduce:animate-none" aria-hidden="true" />}
              {checking ? 'Checking' : primary === 'check_again' ? 'Check again' : 'Connect'}
            </button>
            {saved && (editing || phase.kind === 'failed') && (
              <button
                type="button"
                className={BUTTON}
                disabled={checking}
                onClick={() => {
                  setEditing(false);
                  setKey('');
                  onPhase(IDLE);
                }}
              >
                Cancel
              </button>
            )}
            {saved && !editing && !confirmRemove && (
              <button type="button" className={DANGER_BUTTON} disabled={checking} onClick={() => setConfirmRemove(true)}>
                Disconnect
              </button>
            )}
          </div>
        </form>
      )}

      {saved && !showForm && status.state !== 'local_only' && (
        <EndpointModels endpoint={saved} picker={picker} addById={status.action === 'add_model' || status.state === 'no_models'} />
      )}

      {saved && confirmRemove && (
        <div role="alert" className="flex flex-wrap items-center gap-2">
          <span className="text-small text-shodh-text">{removalWarning(provider, endpointTitle(saved), removalImpact(provider, view.active?.model, view.prefs))}</span>
          <button type="button" className={DANGER_BUTTON} disabled={busy} onClick={() => void remove()}>
            {busy && <Loader2 className="w-3.5 h-3.5 animate-spin motion-reduce:animate-none" aria-hidden="true" />}
            Disconnect
          </button>
          <button type="button" className={BUTTON} disabled={busy} onClick={() => setConfirmRemove(false)}>
            Cancel
          </button>
        </div>
      )}

      {saved && !showForm && !confirmRemove && (
        <div className="flex flex-wrap items-center gap-2">
          {status.state !== 'local_only' && (
            <button type="button" className={primary === 'check_again' ? PRIMARY_BUTTON : BUTTON} disabled={checking} onClick={() => void refresh()}>
              {checking && <Loader2 className="w-3.5 h-3.5 animate-spin motion-reduce:animate-none" aria-hidden="true" />}
              {primary === 'check_again' ? 'Check again' : 'Refresh models'}
            </button>
          )}
          <button
            type="button"
            className={BUTTON}
            disabled={checking}
            onClick={() => {
              setAddress(saved.url);
              setName(saved.name ?? '');
              setKey('');
              setEditing(true);
              onFocus(provider === 'sarvam' ? 'key' : 'address');
            }}
          >
            <KeyRound className="w-3.5 h-3.5" aria-hidden="true" />
            {provider === 'sarvam' ? 'Change key' : 'Change'}
          </button>
          <button type="button" className={DANGER_BUTTON} disabled={checking} onClick={() => setConfirmRemove(true)}>
            Disconnect
          </button>
        </div>
      )}
    </div>
  );
}

function EndpointModels({ endpoint, picker, addById }: { endpoint: Endpoint; picker: ModelPickerHandle; addById: boolean }) {
  const { view, select, reload } = picker;
  const [query, setQuery] = useState('');
  const [newId, setNewId] = useState('');
  const [pending, setPending] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const searchId = useId();
  const addId = useId();
  const models = endpointModels(endpoint);
  const shown = filterModels(models, query);

  const use = async (id: string) => {
    setPending(id);
    setError(null);
    const refusal = await select({ provider: endpoint.provider, model: id });
    setPending(null);
    if (refusal) setError(refusal.message);
    else notify.success(`${id} will answer from now on`);
  };

  const add = async () => {
    const id = newId.trim();
    if (!id) return;
    setPending(id);
    setError(null);
    try {
      await connectApi.addEndpointModel(endpoint.provider, id);
      setNewId('');
      await reload(false);
    } catch (e) {
      setError(toConnectError(e).message);
    } finally {
      setPending(null);
    }
  };

  return (
    <div className="flex flex-col gap-2">
      {models.length > MODEL_SEARCH_FROM && (
        <div className="relative max-w-[20rem]">
          <Search className="absolute start-2.5 top-1/2 -translate-y-1/2 w-3.5 h-3.5 text-shodh-text-muted pointer-events-none" aria-hidden="true" />
          <label htmlFor={searchId} className="sr-only">
            Find a model
          </label>
          <input
            id={searchId}
            type="search"
            value={query}
            onChange={e => setQuery(e.target.value)}
            placeholder="Find a model"
            className={cn(INPUT, 'w-full ps-8')}
          />
        </div>
      )}
      {models.length > 0 && (
        <ul className="m-0 p-0 list-none flex flex-col gap-1 max-w-[36rem]" aria-label={`${endpointTitle(endpoint)} models`}>
          {shown.map(m => {
            const inUse = sameModel(view?.active?.model, { provider: endpoint.provider, model: m.id });
            const context = formatContext(m.context ?? null);
            return (
              <li key={m.id} className="flex items-center gap-2 min-h-9 px-3 py-1 rounded-lg bg-shodh-surface text-small text-shodh-text">
                <span className="min-w-0 flex-1 flex flex-wrap items-baseline gap-x-2 gap-y-0.5">
                  <span className="font-mono break-all">{m.id}</span>
                  {m.access && <span className="text-caption text-shodh-text-muted">{m.access}</span>}
                  {context && <span className="text-caption text-shodh-text-faint tabular-nums">{`${context} context`}</span>}
                </span>
                {inUse ? (
                  <span className="shrink-0 inline-flex items-center gap-1 text-caption text-shodh-success">
                    <Check className="w-3.5 h-3.5" aria-hidden="true" />
                    In use
                  </span>
                ) : (
                  <button type="button" className={BUTTON} disabled={pending !== null} onClick={() => void use(m.id)} aria-label={`Use ${m.id}`}>
                    {pending === m.id && <Loader2 className="w-3.5 h-3.5 animate-spin motion-reduce:animate-none" aria-hidden="true" />}
                    Use
                  </button>
                )}
              </li>
            );
          })}
          {shown.length === 0 && <li className="px-3 py-2 text-small text-shodh-text-muted">No match</li>}
        </ul>
      )}
      {addById && (
        <form
          className="flex flex-wrap items-end gap-2"
          onSubmit={e => {
            e.preventDefault();
            void add();
          }}
        >
          <div className="flex flex-col gap-1 flex-1 min-w-[14rem] max-w-[24rem]">
            <label htmlFor={addId} className="text-caption font-medium text-shodh-text-secondary">
              Model id
            </label>
            <input
              id={addId}
              type="text"
              spellCheck={false}
              autoComplete="off"
              value={newId}
              onChange={e => setNewId(e.target.value)}
              placeholder="e.g. qwen3-32b"
              className={cn(INPUT, 'font-mono')}
            />
          </div>
          <button type="submit" className={PRIMARY_BUTTON} disabled={pending !== null || !newId.trim()}>
            Add
          </button>
        </form>
      )}
      {error && (
        <p role="alert" className="m-0 text-small text-shodh-error break-words">
          {error}
        </p>
      )}
    </div>
  );
}

/** After a disconnect: said plainly when the model in use was on it, with the way to choose again. */
function RemovedLine({ removed, onDone }: { removed: Removed; onDone: () => void }) {
  if (!removed.impact.current && !removed.impact.backup) return null;
  const choose = () => {
    const part = document.querySelector<HTMLElement>(`[data-testid="${MODEL_PICKS_PART}"]`);
    part?.scrollIntoView({ block: 'start' });
    part?.querySelector<HTMLElement>('button:not([disabled])')?.focus({ preventScroll: true });
    onDone();
  };
  const what = removed.impact.current ? 'Your model was' : 'Your backup was';
  return (
    <div role="alert" className="ms-7 flex flex-wrap items-center gap-2 text-small text-shodh-warning">
      <span>{`${what} on ${removed.title}.`}</span>
      <button type="button" className={PRIMARY_BUTTON} onClick={choose}>
        Choose a model
      </button>
    </div>
  );
}
