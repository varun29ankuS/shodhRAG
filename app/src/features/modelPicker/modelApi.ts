/**
 * Client for the model picker commands (`model_picker_commands.rs`) and the
 * shared state every picker on screen reads (the Ask chip, Settings → Model).
 */
import { useCallback, useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { APP_SETTINGS_CHANGED } from '../../lib/appSettings';
import { VIEW_CACHE_KEYS, dropViewCache } from '../../lib/viewCache';
import { useCachedState } from '../../hooks/useCachedState';
import type {
  ConnectError,
  Endpoint,
  EndpointConnected,
  FallbackOffer,
  FallbackQuery,
  ModelPrefs,
  ModelRef,
  PickId,
  PickerError,
  PickerView,
  ProviderId,
} from './modelTypes';
import type { FallbackChain } from './fallbackChain';
import { readFallbackChain } from './fallbackChain';
import { CONNECT_CODES, isProviderId, readModelPrefs, toPickerError } from './modelTypes';

/** Window event sent after the active model changed (the app refreshes its status line). */
export const MODEL_CHANGED_EVENT = 'shodh:model-changed';

/** Window event that opens the model picker of the Ask composer ("Change model" on an error card). */
export const OPEN_MODEL_PICKER_EVENT = 'shodh:open-model-picker';

async function call<T>(command: string, args?: Record<string, unknown>): Promise<T> {
  try {
    return await invoke<T>(command, args);
  } catch (error) {
    throw toPickerError(error);
  }
}

export interface SelectOptions {
  confirmStealth?: boolean;
  sessionOverride?: boolean;
}

export const modelApi = {
  view: (refresh = false) => call<PickerView>('model_picker_view', { refresh }),
  select: (model: ModelRef, options: SelectOptions = {}) =>
    call<PickerView>('model_select', {
      request: { model, confirmStealth: options.confirmStealth ?? false, sessionOverride: options.sessionOverride ?? false },
    }),
  setFavourite: (model: ModelRef, favourite: boolean) => call<ModelPrefs>('model_set_favourite', { model, favourite }),
  setFallback: (fallback: ModelRef | null, alwaysFallBack: boolean) =>
    call<ModelPrefs>('model_set_fallback', { fallback, alwaysFallBack }),
  fallbackOffer: (failed: ModelRef, query: FallbackQuery = { failure: null, detail: null, tried: [] }) =>
    call<FallbackOffer | null>('model_fallback_offer', { failed, failure: query.failure, detail: query.detail, tried: query.tried }),
  setAllowPaid: (allow: boolean) => call<ModelPrefs>('model_set_allow_paid', { allow }),
  /** The fallback chains used now, with each model's health and uptime (Settings → Model). */
  fallbackChain: async (): Promise<FallbackChain | null> => readFallbackChain(await call<unknown>('model_fallback_chain')),
  choosePick: (pick: PickId, sessionOverride = false) => call<PickerView>('model_use_pick', { pick, sessionOverride }),
  setProviderOrder: (order: ProviderId[]) => call<ModelPrefs>('model_set_provider_order', { order }),
  setBaseUrl: (provider: ProviderId, url: string | null) => call<ModelPrefs>('model_set_base_url', { provider, url }),
};

export type { ConnectError } from './modelTypes';

/** Normalise anything a connect command (`connect_commands.rs`) rejected with. */
export function toConnectError(error: unknown): ConnectError {
  if (typeof error === 'object' && error !== null && typeof (error as { message?: unknown }).message === 'string') {
    const e = error as { code?: unknown; message: string; candidates?: unknown };
    const code = (CONNECT_CODES as readonly unknown[]).includes(e.code) ? (e.code as ConnectError['code']) : 'failed';
    const candidates = Array.isArray(e.candidates) ? e.candidates.filter(isProviderId) : [];
    return { code, message: e.message, candidates };
  }
  return { code: 'failed', message: error instanceof Error ? error.message : String(error), candidates: [] };
}

async function connectCall<T>(command: string, args?: Record<string, unknown>): Promise<T> {
  try {
    return await invoke<T>(command, args);
  } catch (error) {
    throw toConnectError(error);
  }
}

/** Sign-in progress (`connect-sign-in` events). */
export const SIGN_IN_EVENT = 'connect-sign-in';

export type SignInStep =
  | { kind: 'open_page'; url: string }
  /** The sign-in also takes the code, or the whole address the browser was sent to, pasted here. */
  | { kind: 'paste_code' }
  | { kind: 'progress'; message: string }
  | { kind: 'saved' };

export interface SignInEvent {
  provider: ProviderId;
  phase: 'step' | 'connected' | 'failed' | 'cancelled';
  step?: SignInStep;
  message?: string;
  /** A failed sign-in's page to open (Google's account verification). */
  link?: string;
}

/** The three ways to connect (Settings → Model → Connect). */
export const connectApi = {
  signIn: (provider: ProviderId) => connectCall<void>('connect_sign_in', { provider }),
  cancelSignIn: () => connectCall<void>('connect_sign_in_cancel'),
  /** Finish the running sign-in with the code (or the browser's whole address) pasted here. */
  pasteSignInCode: (code: string) => connectCall<void>('connect_sign_in_paste', { code }),
  signOut: (provider: ProviderId) => connectCall<void>('connect_sign_out', { provider }),
  saveKey: (key: string, provider: ProviderId | null) =>
    connectCall<{ provider: ProviderId; label: string }>('connect_save_key', { key, provider }),
  removeKey: (provider: ProviderId) => connectCall<void>('connect_remove_key', { provider }),
  /** Save LM Studio's API token (an empty token removes it). */
  setLmStudioToken: (token: string) => connectCall<void>('connect_set_lmstudio_token', { token }),
  /** Download the agent runtime (needed before signing in). */
  installRuntime: () => connectCall<unknown>('agent_install_runtime'),
  /**
   * Connect an OpenAI-compatible endpoint: Sarvam (its address is fixed) or the person's own
   * server at `url`. The key is checked with one model-list request before anything is saved.
   */
  connectEndpoint: (provider: ProviderId, url: string | null, key: string | null, name: string | null) =>
    connectCall<EndpointConnected>('connect_endpoint', { provider, url, key, name }),
  /** List a connected endpoint's models again. */
  refreshEndpoint: (provider: ProviderId) => connectCall<EndpointConnected>('connect_endpoint_refresh', { provider }),
  /** Add a model by id to a connected endpoint. */
  addEndpointModel: (provider: ProviderId, model: string) =>
    connectCall<Endpoint>('connect_endpoint_add_model', { provider, model }),
  /** Disconnect an endpoint: its key, address and models are removed. */
  removeEndpoint: (provider: ProviderId) => connectCall<void>('connect_endpoint_remove', { provider }),
};

export function announceModelChange() {
  window.dispatchEvent(new CustomEvent(MODEL_CHANGED_EVENT));
}

export interface ModelPickerHandle {
  view: PickerView | null;
  loading: boolean;
  /** Why the list could not be loaded at all. */
  loadError: string | null;
  reload: (refresh?: boolean) => Promise<void>;
  /** Select a model; resolves with the refusal (stealth confirmation, environment, key…) or null. */
  select: (model: ModelRef, options?: SelectOptions) => Promise<PickerError | null>;
  setFavourite: (model: ModelRef, favourite: boolean) => Promise<void>;
  setFallback: (fallback: ModelRef | null, alwaysFallBack: boolean) => Promise<PickerError | null>;
  /** Use one of the four picks; resolves with the refusal or null. */
  choosePick: (pick: PickId, sessionOverride?: boolean) => Promise<PickerError | null>;
}

/**
 * The picker's state. `active` loads it on mount (and on every model change
 * anywhere in the app); settings changes update favourites and recent models
 * in place.
 */
/** Shortest time between two detections started by the window regaining focus. */
const FOCUS_RELOAD_MS = 5000;

export function useModelPicker(active = true): ModelPickerHandle {
  // The last view read this session shows at once (Settings → Model opened
  // again); the load on mount refreshes it.
  const [view, setView] = useCachedState<PickerView>(VIEW_CACHE_KEYS.modelPicker);
  const [loading, setLoading] = useState(false);
  const [loadError, setLoadError] = useState<string | null>(null);

  const reload = useCallback(async (refresh = false) => {
    setLoading(true);
    try {
      setView(await modelApi.view(refresh));
      setLoadError(null);
    } catch (error) {
      // The view shown (kept from earlier) is not current: the error is shown with it, the next mount reads afresh.
      dropViewCache(VIEW_CACHE_KEYS.modelPicker);
      setLoadError(toPickerError(error).message);
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    if (!active) return;
    void reload(false);
    const onChanged = () => void reload(false);
    window.addEventListener(MODEL_CHANGED_EVENT, onChanged);
    // Back from starting LM Studio (or its server) in another window: detect again,
    // at most every few seconds.
    let lastFocusReload = Date.now();
    const onFocus = () => {
      if (Date.now() - lastFocusReload < FOCUS_RELOAD_MS) return;
      lastFocusReload = Date.now();
      void reload(false);
    };
    window.addEventListener('focus', onFocus);
    return () => {
      window.removeEventListener(MODEL_CHANGED_EVENT, onChanged);
      window.removeEventListener('focus', onFocus);
    };
  }, [active, reload]);

  useEffect(() => {
    if (!active) return;
    let disposed = false;
    let unlisten: (() => void) | null = null;
    listen<unknown>(APP_SETTINGS_CHANGED, event => {
      const payload = event.payload;
      if (typeof payload !== 'object' || payload === null) return;
      const prefs = readModelPrefs((payload as { models?: unknown }).models);
      setView(v => (v ? { ...v, prefs } : v));
    })
      .then(fn => {
        if (disposed) fn();
        else unlisten = fn;
      })
      .catch(error => console.error('Model settings listener failed:', error));
    return () => {
      disposed = true;
      if (unlisten) unlisten();
    };
  }, [active]);

  const select = useCallback(async (model: ModelRef, options: SelectOptions = {}) => {
    try {
      setView(await modelApi.select(model, options));
      announceModelChange();
      return null;
    } catch (error) {
      return toPickerError(error);
    }
  }, []);

  const setFavourite = useCallback(async (model: ModelRef, favourite: boolean) => {
    try {
      const prefs = await modelApi.setFavourite(model, favourite);
      setView(v => (v ? { ...v, prefs } : v));
    } catch (error) {
      console.error('Favourite not saved:', toPickerError(error).message);
    }
  }, []);

  const setFallback = useCallback(async (fallback: ModelRef | null, alwaysFallBack: boolean) => {
    try {
      const prefs = await modelApi.setFallback(fallback, alwaysFallBack);
      setView(v => (v ? { ...v, prefs } : v));
      return null;
    } catch (error) {
      return toPickerError(error);
    }
  }, []);

  const choosePick = useCallback(async (pick: PickId, sessionOverride = false) => {
    try {
      setView(await modelApi.choosePick(pick, sessionOverride));
      announceModelChange();
      return null;
    } catch (error) {
      return toPickerError(error);
    }
  }, []);

  return { view, loading, loadError, reload, select, setFavourite, setFallback, choosePick };
}
