/**
 * Settings → Model → Connect → "Your own API": what the Sarvam and
 * OpenAI-compatible cards and their setups show, as pure functions of the saved
 * endpoint, the picker's view and the last check (`connect_endpoint` in
 * `connect_commands.rs`). Every state has a short label, at most one line of
 * detail, a tone and one obvious action.
 */
import type { ConnectError, Endpoint, EndpointConnected, EndpointModel, ModelPrefs, ModelRef, ProviderId } from './modelTypes.ts';
import { PROVIDER_LABELS } from './modelTypes.ts';

/** The two endpoint cards, in the order shown. */
export const ENDPOINT_CARDS = ['sarvam', 'custom'] as const satisfies readonly ProviderId[];
export type EndpointProvider = (typeof ENDPOINT_CARDS)[number];

export function isEndpointProvider(provider: ProviderId | null | undefined): provider is EndpointProvider {
  return provider === 'sarvam' || provider === 'custom';
}

/** Sarvam's fixed address (`harness::endpoint::SARVAM_BASE_URL`). */
export const SARVAM_ADDRESS = 'https://api.sarvam.ai/v2';

/** The "Your own API" row (`data-testid`), for the launch tour's scenes. Each card's button
 * carries its provider in `data-endpoint-card`. */
export const OWN_API_ROW = 'own-api-row';
/** The own server's address field (`data-testid`). */
export const ENDPOINT_ADDRESS_FIELD = 'endpoint-address';
/** The Model part of Settings → Model (its four picks, `data-testid`), where a model is chosen again. */
export const MODEL_PICKS_PART = 'model-picks';

/** More models than this get a search field. */
export const MODEL_SEARCH_FROM = 8;

/** A setup's progress: nothing asked yet, a check running, or the last check's answer. */
export type SetupPhase =
  | { kind: 'idle' }
  | { kind: 'checking' }
  | { kind: 'done'; result: EndpointConnected }
  | { kind: 'failed'; error: ConnectError };

export const IDLE: SetupPhase = { kind: 'idle' };

export type Tone = 'neutral' | 'busy' | 'ok' | 'warn' | 'error';

/**
 * The one obvious action of a state: connect (the form), focus the key or the
 * address to fix it, check again, add a model by id, or pick a model from the list.
 */
export type SetupAction = 'connect' | 'fix_key' | 'fix_address' | 'check_again' | 'add_model' | 'pick_model';

export type SetupStateId =
  | 'not_connected'
  | 'local_only'
  | 'checking'
  | 'connected'
  | 'no_list'
  | 'no_models'
  | 'limited'
  | 'key_missing'
  | 'rejected'
  | 'needs_key'
  | 'not_openai'
  | 'redirect'
  | 'insecure'
  | 'unreachable'
  | 'invalid'
  | 'failed';

export interface SetupStatus {
  state: SetupStateId;
  /** One to three words. */
  label: string;
  /** One line, or none. */
  detail: string | null;
  tone: Tone;
  action: SetupAction | null;
}

export interface SetupInput {
  provider: EndpointProvider;
  /** The endpoint as saved in the settings; null when it is not connected. */
  saved: Endpoint | null;
  /** The picker counts it as connected (its key is there, or it needs none). */
  keyOk: boolean;
  localOnly: boolean;
  phase: SetupPhase;
}

/** `http(s)://localhost`, `127.x.x.x` or `[::1]` (`catalog_fetch::is_loopback_url`). */
export function isLoopbackUrl(url: string): boolean {
  let parsed: URL;
  try {
    parsed = new URL(url.trim());
  } catch {
    return false;
  }
  if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') return false;
  const host = parsed.hostname.toLowerCase();
  return host === 'localhost' || host === '[::1]' || /^127\.\d{1,3}\.\d{1,3}\.\d{1,3}$/.test(host);
}

/**
 * Requests to `url` are not encrypted: plain http, which the address rule allows only
 * to this computer or a private network (`model_choice::is_encrypted`).
 */
export function isNotEncrypted(url: string): boolean {
  try {
    return new URL(url.trim()).protocol === 'http:';
  } catch {
    return false;
  }
}

/** The address's host and port, as people read it ("192.168.1.20:8000"). */
export function addressHost(url: string): string | null {
  try {
    return new URL(url.trim()).host || null;
  } catch {
    return null;
  }
}

/** Prompts stay on this computer: the own server at a loopback address (`Endpoint::is_on_device`). */
export function isOnDevice(endpoint: Pick<Endpoint, 'provider' | 'url'>): boolean {
  return endpoint.provider === 'custom' && isLoopbackUrl(endpoint.url);
}

/** Whether Local-only mode leaves the endpoint usable: only the own server on this computer. */
export function allowedInLocalOnly(endpoint: Pick<Endpoint, 'provider' | 'url'>): boolean {
  return isOnDevice(endpoint);
}

/** The name an endpoint's models go by: Sarvam, or the own server's name, else its host. */
export function endpointTitle(endpoint: Pick<Endpoint, 'provider' | 'url' | 'name'>): string {
  if (endpoint.provider !== 'custom') return PROVIDER_LABELS[endpoint.provider];
  return endpoint.name?.trim() || addressHost(endpoint.url) || PROVIDER_LABELS.custom;
}

/** A provider's name in the picker: an endpoint's own title when it is connected. */
export function providerLabel(provider: ProviderId, endpoints: readonly Endpoint[]): string {
  const endpoint = endpoints.find(e => e.provider === provider);
  return endpoint ? endpointTitle(endpoint) : PROVIDER_LABELS[provider];
}

/** The endpoint's models: the listed ones, then those added by id (`Endpoint::catalog_models`). */
export function endpointModels(endpoint: Endpoint): EndpointModel[] {
  const listed = endpoint.models;
  const byId = endpoint.byId.filter(id => !listed.some(m => m.id === id)).map(id => ({ id }));
  return [...listed, ...byId];
}

/** The models whose id or access value contains `query` (case ignored). */
export function filterModels(models: readonly EndpointModel[], query: string): EndpointModel[] {
  const q = query.trim().toLowerCase();
  if (!q) return [...models];
  return models.filter(m => m.id.toLowerCase().includes(q) || (m.access ?? '').toLowerCase().includes(q));
}

function plural(n: number, one: string, many: string): string {
  return `${n} ${n === 1 ? one : many}`;
}

function refusal(error: ConnectError): SetupStatus {
  const detail = error.message.trim() || null;
  switch (error.code) {
    case 'rejected':
      return { state: 'rejected', label: 'Key rejected', detail, tone: 'error', action: 'fix_key' };
    case 'needs_key':
      return { state: 'needs_key', label: 'Key needed', detail, tone: 'error', action: 'fix_key' };
    case 'missing_key':
      return { state: 'key_missing', label: 'Key missing', detail, tone: 'warn', action: 'fix_key' };
    case 'not_openai':
      return { state: 'not_openai', label: 'Not an OpenAI API', detail, tone: 'error', action: 'fix_address' };
    case 'redirect':
      return { state: 'redirect', label: 'Redirected', detail, tone: 'error', action: 'fix_address' };
    case 'insecure':
      return { state: 'insecure', label: 'Plain http refused', detail, tone: 'error', action: 'fix_address' };
    case 'unreachable':
      return { state: 'unreachable', label: "Can't reach", detail, tone: 'error', action: 'check_again' };
    case 'local_only':
      return { state: 'local_only', label: 'Local-only on', detail, tone: 'neutral', action: null };
    case 'invalid':
      return { state: 'invalid', label: 'Not valid', detail, tone: 'error', action: null };
    default:
      return { state: 'failed', label: 'Not connected', detail, tone: 'error', action: 'check_again' };
  }
}

/** What a setup shows now, and its one action. */
export function setupStatus({ provider, saved, keyOk, localOnly, phase }: SetupInput): SetupStatus {
  if (phase.kind === 'checking') {
    return { state: 'checking', label: 'Checking…', detail: null, tone: 'busy', action: null };
  }
  if (phase.kind === 'failed') return refusal(phase.error);
  if (!saved) {
    if (localOnly && provider === 'sarvam') {
      return { state: 'local_only', label: 'Off in Local-only', detail: 'Sarvam is off this computer.', tone: 'neutral', action: null };
    }
    if (localOnly) {
      return { state: 'not_connected', label: 'Not connected', detail: 'Local-only: this computer only.', tone: 'neutral', action: 'connect' };
    }
    return { state: 'not_connected', label: 'Not connected', detail: null, tone: 'neutral', action: 'connect' };
  }
  if (localOnly && !allowedInLocalOnly(saved)) {
    return { state: 'local_only', label: 'Off in Local-only', detail: 'It is off this computer.', tone: 'neutral', action: null };
  }
  if (!keyOk) {
    return { state: 'key_missing', label: 'Key missing', detail: 'Paste the key again.', tone: 'warn', action: 'fix_key' };
  }
  const result = phase.kind === 'done' ? phase.result : null;
  if (result?.state === 'limited') {
    return {
      state: 'limited',
      label: 'Key OK · limited',
      detail: result.message?.trim() || 'Out of credit or rate-limited.',
      tone: 'warn',
      action: 'check_again',
    };
  }
  const models = endpointModels(saved);
  if (result?.state === 'no_list' || saved.listedAtMs === null) {
    return {
      state: 'no_list',
      label: 'Connected · no list',
      detail: result?.tryV1 ? 'No model list. Try adding /v1.' : 'Add a model by id.',
      tone: 'ok',
      action: 'add_model',
    };
  }
  if (models.length === 0) {
    return { state: 'no_models', label: 'No models', detail: 'The server lists none.', tone: 'warn', action: 'check_again' };
  }
  return { state: 'connected', label: `Connected · ${plural(models.length, 'model', 'models')}`, detail: null, tone: 'ok', action: 'pick_model' };
}

/** A card's line under its name, and whether it can be opened. */
export interface CardSummary {
  label: string;
  tone: Tone;
  /** "Connect" or "Manage". */
  action: 'Connect' | 'Manage';
  disabled: boolean;
  /** Why it is off, as its tooltip. */
  reason: string | null;
}

export function cardSummary({ provider, saved, keyOk, localOnly }: Omit<SetupInput, 'phase'>): CardSummary {
  if (!saved) {
    if (localOnly && provider === 'sarvam') {
      return { label: 'Off in Local-only', tone: 'neutral', action: 'Connect', disabled: true, reason: 'Local-only mode is on. Sarvam is off this computer.' };
    }
    return { label: provider === 'sarvam' ? 'Indian models' : 'vLLM, gateways', tone: 'neutral', action: 'Connect', disabled: false, reason: null };
  }
  if (localOnly && !allowedInLocalOnly(saved)) {
    return { label: 'Off in Local-only', tone: 'neutral', action: 'Manage', disabled: false, reason: 'Local-only mode is on. Only a server on this computer is used.' };
  }
  if (!keyOk) return { label: 'Key missing', tone: 'warn', action: 'Manage', disabled: false, reason: null };
  return { label: 'Connected', tone: 'ok', action: 'Manage', disabled: false, reason: null };
}

/** Where removing an endpoint leaves the person's model choices. */
export interface RemovalImpact {
  /** The model answering now (or the saved choice) is on the endpoint. */
  current: boolean;
  /** The backup model is on it. */
  backup: boolean;
}

export function removalImpact(
  provider: EndpointProvider,
  active: ModelRef | null | undefined,
  prefs: Pick<ModelPrefs, 'chosen' | 'fallback'>,
): RemovalImpact {
  return {
    current: active?.provider === provider || prefs.chosen?.provider === provider,
    backup: prefs.fallback?.provider === provider,
  };
}

/** The confirm step's line: what stops, and the model choices it takes away. */
export function removalWarning(provider: EndpointProvider, title: string, impact: RemovalImpact): string {
  const what = provider === 'sarvam' ? 'Sarvam' : title;
  if (impact.current && impact.backup) return `Your model and backup use ${what}.`;
  if (impact.current) return `Your current model uses ${what}.`;
  if (impact.backup) return `Your backup model uses ${what}.`;
  return `Answers stop using ${what}.`;
}
