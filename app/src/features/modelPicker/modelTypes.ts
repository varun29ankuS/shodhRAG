/**
 * The model picker's data, as the backend sends it
 * (`model_picker_commands.rs`, `harness/model_catalog.rs`,
 * `harness/model_choice.rs`, `harness/provider_error.rs`), and readers that
 * check it before use.
 */

export type ProviderId =
  | 'openrouter'
  | 'anthropic'
  | 'openai'
  | 'google'
  | 'grok'
  | 'ollama'
  | 'claude-sub'
  | 'chatgpt-sub'
  | 'antigravity-sub'
  | 'lmstudio'
  | 'builtin'
  | 'sarvam'
  | 'custom';

export const PROVIDERS: readonly ProviderId[] = [
  'openrouter',
  'anthropic',
  'openai',
  'google',
  'grok',
  'ollama',
  'claude-sub',
  'chatgpt-sub',
  'antigravity-sub',
  'lmstudio',
  'builtin',
  'sarvam',
  'custom',
];

export const PROVIDER_LABELS: Record<ProviderId, string> = {
  openrouter: 'OpenRouter',
  anthropic: 'Anthropic',
  openai: 'OpenAI',
  google: 'Google',
  grok: 'xAI',
  ollama: 'Ollama',
  'claude-sub': 'Claude (Pro/Max)',
  'chatgpt-sub': 'ChatGPT (Plus/Pro)',
  'antigravity-sub': 'Google Antigravity',
  lmstudio: 'LM Studio',
  builtin: 'Built-in',
  sarvam: 'Sarvam',
  custom: 'OpenAI-compatible',
};

/**
 * Sign-ins Shodh no longer offers (removed in 0.0.12), by their old provider ids: older
 * Activity entries still name them.
 */
export const RETIRED_PROVIDER_LABELS: Readonly<Record<string, string>> = {
  'copilot-sub': 'GitHub Copilot',
  'gemini-sub': 'Google Gemini',
};

/** OpenAI-compatible endpoints connected with an address (fixed for Sarvam) and a key. */
export const ENDPOINT_PROVIDERS: readonly ProviderId[] = ['sarvam', 'custom'];

/** One model of an endpoint's list (`harness::endpoint::EndpointModel`). */
export interface EndpointModel {
  id: string;
  context?: number;
  maxOutput?: number;
  /** The list's `access` value, shown as given. */
  access?: string;
}

/** A connected endpoint as saved in the settings (never its key). */
export interface Endpoint {
  provider: ProviderId;
  url: string;
  name: string | null;
  models: EndpointModel[];
  byId: string[];
  /** When the server last listed its models; null when it has no list. */
  listedAtMs: number | null;
  keyRequired: boolean;
}

/** What connecting (or refreshing) an endpoint found. */
export interface EndpointConnected {
  endpoint: Endpoint;
  label: string;
  /** `listed`, `no_list` (models are added by id) or `limited` (right key, out of credit or rate-limited). */
  state: 'listed' | 'no_list' | 'limited';
  message?: string;
  /** No model list at an address without a version segment: `/v1` may be missing. */
  tryV1: boolean;
  /** https; plain http (to this computer or a private network) is shown as "Not encrypted". */
  encrypted: boolean;
  onDevice: boolean;
}

/** Why a connect command (`connect_commands.rs`) refused. */
export type ConnectErrorCode =
  | 'ambiguous'
  | 'rejected'
  | 'needs_key'
  | 'missing_key'
  | 'not_connected'
  | 'not_openai'
  | 'redirect'
  | 'insecure'
  | 'local_only'
  | 'unreachable'
  | 'invalid'
  | 'runtime_missing'
  | 'busy'
  | 'failed';

export const CONNECT_CODES: readonly ConnectErrorCode[] = [
  'ambiguous',
  'rejected',
  'needs_key',
  'missing_key',
  'not_connected',
  'not_openai',
  'redirect',
  'insecure',
  'local_only',
  'unreachable',
  'invalid',
  'runtime_missing',
  'busy',
  'failed',
];

/** A refusal from a connect command. */
export interface ConnectError {
  code: ConnectErrorCode;
  message: string;
  /** For `ambiguous`: the providers the key may belong to. */
  candidates: ProviderId[];
}

/** Providers connected with an API key. */
export const KEY_PROVIDERS: readonly ProviderId[] = ['openrouter', 'anthropic', 'openai', 'google', 'grok'];

export interface ModelRef {
  provider: ProviderId;
  model: string;
}

export type ToolSupport = 'yes' | 'no' | 'unknown';
export type ModelTier = 'free' | 'paid' | 'local' | 'subscription';
export type PrivacyNote = 'may_log_prompts' | 'provider_terms' | 'on_device';

export interface CatalogModel {
  provider: ProviderId;
  id: string;
  name: string;
  contextLength: number | null;
  /** USD per million input tokens; null when unknown. */
  promptPerMillion: number | null;
  /** USD per million output tokens; null when unknown. */
  completionPerMillion: number | null;
  tools: ToolSupport;
  tier: ModelTier;
  privacy: PrivacyNote;
  stealth: boolean;
  /** Accepts images as input; null or absent when unknown. */
  imageInput?: boolean | null;
}

export type ModelSource = 'session' | 'environment' | 'settings';

export interface ActiveModel {
  model: ModelRef;
  source: ModelSource;
}

export type PickId = 'best' | 'fast' | 'free' | 'private';

export const PICKS: readonly PickId[] = ['best', 'fast', 'free', 'private'];

export interface BaseUrl {
  provider: ProviderId;
  url: string;
}

export interface ModelPrefs {
  chosen: ModelRef | null;
  fallback: ModelRef | null;
  alwaysFallBack: boolean;
  /** A free model may fall back to one billed per token (off by default). */
  allowPaidBackups: boolean;
  stealthAccepted: string[];
  recent: ModelRef[];
  favourites: ModelRef[];
  /** The pick the chosen model came from; null for a model chosen by id. */
  pick: PickId | null;
  providerOrder: ProviderId[];
  baseUrls: BaseUrl[];
  /** Connected OpenAI-compatible endpoints (Sarvam, the person's own server); never their keys. */
  endpoints: Endpoint[];
}

export const EMPTY_MODEL_PREFS: ModelPrefs = {
  chosen: null,
  fallback: null,
  alwaysFallBack: false,
  allowPaidBackups: false,
  stealthAccepted: [],
  recent: [],
  favourites: [],
  pick: null,
  providerOrder: [],
  baseUrls: [],
  endpoints: [],
};

/** One of the four picks, resolved from the connected providers. */
export interface PickOption {
  pick: PickId;
  label: string;
  model: ModelRef | null;
  name: string | null;
  fallbacks: ModelRef[];
}

export type SignInState = 'connected' | 'expired' | 'signed_out';

export interface SubscriptionStatus {
  provider: ProviderId;
  label: string;
  state: SignInState;
  accounts: string[];
  /** Always shown next to the button (Claude's terms). */
  note: string | null;
  /** Shown before the sign-in opens, which starts only once the person continues (Antigravity's terms). */
  warning?: string | null;
}

export interface KeyStatus {
  provider: ProviderId;
  label: string;
  /** `vault` (OS credential store) or `environment` (cannot be removed here). */
  source: 'vault' | 'environment';
}

/** What LM Studio detection found (`LmStudioState`). */
export type LmStudioState = 'running' | 'noChatModel' | 'needsToken' | 'serverOff' | 'notRunning';

export interface LocalServer {
  running: boolean;
  models: string[];
  /** LM Studio only: what detection found. */
  state?: LmStudioState;
  /** LM Studio only: the address asked. */
  address?: string;
  /** LM Studio only: an API token is saved for it. */
  hasToken?: boolean;
}

export type CatalogStatus = 'fresh' | 'cached' | 'unavailable' | 'local_only';

export interface PickerView {
  active: ActiveModel | null;
  environment: ModelRef | null;
  models: CatalogModel[];
  catalogStatus: CatalogStatus;
  catalogFetchedAtMs: number | null;
  catalogError: string | null;
  ollamaRunning: boolean;
  keyed: ProviderId[];
  connected: ProviderId[];
  localOnly: boolean;
  envAllowsStealth: boolean;
  prefs: ModelPrefs;
  picks: PickOption[];
  subscriptions: SubscriptionStatus[];
  keys: KeyStatus[];
  lmstudio: LocalServer;
  ollama: LocalServer;
  ollamaNote: string;
  providerOrder: ProviderId[];
}

export type ProviderErrorKind =
  | 'rate_limited'
  | 'quota_exhausted'
  | 'model_unavailable'
  | 'auth'
  | 'timeout'
  | 'network'
  | 'invalid_request'
  | 'context_too_long'
  | 'content_filtered'
  | 'empty_response'
  | 'other';

export interface ProviderError {
  kind: ProviderErrorKind;
  status: number | null;
  retryAfterSecs: number | null;
  /** The provider behind a router that failed (OpenRouter's upstream), when named. */
  upstream?: string | null;
  /** When a rate limit or a used-up quota resets (Unix ms), when the provider said. */
  resetsAtMs?: number | null;
}

export interface FallbackOffer {
  model: ModelRef;
  name: string;
  /** The failed model's display name. */
  failedName: string;
  /** Retry without asking: "always fall back" is on, or the model came from a pick. */
  automatic: boolean;
}

/** What the fallback should know about a failure (`model_fallback_offer`). */
export interface FallbackQuery {
  failure: ProviderErrorKind | null;
  /** The provider's message (an account's rate limit reads differently from one model's). */
  detail: string | null;
  /** Models this answer already ran with (never offered again). */
  tried: ModelRef[];
}

/** One answer run with another model (sent with `agent_start`). */
export interface ModelOverride {
  model: ModelRef;
  automatic: boolean;
  failure: ProviderErrorKind | null;
}

export type PickerErrorCode =
  | 'invalid'
  | 'local_only'
  | 'missing_key'
  | 'not_connected'
  | 'stealth_confirmation'
  | 'environment_set'
  | 'failed';

export interface PickerError {
  code: PickerErrorCode;
  message: string;
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

export function isProviderId(value: unknown): value is ProviderId {
  return typeof value === 'string' && (PROVIDERS as readonly string[]).includes(value);
}

export function readModelRef(value: unknown): ModelRef | null {
  if (!isRecord(value) || !isProviderId(value.provider) || typeof value.model !== 'string' || !value.model.trim()) return null;
  return { provider: value.provider, model: value.model };
}

function refs(value: unknown): ModelRef[] {
  return Array.isArray(value) ? value.map(readModelRef).filter((r): r is ModelRef => r !== null) : [];
}

export function isPickId(value: unknown): value is PickId {
  return typeof value === 'string' && (PICKS as readonly string[]).includes(value);
}

function baseUrls(value: unknown): BaseUrl[] {
  if (!Array.isArray(value)) return [];
  return value
    .filter(isRecord)
    .filter(v => isProviderId(v.provider) && typeof v.url === 'string')
    .map(v => ({ provider: v.provider as ProviderId, url: v.url as string }));
}

function count(value: unknown): number | undefined {
  return typeof value === 'number' && Number.isInteger(value) && value > 0 ? value : undefined;
}

function readEndpointModel(value: unknown): EndpointModel | null {
  if (!isRecord(value) || typeof value.id !== 'string' || !value.id.trim()) return null;
  const context = count(value.context);
  const maxOutput = count(value.maxOutput);
  const access = typeof value.access === 'string' && value.access.trim() ? value.access.trim() : undefined;
  return {
    id: value.id,
    ...(context === undefined ? {} : { context }),
    ...(maxOutput === undefined ? {} : { maxOutput }),
    ...(access === undefined ? {} : { access }),
  };
}

/** A saved endpoint (`harness::endpoint::Endpoint`), or null when it is not one. */
export function readEndpoint(value: unknown): Endpoint | null {
  if (!isRecord(value) || !isProviderId(value.provider) || !ENDPOINT_PROVIDERS.includes(value.provider)) return null;
  if (typeof value.url !== 'string' || !value.url.trim()) return null;
  const name = typeof value.name === 'string' && value.name.trim() ? value.name.trim() : null;
  const models = Array.isArray(value.models) ? value.models.map(readEndpointModel).filter((m): m is EndpointModel => m !== null) : [];
  const byId = Array.isArray(value.byId) ? value.byId.filter((id): id is string => typeof id === 'string' && id.trim().length > 0) : [];
  const listedAtMs = typeof value.listedAtMs === 'number' && Number.isFinite(value.listedAtMs) ? value.listedAtMs : null;
  return { provider: value.provider, url: value.url, name, models, byId, listedAtMs, keyRequired: value.keyRequired !== false };
}

/** The `models` section of the settings (from `app-settings-changed`); defaults for anything missing. */
export function readModelPrefs(value: unknown): ModelPrefs {
  if (!isRecord(value)) return EMPTY_MODEL_PREFS;
  return {
    chosen: readModelRef(value.chosen),
    fallback: readModelRef(value.fallback),
    alwaysFallBack: value.alwaysFallBack === true,
    allowPaidBackups: value.allowPaidBackups === true,
    stealthAccepted: Array.isArray(value.stealthAccepted) ? value.stealthAccepted.filter((s): s is string => typeof s === 'string') : [],
    recent: refs(value.recent),
    favourites: refs(value.favourites),
    pick: isPickId(value.pick) ? value.pick : null,
    providerOrder: Array.isArray(value.providerOrder) ? value.providerOrder.filter(isProviderId) : [],
    baseUrls: baseUrls(value.baseUrls),
    endpoints: Array.isArray(value.endpoints) ? value.endpoints.map(readEndpoint).filter((e): e is Endpoint => e !== null) : [],
  };
}

const ERROR_KINDS: readonly ProviderErrorKind[] = [
  'rate_limited',
  'quota_exhausted',
  'model_unavailable',
  'auth',
  'timeout',
  'network',
  'invalid_request',
  'context_too_long',
  'content_filtered',
  'empty_response',
  'other',
];

/** Longest upstream provider name shown. */
const MAX_UPSTREAM_CHARS = 64;

/** A `providerError` from a `run_finished` event (or a stored transcript); null when absent or malformed. */
export function readProviderError(value: unknown): ProviderError | null {
  if (!isRecord(value) || !(ERROR_KINDS as readonly unknown[]).includes(value.kind)) return null;
  const whole = (x: unknown) => (typeof x === 'number' && Number.isInteger(x) && x >= 0 ? x : null);
  const upstream = typeof value.upstream === 'string' ? value.upstream.trim() : '';
  return {
    kind: value.kind as ProviderErrorKind,
    status: whole(value.status),
    retryAfterSecs: whole(value.retryAfterSecs),
    ...(upstream && upstream.length <= MAX_UPSTREAM_CHARS ? { upstream } : {}),
    ...(whole(value.resetsAtMs) !== null ? { resetsAtMs: whole(value.resetsAtMs) } : {}),
  };
}

const PICKER_CODES: readonly PickerErrorCode[] = [
  'invalid',
  'local_only',
  'missing_key',
  'not_connected',
  'stealth_confirmation',
  'environment_set',
  'failed',
];

/** Normalise anything a picker command rejected with. */
export function toPickerError(error: unknown): PickerError {
  if (isRecord(error) && typeof error.message === 'string') {
    const code = (PICKER_CODES as readonly unknown[]).includes(error.code) ? (error.code as PickerErrorCode) : 'failed';
    return { code, message: error.message };
  }
  if (error instanceof Error) return { code: 'failed', message: error.message };
  return { code: 'failed', message: typeof error === 'string' ? error : 'The model settings could not be changed.' };
}

/** The runtime's provider names in a run's model (`openrouter/vendor/model`). */
const RUNTIME_PROVIDERS: Record<string, ProviderId> = {
  openrouter: 'openrouter',
  anthropic: 'anthropic',
  openai: 'openai',
  google: 'google',
  xai: 'grok',
  ollama: 'ollama',
  'openai-codex': 'chatgpt-sub',
  'google-antigravity': 'antigravity-sub',
  'lm-studio': 'lmstudio',
  'shodh-builtin': 'builtin',
  'shodh-sarvam': 'sarvam',
  'shodh-custom': 'custom',
};

/** The model a run used, from its `run_started` model (`provider/model-id`). */
export function modelRefFromRun(model: string | null): ModelRef | null {
  if (!model) return null;
  const slash = model.indexOf('/');
  if (slash <= 0 || slash === model.length - 1) return null;
  const provider = RUNTIME_PROVIDERS[model.slice(0, slash).toLowerCase()];
  return provider ? { provider, model: model.slice(slash + 1) } : null;
}

export function sameModel(a: ModelRef | null | undefined, b: ModelRef | null | undefined): boolean {
  return !!a && !!b && a.provider === b.provider && a.model === b.model;
}
