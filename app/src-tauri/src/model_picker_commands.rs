//! The model picker: which models can answer, which one answers next, and
//! the fallback offered when a model is rate-limited or unavailable.
//!
//! - The list combines OpenRouter's public model list (cached in `shodh.db`
//!   with a TTL, so prices show offline), the curated models of connected
//!   key and subscription providers (`model_picks.json`) and the models
//!   loaded in LM Studio. Models without tool calling are left out: the
//!   agent needs tools. Ollama's models are reported but cannot be chosen.
//! - The four picks (Best quality, Fast & cheap, Free, Private) resolve
//!   from the connected providers; a pick's list is its automatic fallback
//!   order.
//! - A selection is saved in the settings file ([`ModelPrefs`]; keys stay in
//!   the OS keychain) and used from the next answer: the agent session of a
//!   conversation restarts with the new model when it next starts, never in
//!   the middle of an answer.
//! - `SHODH_LLM_PROVIDER` / `SHODH_LLM_MODEL` set the model at startup. The
//!   picker shows that and can override it for this session only.
//! - Every switch is audited as `model_change` (from, to, reason; no keys).

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::json;
use shodh_rag::audit::{AuditEventType, AuditRecord};
use shodh_rag::harness::catalog_cache::{CachedCatalog, CatalogCache, CATALOG_TTL};
use shodh_rag::harness::catalog_fetch::fetch_openrouter;
use shodh_rag::harness::endpoint::Endpoint;
use shodh_rag::harness::model::OLLAMA_DEFAULT_HOST;
use shodh_rag::harness::model_catalog::{
    build_catalog, CatalogInputs, CatalogModel, ModelRef, ProviderId, ProviderKind,
};
use shodh_rag::harness::model_choice::{
    check_selection, model_change_payload, resolve_active, ActiveModel, BaseUrl, ChangeReason,
    ModelPrefs, ModelSource, Selection, SelectionContext,
};
use shodh_rag::harness::model_picks::{
    model_name, provider_order, resolve_chain, table, Pick, PickContext,
};
use shodh_rag::harness::omp_auth;
use shodh_rag::harness::retired_sign_ins::{
    self, NamedModel, RetiredSignIn, RetiredSignIns, RETIRED,
};
use shodh_rag::harness::sidecar::OmpLayout;
use shodh_rag::harness::stealth_allowed_by_env;
use shodh_rag::inbox::{InboxKind, InboxLink, InboxStatus, NewInboxItem};
use shodh_rag::llm::{ApiProvider, LLMMode};
use tauri::{AppHandle, Manager, State};
use tokio::sync::Mutex as AsyncMutex;

use crate::app_settings::{broadcast, SettingsStore};
use crate::audit_commands::AuditState;
use crate::connect_commands::{
    key_statuses, refresh_local, refresh_subscriptions, ConnectState, KeyStatus, LocalServer,
    SubscriptionStatus, OLLAMA_NOTE,
};
use crate::llm_commands::{activate_mode, LLMState};

/// Cache key of OpenRouter's list in `model_catalog_cache`.
const OPENROUTER_SOURCE: &str = "openrouter";

/// Typed failure of a picker command, for the UI.
#[derive(Debug, Clone, Serialize, thiserror::Error)]
#[serde(rename_all = "camelCase")]
#[error("{message}")]
pub struct PickerError {
    /// `invalid`, `local_only`, `missing_key`, `not_connected`,
    /// `stealth_confirmation`, `environment_set` or `failed`.
    pub code: &'static str,
    pub message: String,
}

impl PickerError {
    fn failed(message: impl Into<String>) -> Self {
        Self {
            code: "failed",
            message: message.into(),
        }
    }
}

impl From<shodh_rag::harness::model_choice::SelectionError> for PickerError {
    fn from(e: shodh_rag::harness::model_choice::SelectionError) -> Self {
        use shodh_rag::harness::model_choice::SelectionError as E;
        let code = match &e {
            E::Invalid(_) => "invalid",
            E::LocalOnly(_) => "local_only",
            E::MissingKey(_) => "missing_key",
            E::NotConnected(_) => "not_connected",
            E::Unsupported => "invalid",
            E::StealthNeedsConfirmation(_) => "stealth_confirmation",
            E::EnvironmentSet(_) => "environment_set",
        };
        Self {
            code,
            message: e.to_string(),
        }
    }
}

type PickerResult<T> = Result<T, PickerError>;

/// Process-wide picker state: what the environment set at startup, this
/// session's override and the open model-list cache.
#[derive(Default)]
pub struct ModelPickerState {
    environment: Mutex<Option<ModelRef>>,
    session_override: Mutex<Option<ModelRef>>,
    cache: Mutex<Option<Arc<CatalogCache>>>,
    /// One model-list refresh at a time.
    refresh: AsyncMutex<()>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl ModelPickerState {
    fn set_environment(&self, model: Option<ModelRef>) {
        *lock(&self.environment) = model;
    }

    fn environment(&self) -> Option<ModelRef> {
        lock(&self.environment).clone()
    }

    fn session_override(&self) -> Option<ModelRef> {
        lock(&self.session_override).clone()
    }

    fn set_session_override(&self, model: Option<ModelRef>) {
        *lock(&self.session_override) = model;
    }

    /// The model the next answer uses (the app's configured model) and where
    /// that choice comes from. `None` when no picker model is configured
    /// (no model, or the llama.cpp file).
    pub fn active(&self, llm: &LLMState) -> Option<ActiveModel> {
        let model = configured_model(llm)?;
        let source = if self.session_override().as_ref() == Some(&model) {
            ModelSource::Session
        } else if self.environment().as_ref() == Some(&model) {
            ModelSource::Environment
        } else {
            ModelSource::Settings
        };
        Some(ActiveModel { model, source })
    }

    fn cache(&self, audit: &AuditState) -> Option<Arc<CatalogCache>> {
        let mut slot = lock(&self.cache);
        if slot.is_none() {
            let (path, key) = audit.database()?;
            match CatalogCache::open(&path, key.as_ref()) {
                Ok(cache) => *slot = Some(Arc::new(cache)),
                Err(e) => {
                    tracing::warn!("Model list cache unavailable: {e}");
                    return None;
                }
            }
        }
        slot.clone()
    }

    /// The cached OpenRouter list, however old (never fetched here: an answer never
    /// waits for the network).
    pub(crate) fn cached_openrouter(&self, audit: &AuditState) -> Option<CachedCatalog> {
        self.cache(audit)
            .and_then(|c| c.get(OPENROUTER_SOURCE).ok().flatten())
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

pub(crate) fn data_dir(app: &AppHandle) -> PickerResult<PathBuf> {
    crate::profile::app_data_dir(app)
        .map_err(|e| PickerError::failed(format!("The app data folder is unavailable: {e}")))
}

/// The key for `provider`: the one saved in the app (loaded from the OS
/// keychain), else the provider's environment variable. Never logged.
pub(crate) fn provider_key(llm: &LLMState, provider: ProviderId) -> Option<String> {
    let id = provider.as_str();
    let saved = lock(&llm.api_keys).get(id);
    crate::api_key_store::choose_key(saved, crate::api_key_store::process_env_key(id))
        .map(|(key, _)| key)
}

/// Providers that have a key.
fn keyed_providers(llm: &LLMState) -> Vec<ProviderId> {
    ProviderId::KEYED
        .into_iter()
        .filter(|p| provider_key(llm, *p).is_some())
        .collect()
}

/// The built-in models on this computer, `(id, name)`: a look at the disk, never a
/// start.
pub(crate) fn built_in_models() -> Vec<(String, String)> {
    shodh_rag::local_models::shared()
        .map(|models| models.usable())
        .unwrap_or_default()
}

/// Providers that can answer now: a key, a signed-in subscription, LM
/// Studio running (as last detected), a connected endpoint with its key (or one
/// that needs none).
pub(crate) fn connected_providers(
    llm: &LLMState,
    connect: &ConnectState,
    prefs: &ModelPrefs,
) -> Vec<ProviderId> {
    let mut out = keyed_providers(llm);
    out.extend(connect.signed_in());
    if connect.lmstudio().running {
        out.push(ProviderId::LmStudio);
    }
    if !built_in_models().is_empty() {
        out.push(ProviderId::BuiltIn);
    }
    out.extend(
        prefs
            .endpoints
            .iter()
            .filter(|e| endpoint_key(llm, e).is_ok())
            .map(|e| e.provider),
    );
    out
}

fn not_connected(provider: ProviderId) -> PickerError {
    PickerError {
        code: "not_connected",
        message: format!(
            "{} is not connected. Connect it in Settings → Model.",
            provider.label()
        ),
    }
}

fn missing_key(provider: ProviderId) -> PickerError {
    PickerError {
        code: "missing_key",
        message: format!(
            "{} has no API key. Add one in Settings → Model.",
            provider.label()
        ),
    }
}

/// An endpoint's key: required for Sarvam (and an own server connected with one),
/// none for a server that needs none. Never logged.
pub(crate) fn endpoint_key(llm: &LLMState, endpoint: &Endpoint) -> PickerResult<Option<String>> {
    if !endpoint.key_required {
        return Ok(None);
    }
    provider_key(llm, endpoint.provider)
        .map(Some)
        .ok_or_else(|| missing_key(endpoint.provider))
}

/// The key a call to `provider` carries, whatever kind of provider it is: a pasted
/// key, an endpoint's key (or none when its server needs none), or none for a
/// subscription or a server on this computer. An error says what is missing.
pub(crate) fn key_for(
    llm: &LLMState,
    prefs: &ModelPrefs,
    provider: ProviderId,
) -> PickerResult<Option<String>> {
    match provider.kind() {
        ProviderKind::ApiKey => provider_key(llm, provider)
            .map(Some)
            .ok_or_else(|| missing_key(provider)),
        ProviderKind::Endpoint => {
            let endpoint = prefs
                .endpoint(provider)
                .ok_or_else(|| not_connected(provider))?;
            endpoint_key(llm, endpoint)
        }
        ProviderKind::Subscription | ProviderKind::Local => Ok(None),
    }
}

/// The in-process client's provider for `provider`: an endpoint's comes from its
/// saved address.
pub(crate) fn api_provider_for(
    prefs: &ModelPrefs,
    provider: ProviderId,
) -> PickerResult<ApiProvider> {
    match provider.api_provider() {
        Some(api) => Ok(api),
        None => prefs
            .endpoint(provider)
            .map(Endpoint::api_provider)
            .ok_or_else(|| not_connected(provider)),
    }
}

pub(crate) fn ollama_host() -> String {
    std::env::var("OLLAMA_HOST")
        .ok()
        .map(|h| h.trim().to_string())
        .filter(|h| !h.is_empty())
        .map(|h| {
            if h.contains("://") {
                h
            } else {
                format!("http://{h}")
            }
        })
        .unwrap_or_else(|| OLLAMA_DEFAULT_HOST.to_string())
}

/// The model the app's LLM is configured with right now, as a picker entry.
pub(crate) fn configured_model(llm: &LLMState) -> Option<ModelRef> {
    match &lock(&llm.config).mode {
        LLMMode::External {
            provider, model, ..
        } => ProviderId::from_api(provider).map(|p| ModelRef::new(p, model.clone())),
        _ => None,
    }
}

/// The LLM mode for `model`, with its key (subscriptions and local servers need
/// none; neither does an own server connected without one).
fn mode_for(llm: &LLMState, prefs: &ModelPrefs, model: &ModelRef) -> PickerResult<LLMMode> {
    let api_key = match key_for(llm, prefs, model.provider)? {
        Some(key) => key,
        None => match model.provider {
            ProviderId::Ollama => "ollama".to_string(),
            ProviderId::LmStudio => "lm-studio".to_string(),
            _ => String::new(),
        },
    };
    Ok(LLMMode::External {
        provider: api_provider_for(prefs, model.provider)?,
        api_key,
        model: model.model.clone(),
    })
}

/// Use `model` for the next answers (the agent sessions pick it up when they
/// next start; a running answer is never interrupted).
async fn apply(llm: &LLMState, prefs: &ModelPrefs, model: &ModelRef) -> PickerResult<()> {
    let mode = mode_for(llm, prefs, model)?;
    activate_mode(llm, mode)
        .await
        .map(|_| ())
        .map_err(PickerError::failed)
}

/// Where the OpenRouter list in the view came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CatalogStatus {
    /// Fetched within the TTL.
    Fresh,
    /// An older copy: the refresh failed (offline) or was not allowed.
    Cached,
    /// No copy at all: prices are unknown.
    Unavailable,
    /// Local-only mode: the list is not fetched (nothing leaves this computer).
    LocalOnly,
}

/// Everything the picker shows.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PickerView {
    pub active: Option<ActiveModel>,
    pub environment: Option<ModelRef>,
    pub models: Vec<CatalogModel>,
    pub catalog_status: CatalogStatus,
    pub catalog_fetched_at_ms: Option<u64>,
    /// Why the list could not be refreshed, when it could not.
    pub catalog_error: Option<String>,
    /// Ollama answered on this computer.
    pub ollama_running: bool,
    pub keyed: Vec<ProviderId>,
    /// Providers that can answer now (keys, signed-in subscriptions, LM Studio running).
    pub connected: Vec<ProviderId>,
    pub local_only: bool,
    /// `SHODH_ALLOW_STEALTH_MODELS=1` is set.
    pub env_allows_stealth: bool,
    pub prefs: ModelPrefs,
    /// The four picks, resolved from the connected providers.
    pub picks: Vec<PickOption>,
    pub subscriptions: Vec<SubscriptionStatus>,
    pub keys: Vec<KeyStatus>,
    pub lmstudio: LocalServer,
    pub ollama: LocalServer,
    /// Why Ollama's models cannot be chosen.
    pub ollama_note: &'static str,
    /// The fallback order of providers (saved order first, then the default).
    pub provider_order: Vec<ProviderId>,
}

/// One of the four picks, resolved.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PickOption {
    pub pick: Pick,
    pub label: &'static str,
    /// The model that answers for this pick, `None` when no connected
    /// provider offers it.
    pub model: Option<ModelRef>,
    pub name: Option<String>,
    /// The models tried after it, in order.
    pub fallbacks: Vec<ModelRef>,
}

/// The pick chains for `catalog` and the connection state.
pub(crate) fn pick_context<'a>(
    connected: &'a [ProviderId],
    order: &'a [ProviderId],
    catalog: &'a [CatalogModel],
    local_only: bool,
) -> PickContext<'a> {
    PickContext {
        table: table(),
        connected,
        order,
        catalog,
        local_only,
    }
}

fn pick_options(ctx: &PickContext<'_>) -> Vec<PickOption> {
    Pick::ALL
        .into_iter()
        .map(|pick| {
            let mut chain = resolve_chain(pick, ctx);
            let model = (!chain.is_empty()).then(|| chain.remove(0));
            PickOption {
                pick,
                label: pick.label(),
                name: model
                    .as_ref()
                    .map(|m| model_name(m, ctx.catalog, ctx.table)),
                model,
                fallbacks: chain,
            }
        })
        .collect()
}

async fn openrouter_list(
    picker: &ModelPickerState,
    audit: &AuditState,
    local_only: bool,
    force: bool,
) -> (Option<CachedCatalog>, CatalogStatus, Option<String>) {
    let cache = picker.cache(audit);
    let cached = cache.as_ref().and_then(|c| match c.get(OPENROUTER_SOURCE) {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!("Cached model list unreadable: {e}");
            None
        }
    });
    if local_only {
        return (cached, CatalogStatus::LocalOnly, None);
    }
    let now = now_ms();
    if !force {
        if let Some(c) = cached.as_ref().filter(|c| c.is_fresh(now, CATALOG_TTL)) {
            return (Some(c.clone()), CatalogStatus::Fresh, None);
        }
    }
    let _refreshing = picker.refresh.lock().await;
    // Another request may have refreshed the list while this one waited.
    if !force {
        let latest = cache
            .as_ref()
            .and_then(|c| c.get(OPENROUTER_SOURCE).ok().flatten())
            .filter(|c| c.is_fresh(now_ms(), CATALOG_TTL));
        if let Some(latest) = latest {
            return (Some(latest), CatalogStatus::Fresh, None);
        }
    }
    match fetch_openrouter().await {
        Ok(models) => {
            let fetched = CachedCatalog {
                models,
                fetched_at_ms: now,
            };
            if let Some(cache) = &cache {
                if let Err(e) = cache.put(OPENROUTER_SOURCE, &fetched.models, now) {
                    tracing::warn!("Model list not cached: {e}");
                }
            }
            (Some(fetched), CatalogStatus::Fresh, None)
        }
        Err(e) => {
            let status = if cached.is_some() {
                CatalogStatus::Cached
            } else {
                CatalogStatus::Unavailable
            };
            (cached, status, Some(e.to_string()))
        }
    }
}

async fn build_view(
    app: &AppHandle,
    picker: &ModelPickerState,
    llm: &LLMState,
    audit: &AuditState,
    force_refresh: bool,
) -> PickerResult<PickerView> {
    let settings = SettingsStore::in_dir(&data_dir(app)?)
        .load()
        .map_err(|e| PickerError::failed(e.to_string()))?;
    let prefs = settings.models.clone().sanitized();
    let local_only = settings.policy.local_only;
    let keyed = keyed_providers(llm);
    let connect = app.state::<ConnectState>();

    let host = ollama_host();
    let (openrouter, (), ()) = tokio::join!(
        openrouter_list(picker, audit, local_only, force_refresh),
        refresh_local(app, &connect, &host),
        refresh_subscriptions(app, &connect, force_refresh),
    );
    let (list, catalog_status, catalog_error) = openrouter;
    let lmstudio = connect.lmstudio();
    let ollama = connect.ollama();
    let connected = connected_providers(llm, &connect, &prefs);
    let models = build_catalog(&CatalogInputs {
        openrouter: list.as_ref().map(|c| c.models.as_slice()),
        connected: &connected,
        lmstudio: &lmstudio.models,
        built_in: &built_in_models(),
        endpoints: &prefs.endpoints,
        local_only,
    });
    let order = provider_order(&prefs.provider_order, &table().order);
    let picks = pick_options(&pick_context(&connected, &order, &models, local_only));

    Ok(PickerView {
        active: picker.active(llm),
        environment: picker.environment(),
        models,
        catalog_status,
        catalog_fetched_at_ms: list.map(|c| c.fetched_at_ms),
        catalog_error,
        ollama_running: ollama.running,
        keyed,
        connected,
        local_only,
        env_allows_stealth: stealth_allowed_by_env(),
        prefs,
        picks,
        subscriptions: connect.subscription_statuses(),
        keys: key_statuses(llm),
        lmstudio,
        ollama,
        ollama_note: OLLAMA_NOTE,
        provider_order: order,
    })
}

/// The picker's contents. `refresh` fetches the model list even when the
/// cached copy is still fresh.
#[tauri::command]
pub async fn model_picker_view(
    app: AppHandle,
    refresh: Option<bool>,
    picker: State<'_, ModelPickerState>,
    llm: State<'_, LLMState>,
    audit: State<'_, AuditState>,
) -> PickerResult<PickerView> {
    build_view(&app, &picker, &llm, &audit, refresh.unwrap_or(false)).await
}

/// A model chosen in the picker.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SelectRequest {
    pub model: ModelRef,
    /// The person confirmed the stealth-model warning for this model.
    #[serde(default)]
    pub confirm_stealth: bool,
    /// The person chose to override the environment's model for this session.
    #[serde(default)]
    pub session_override: bool,
}

/// Use `request.model` from the next answer. Saves it as the choice, or (when
/// the environment sets the model) overrides that for this session.
#[tauri::command]
pub async fn model_select(
    app: AppHandle,
    request: SelectRequest,
    picker: State<'_, ModelPickerState>,
    llm: State<'_, LLMState>,
    audit: State<'_, AuditState>,
) -> PickerResult<PickerView> {
    select_model(
        &app,
        &picker,
        &llm,
        &audit,
        request.model,
        None,
        request.confirm_stealth,
        request.session_override,
    )
    .await?;
    build_view(&app, &picker, &llm, &audit, false).await
}

/// Choose a built-in model that has just started. Over a model the environment
/// sets, it is this session's choice: the person asked for it by name.
pub(crate) async fn select_built_in(
    app: &AppHandle,
    picker: &ModelPickerState,
    llm: &LLMState,
    audit: &AuditState,
    model: ModelRef,
) -> PickerResult<ModelRef> {
    select_model(app, picker, llm, audit, model, None, false, true).await
}

/// Check, apply and save a selection. `pick`: the pick it came from
/// (`None`: chosen by id).
#[allow(clippy::too_many_arguments)]
async fn select_model(
    app: &AppHandle,
    picker: &ModelPickerState,
    llm: &LLMState,
    audit: &AuditState,
    requested: ModelRef,
    pick: Option<Pick>,
    confirm_stealth: bool,
    session_override: bool,
) -> PickerResult<ModelRef> {
    let store = SettingsStore::in_dir(&data_dir(app)?);
    let settings = store
        .load()
        .map_err(|e| PickerError::failed(e.to_string()))?;
    let prefs = settings.models.clone().sanitized();
    let connected = connected_providers(llm, &app.state::<ConnectState>(), &prefs);
    let environment = picker.environment();
    let (model, selection) = check_selection(
        requested,
        &SelectionContext {
            prefs: &prefs,
            connected: &connected,
            local_only: settings.policy.local_only,
            env_allows_stealth: stealth_allowed_by_env(),
            environment: environment.as_ref(),
        },
        confirm_stealth,
        session_override,
    )?;
    let from = configured_model(llm);

    apply(llm, &prefs, &model).await?;

    let reason = match selection {
        Selection::Saved => ChangeReason::UserChoice,
        Selection::SessionOverride => {
            // Re-selecting the environment's model ends the override.
            let override_model = (environment.as_ref() != Some(&model)).then(|| model.clone());
            picker.set_session_override(override_model);
            ChangeReason::SessionOverride
        }
    };
    let confirmed_stealth = confirm_stealth && model.is_stealth();
    let (saved, _) = store
        .update(|s| {
            let mut prefs = std::mem::take(&mut s.models).sanitized();
            if selection == Selection::Saved {
                prefs.chosen = Some(model.clone());
                // A pick falls back down its own list without asking
                // (`model_fallback_offer`); a model chosen by id keeps the
                // "ask first" default.
                prefs.pick = pick;
            }
            if confirmed_stealth {
                prefs.accept_stealth(&model);
            }
            prefs.remember(&model);
            s.models = prefs;
            Ok(())
        })
        .map_err(|e| PickerError::failed(e.to_string()))?;
    broadcast(app, &saved);
    if from.as_ref() != Some(&model) {
        audit.record(AuditRecord::new(
            AuditEventType::ModelChange,
            model_change_payload(from.as_ref(), &model, reason, None),
        ));
    }
    Ok(model)
}

/// Use one of the four picks: its first model answers from the next answer
/// and the rest of its list is the automatic fallback.
#[tauri::command]
pub async fn model_use_pick(
    app: AppHandle,
    pick: Pick,
    session_override: Option<bool>,
    picker: State<'_, ModelPickerState>,
    llm: State<'_, LLMState>,
    audit: State<'_, AuditState>,
) -> PickerResult<PickerView> {
    let view = build_view(&app, &picker, &llm, &audit, false).await?;
    let model = view
        .picks
        .iter()
        .find(|p| p.pick == pick)
        .and_then(|p| p.model.clone())
        .ok_or_else(|| PickerError {
            code: "not_connected",
            message: format!(
                "No connected provider offers {}. Connect one above.",
                pick.label()
            ),
        })?;
    select_model(
        &app,
        &picker,
        &llm,
        &audit,
        model,
        Some(pick),
        false,
        session_override.unwrap_or(false),
    )
    .await?;
    build_view(&app, &picker, &llm, &audit, false).await
}

/// The fallback order of providers (Advanced).
#[tauri::command]
pub async fn model_set_provider_order(
    app: AppHandle,
    order: Vec<ProviderId>,
) -> PickerResult<ModelPrefs> {
    let (saved, _) = SettingsStore::in_dir(&data_dir(&app)?)
        .update(|s| {
            let mut prefs = std::mem::take(&mut s.models).sanitized();
            prefs.provider_order = order.clone();
            s.models = prefs.sanitized();
            Ok(())
        })
        .map_err(|e| PickerError::failed(e.to_string()))?;
    broadcast(&app, &saved);
    Ok(saved.models)
}

/// A provider's base URL (Advanced); empty or `None` clears it.
#[tauri::command]
pub async fn model_set_base_url(
    app: AppHandle,
    provider: ProviderId,
    url: Option<String>,
) -> PickerResult<ModelPrefs> {
    let store = SettingsStore::in_dir(&data_dir(&app)?);
    let mut prefs = store
        .load()
        .map_err(|e| PickerError::failed(e.to_string()))?
        .models
        .sanitized();
    prefs
        .set_base_url(provider, url.as_deref())
        .map_err(|e| PickerError {
            code: "invalid",
            message: e.to_string(),
        })?;
    let (saved, _) = store
        .update(|s| {
            s.models = prefs.clone();
            Ok(())
        })
        .map_err(|e| PickerError::failed(e.to_string()))?;
    broadcast(&app, &saved);
    Ok(saved.models)
}

/// Inbox id of the notice that a saved OpenAI or OpenRouter base URL was never used.
const RETIRED_BASE_URL_NOTICE: &str = "model:base-url-retired";

/// The Inbox notice for base URLs the runtime never used (see
/// [`shodh_rag::harness::model_choice::RETIRED_BASE_URL_PROVIDERS`]): which ones,
/// where the requests went instead, and where a gateway is connected now.
fn retired_base_url_notice(retired: &[BaseUrl]) -> NewInboxItem {
    let names: Vec<&str> = retired.iter().map(|b| b.provider.label()).collect();
    let (title, own) = match names.as_slice() {
        [one] => (
            format!("Your {one} base URL was never used"),
            format!("{one}'s own address"),
        ),
        _ => (
            format!("Your {} base URLs were never used", names.join(" and ")),
            "each provider's own address".to_string(),
        ),
    };
    let urls: Vec<&str> = retired.iter().map(|b| b.url.as_str()).collect();
    NewInboxItem {
        id: RETIRED_BASE_URL_NOTICE.to_string(),
        kind: InboxKind::Model,
        status: InboxStatus::NeedsYou,
        title,
        detail: Some(format!(
            "Answers went to {own}, not {}. The setting is removed. Connect a gateway with \"Your own API\" in Settings → Model.",
            urls.join(" or ")
        )),
        link: Some(InboxLink::new(
            "settings",
            Some(json!({ "kind": "settings", "section": "models" })),
        )),
        data: json!({
            "providers": retired.iter().map(|b| b.provider.as_str()).collect::<Vec<_>>(),
        }),
    }
}

/// At launch: an OpenAI or OpenRouter base URL saved by an earlier version never
/// reached the runtime. Say so once in the Inbox, then remove it from the settings
/// (the notice first: an interrupted launch posts the same item again, by id, instead
/// of losing it).
pub fn retire_base_urls_on_launch(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let store = match data_dir(&app) {
            Ok(dir) => SettingsStore::in_dir(&dir),
            Err(e) => {
                tracing::warn!(target: "shodh::models", "retired base URLs not checked: {e}");
                return;
            }
        };
        let retired = match store.load() {
            Ok(settings) => settings.models.sanitized().retired_base_urls(),
            Err(e) => {
                tracing::warn!(target: "shodh::models", "retired base URLs not checked: {e}");
                return;
            }
        };
        if retired.is_empty() {
            return;
        }
        crate::inbox_commands::post(&app, retired_base_url_notice(&retired)).await;
        match store.update(|s| {
            let mut prefs = std::mem::take(&mut s.models).sanitized();
            let taken = prefs.take_retired_base_urls();
            s.models = prefs;
            Ok(taken)
        }) {
            Ok((saved, taken)) => {
                broadcast(&app, &saved);
                let providers: Vec<&str> = taken.iter().map(|b| b.provider.as_str()).collect();
                app.state::<AuditState>().record(AuditRecord::new(
                    AuditEventType::SettingsChange,
                    json!({ "action": "base_url_retired", "providers": providers }),
                ));
            }
            Err(e) => {
                tracing::warn!(target: "shodh::models", "retired base URLs not removed: {e}")
            }
        }
    });
}

/// Inbox id of the notice that sign-ins Shodh no longer offers were removed.
const RETIRED_SIGN_IN_NOTICE: &str = "model:sign-in-retired";

/// "Claude Opus 5.5 · Claude (Pro/Max)": a model and where it answers from.
fn model_and_provider(model: &ModelRef) -> String {
    format!(
        "{} · {}",
        model_name(model, &[], table()),
        model.provider.label()
    )
}

/// The Inbox notice for the removed sign-ins (`removed`): which ones, where answers
/// go now when the chosen model was on one of them (or that none is chosen), that
/// automations use the chat's model when theirs was, and that the saved sign-ins
/// were deleted (`accounts_deleted`).
fn retired_sign_in_notice(
    retired: &RetiredSignIns,
    removed: &[&RetiredSignIn],
    accounts_deleted: bool,
) -> NewInboxItem {
    let names: Vec<&str> = removed.iter().map(|r| r.label).collect();
    let title = match names.as_slice() {
        [one] => format!("{one} sign-in removed"),
        _ => format!("{} sign-ins removed", names.join(" and ")),
    };
    let moved_to = retired.moved_to.as_ref().and_then(NamedModel::model_ref);
    let mut detail: Vec<String> = Vec::new();
    if retired.moved {
        detail.push(match &moved_to {
            Some(model) => format!("Now answering with {}.", model_and_provider(model)),
            None => "No model chosen. Choose one in Settings → Model.".to_string(),
        });
    }
    if retired.automations.is_some() {
        detail.push("Automations use the chat's model.".to_string());
    }
    if accounts_deleted {
        detail.push(
            if removed.len() == 1 {
                "Its saved sign-in is deleted."
            } else {
                "Their saved sign-ins are deleted."
            }
            .to_string(),
        );
    }
    NewInboxItem {
        id: RETIRED_SIGN_IN_NOTICE.to_string(),
        kind: InboxKind::Model,
        status: InboxStatus::NeedsYou,
        title,
        detail: (!detail.is_empty()).then(|| detail.join(" ")),
        link: Some(InboxLink::new(
            "settings",
            Some(json!({ "kind": "settings", "section": "models" })),
        )),
        data: json!({
            "providers": removed.iter().map(|r| r.id).collect::<Vec<_>>(),
            "movedTo": moved_to.as_ref().map(|m| json!({ "provider": m.provider.as_str(), "model": m.model })),
        }),
    }
}

/// At startup, before the saved choice is applied: a chosen model on a removed
/// sign-in moves to the person's own next choice ([`retired_sign_ins::replacement`]:
/// their backup model, else their pick's next model that is not billed per token,
/// else none), resolved from the providers connected now. Once: the settings record
/// that it moved, and the launch step ([`retire_sign_ins_on_launch`]) says so.
async fn move_off_retired_sign_in(app: &AppHandle, store: &SettingsStore) {
    let settings = match store.load() {
        Ok(settings) => settings,
        Err(e) => {
            tracing::warn!(target: "shodh::models", "removed sign-ins not checked: {e}");
            return;
        }
    };
    if !settings.retired_sign_ins.chosen_to_move() {
        return;
    }
    let prefs = settings.models.clone().sanitized();
    let local_only = settings.policy.local_only;
    let llm = app.state::<LLMState>();
    let connect = app.state::<ConnectState>();
    let host = ollama_host();
    tokio::join!(
        refresh_subscriptions(app, &connect, false),
        refresh_local(app, &connect, &host),
    );
    let connected = connected_providers(&llm, &connect, &prefs);
    let lmstudio = connect.lmstudio();
    let catalog = build_catalog(&CatalogInputs {
        openrouter: None,
        connected: &connected,
        lmstudio: &lmstudio.models,
        built_in: &built_in_models(),
        endpoints: &prefs.endpoints,
        local_only,
    });
    let order = provider_order(&prefs.provider_order, &table().order);
    let chain = prefs
        .pick
        .map(|pick| {
            resolve_chain(
                pick,
                &pick_context(&connected, &order, &catalog, local_only),
            )
        })
        .unwrap_or_default();
    let next = retired_sign_ins::replacement(&prefs, &connected, &chain, local_only);
    let saved = store.update(|s| {
        // A model chosen since (none can be before startup) is never replaced.
        if s.models.chosen.is_none() {
            s.models.chosen = next.clone();
            if next.is_some() && s.models.fallback == next {
                s.models.fallback = None;
            }
        }
        s.retired_sign_ins.moved = true;
        s.retired_sign_ins.moved_to = s.models.chosen.as_ref().map(NamedModel::of);
        Ok(())
    });
    match saved {
        Ok((saved, ())) => {
            broadcast(app, &saved);
            match &saved.models.chosen {
                Some(model) => tracing::info!(
                    target: "shodh::models",
                    "chosen model moved off a removed sign-in to {}",
                    model.describe()
                ),
                None => tracing::info!(
                    target: "shodh::models",
                    "chosen model was on a removed sign-in; no model of the person's own can answer, none is chosen"
                ),
            }
        }
        Err(e) => {
            tracing::warn!(target: "shodh::models", "chosen model not moved off a removed sign-in: {e}")
        }
    }
}

/// Deletes the accounts stored for the removed sign-ins in Shodh's own accounts
/// directory (never the person's own omp or pi folders). Returns the runtime
/// providers that had accounts.
fn forget_retired_accounts(dir: &std::path::Path) -> Result<Vec<&'static str>, rusqlite::Error> {
    let db = omp_auth::accounts_db(&OmpLayout::new(dir));
    let stored = omp_auth::providers_with_accounts(&db, &omp_auth::RETIRED_OMP_PROVIDERS)?;
    if !stored.is_empty() {
        omp_auth::forget_accounts(&db, &stored)?;
    }
    Ok(stored)
}

/// At launch, once the model settings are loaded (`loaded`, after
/// [`apply_startup_choice`] moved a chosen model off a removed sign-in): the
/// sign-ins removed in 0.0.12 (GitHub Copilot, Google Gemini) that the settings
/// named, or that have accounts stored, are told in one Inbox notice; their stored
/// accounts are deleted; the change is audited; and the settings record is marked
/// done, so later launches do nothing. A failed deletion leaves the record as it
/// is, to be tried again at the next launch (the notice is replaced, by its id).
pub fn retire_sign_ins_on_launch(app: &AppHandle, loaded: tokio::sync::watch::Receiver<bool>) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        crate::table_commands::models_loaded(loaded).await;
        let dir = match data_dir(&app) {
            Ok(dir) => dir,
            Err(e) => {
                tracing::warn!(target: "shodh::models", "removed sign-ins not checked: {e}");
                return;
            }
        };
        let store = SettingsStore::in_dir(&dir);
        let retired = match store.load() {
            Ok(settings) => settings.retired_sign_ins,
            Err(e) => {
                tracing::warn!(target: "shodh::models", "removed sign-ins not checked: {e}");
                return;
            }
        };
        if !retired.due() {
            return;
        }
        let accounts_dir = dir.clone();
        let (stored, deleted) = match tauri::async_runtime::spawn_blocking(move || {
            forget_retired_accounts(&accounts_dir)
        })
        .await
        {
            Ok(Ok(stored)) => (stored, true),
            Ok(Err(e)) => {
                tracing::warn!(target: "shodh::models", "removed sign-ins' accounts not deleted: {e}");
                (Vec::new(), false)
            }
            Err(e) => {
                tracing::warn!(target: "shodh::models", "removed sign-ins' accounts not deleted: {e}");
                (Vec::new(), false)
            }
        };
        let removed: Vec<&RetiredSignIn> = RETIRED
            .iter()
            .filter(|r| {
                retired.providers.iter().any(|p| p == r.id) || stored.contains(&r.omp_provider)
            })
            .collect();
        if !removed.is_empty() {
            crate::inbox_commands::post(
                &app,
                retired_sign_in_notice(&retired, &removed, deleted && !stored.is_empty()),
            )
            .await;
        }
        if !deleted {
            return;
        }
        match store.update(|s| {
            s.retired_sign_ins.finished();
            Ok(())
        }) {
            Ok((saved, ())) => {
                broadcast(&app, &saved);
                if !removed.is_empty() {
                    app.state::<AuditState>().record(AuditRecord::new(
                        AuditEventType::SettingsChange,
                        retired_sign_in_audit(&retired, &removed, stored.len()),
                    ));
                }
            }
            Err(e) => {
                tracing::warn!(target: "shodh::models", "removed sign-ins not marked done: {e}")
            }
        }
    });
}

/// The `sign_in_retired` audit payload: the removed sign-ins, the chosen model that
/// was on one (provider and model ids only) and where it moved, and how many stored
/// accounts were deleted. Never an account's identity or token.
fn retired_sign_in_audit(
    retired: &RetiredSignIns,
    removed: &[&RetiredSignIn],
    accounts_deleted: usize,
) -> serde_json::Value {
    let named = |m: &NamedModel| json!({ "provider": m.provider, "model": m.model });
    json!({
        "action": "sign_in_retired",
        "providers": removed.iter().map(|r| r.id).collect::<Vec<_>>(),
        "moved": retired.moved,
        "from": retired.chosen.as_ref().map(named),
        "to": retired.moved_to.as_ref().map(named),
        "automations": retired.automations.is_some(),
        "accountsDeleted": accounts_deleted,
    })
}

/// Star or unstar a model.
#[tauri::command]
pub async fn model_set_favourite(
    app: AppHandle,
    model: ModelRef,
    favourite: bool,
) -> PickerResult<ModelPrefs> {
    let model = model.validated().map_err(|e| PickerError {
        code: "invalid",
        message: e.to_string(),
    })?;
    let (saved, _) = SettingsStore::in_dir(&data_dir(&app)?)
        .update(|s| {
            let mut prefs = std::mem::take(&mut s.models).sanitized();
            prefs.set_favourite(&model, favourite);
            s.models = prefs;
            Ok(())
        })
        .map_err(|e| PickerError::failed(e.to_string()))?;
    broadcast(&app, &saved);
    Ok(saved.models)
}

/// The fallback model (`None`: the app picks one) and whether to use it
/// without asking.
#[tauri::command]
pub async fn model_set_fallback(
    app: AppHandle,
    fallback: Option<ModelRef>,
    always_fall_back: bool,
) -> PickerResult<ModelPrefs> {
    let fallback = fallback
        .map(|m| m.validated())
        .transpose()
        .map_err(|e| PickerError {
            code: "invalid",
            message: e.to_string(),
        })?;
    let (saved, _) = SettingsStore::in_dir(&data_dir(&app)?)
        .update(|s| {
            let mut prefs = std::mem::take(&mut s.models).sanitized();
            prefs.fallback = fallback.clone();
            prefs.always_fall_back = always_fall_back;
            s.models = prefs;
            Ok(())
        })
        .map_err(|e| PickerError::failed(e.to_string()))?;
    broadcast(&app, &saved);
    Ok(saved.models)
}

/// "Allow paid backups": whether a free model may fall back to a model billed per token
/// (a paid OpenRouter model, an API key). Off by default.
#[tauri::command]
pub async fn model_set_allow_paid(app: AppHandle, allow: bool) -> PickerResult<ModelPrefs> {
    let (saved, _) = SettingsStore::in_dir(&data_dir(&app)?)
        .update(|s| {
            let mut prefs = std::mem::take(&mut s.models).sanitized();
            prefs.allow_paid_backups = allow;
            s.models = prefs;
            Ok(())
        })
        .map_err(|e| PickerError::failed(e.to_string()))?;
    broadcast(&app, &saved);
    Ok(saved.models)
}

/// The model offered instead of `failed`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FallbackOffer {
    pub model: ModelRef,
    /// Display name (the catalog's, else the id).
    pub name: String,
    /// The failed model's display name.
    pub failed_name: String,
    /// Retry without asking: "always fall back" is on, or the model is the next of the
    /// user's pick (a pick falls back down its own list).
    pub automatic: bool,
}

/// The fallback for an answer that failed with `failed` (the model it ran with), from
/// the one resolver every model call uses (`crate::model_fallback`): the user's chosen
/// fallback, then their pick's list, then automatic candidates, skipping models that
/// failed moments ago, models the answer already `tried`, and models that cannot help
/// with this `failure` (a rate-limited account's other free models, a smaller context).
/// `None` when no other model is usable, or the failure is one no model fixes (a bad
/// key, a refusal). Uses the cached model list only (never waits for the network).
#[tauri::command]
pub async fn model_fallback_offer(
    app: AppHandle,
    failed: ModelRef,
    failure: Option<shodh_rag::harness::ProviderErrorKind>,
    detail: Option<String>,
    tried: Option<Vec<ModelRef>>,
    llm: State<'_, LLMState>,
) -> PickerResult<Option<FallbackOffer>> {
    let failed = run_model(failed, configured_model(&llm).as_ref());
    let source = crate::model_fallback::PlanSource::read(&app).map_err(PickerError::failed)?;
    let mut tried: Vec<ModelRef> = tried
        .unwrap_or_default()
        .into_iter()
        .map(|m| run_model(m, configured_model(&llm).as_ref()))
        .collect();
    tried.push(failed.clone());
    let detail = detail.map(|d| truncate_detail(&d));
    let offer = crate::model_fallback::plan_offer(
        &app,
        &source,
        &failed,
        failure,
        detail.as_deref(),
        &tried,
    );
    let always = source.prefs().always_fall_back;
    let failed_name = source.name_of(&failed);
    Ok(offer.map(|candidate| FallbackOffer {
        // A pick falls back down its own list without asking; anything else waits for
        // a click unless "always fall back" is on.
        automatic: always
            || candidate.origin == shodh_rag::harness::model_fallback::Origin::PickChain,
        model: candidate.model,
        name: candidate.name,
        failed_name,
    }))
}

/// The provider's message as far as the fallback reads it (its first 2000 characters).
fn truncate_detail(detail: &str) -> String {
    detail.chars().take(2_000).collect()
}

/// The picker entry of a run's model. A run names its runtime provider
/// (`anthropic/…`), which a Claude Pro/Max sign-in shares with the Anthropic
/// API key: when the active model is the subscription's, it is that one.
pub(crate) fn run_model(failed: ModelRef, active: Option<&ModelRef>) -> ModelRef {
    match active {
        Some(active)
            if active.model == failed.model
                && active.provider != failed.provider
                && active.provider.api_provider_omp_id()
                    == failed.provider.api_provider_omp_id() =>
        {
            active.clone()
        }
        _ => failed,
    }
}

/// One answer run with another model than the active one (a fallback).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelOverride {
    pub model: ModelRef,
    /// Retried by the "always fall back" setting rather than a click.
    #[serde(default)]
    pub automatic: bool,
    /// The classified failure of the model it replaces (`rate_limited`, …).
    #[serde(default)]
    pub failure: Option<String>,
}

/// The LLM mode for a one-answer override, checked like a selection (key,
/// Local-only mode, stealth consent), with its `model_change` record (the
/// caller records it once the answer's session is ready).
pub(crate) fn override_mode(
    app: &AppHandle,
    llm: &LLMState,
    request: &ModelOverride,
) -> PickerResult<(LLMMode, AuditRecord)> {
    let settings = SettingsStore::in_dir(&data_dir(app)?)
        .load()
        .map_err(|e| PickerError::failed(e.to_string()))?;
    let prefs = settings.models.sanitized();
    let connected = connected_providers(llm, &app.state::<ConnectState>(), &prefs);
    let (model, _) = check_selection(
        request.model.clone(),
        &SelectionContext {
            prefs: &prefs,
            connected: &connected,
            local_only: settings.policy.local_only,
            env_allows_stealth: stealth_allowed_by_env(),
            environment: None,
        },
        false,
        false,
    )?;
    let mode = mode_for(llm, &prefs, &model)?;
    let from = configured_model(llm);
    let reason = if request.automatic {
        ChangeReason::FallbackAutomatic
    } else {
        ChangeReason::FallbackOnce
    };
    let failure = request
        .failure
        .as_deref()
        .filter(|f| f.len() <= 32 && f.chars().all(|c| c.is_ascii_lowercase() || c == '_'));
    let record = AuditRecord::new(
        AuditEventType::ModelChange,
        model_change_payload(from.as_ref(), &model, reason, failure),
    );
    Ok((mode, record))
}

/// At startup, after the environment was applied (`environment` is the model
/// it set): apply the saved choice unless the environment takes precedence.
pub async fn apply_startup_choice(app: &AppHandle, environment: Option<ModelRef>) {
    let picker = app.state::<ModelPickerState>();
    picker.set_environment(environment.clone());
    let Ok(dir) = data_dir(app) else {
        return;
    };
    let store = SettingsStore::in_dir(&dir);
    // Once: a chosen model on a sign-in removed in 0.0.12 moves before it is applied.
    move_off_retired_sign_in(app, &store).await;
    let prefs = match store.load() {
        Ok(settings) => settings.models.sanitized(),
        Err(e) => {
            tracing::warn!("Saved model choice not read: {e}");
            return;
        }
    };
    let chosen = prefs.chosen.clone();
    let Some(ActiveModel {
        model,
        source: ModelSource::Settings,
    }) = resolve_active(None, environment.as_ref(), chosen.as_ref())
    else {
        // The environment's model (already applied), or none at all.
        return;
    };
    let llm = app.state::<LLMState>();
    match apply(&llm, &prefs, &model).await {
        Ok(()) => tracing::info!("Model from settings: {}", model.describe()),
        Err(e) => tracing::warn!(
            "Saved model {} not applied: {}",
            model.describe(),
            e.message
        ),
    }
}

/// The picker entry for an `ApiProvider` and model id (the environment's
/// model). Not validated: an environment model with an unusable id must still
/// take precedence over the saved choice (the agent then reports the bad id).
pub fn model_ref_for(provider: &ApiProvider, model: &str) -> Option<ModelRef> {
    ProviderId::from_api(provider).map(|p| ModelRef::new(p, model.trim()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(provider: &str, model: &str) -> NamedModel {
        NamedModel {
            provider: provider.into(),
            model: model.into(),
        }
    }

    #[test]
    fn the_retired_sign_in_notice_says_what_was_removed_and_what_answers_now() {
        let copilot = retired_sign_ins::by_id("copilot-sub").unwrap();
        let gemini = retired_sign_ins::by_id("gemini-sub").unwrap();
        let moved = RetiredSignIns {
            providers: vec!["copilot-sub".into(), "gemini-sub".into()],
            chosen: Some(named("copilot-sub", "gpt-5.5")),
            moved: true,
            moved_to: Some(named("claude-sub", "claude-opus-5-5")),
            ..RetiredSignIns::default()
        };
        let both = retired_sign_in_notice(&moved, &[copilot, gemini], true);
        assert_eq!(both.id, RETIRED_SIGN_IN_NOTICE);
        assert_eq!(both.kind, InboxKind::Model);
        assert_eq!(both.status, InboxStatus::NeedsYou);
        assert_eq!(
            both.title,
            "GitHub Copilot and Google Gemini sign-ins removed"
        );
        assert_eq!(
            both.detail.as_deref(),
            Some("Now answering with Claude Opus 5.5 · Claude (Pro/Max). Their saved sign-ins are deleted.")
        );
        assert_eq!(both.link.unwrap().view, "settings");
        assert_eq!(both.data["providers"], json!(["copilot-sub", "gemini-sub"]));
        assert_eq!(
            both.data["movedTo"],
            json!({ "provider": "claude-sub", "model": "claude-opus-5-5" })
        );

        // Nothing of the person's own could answer: none is chosen, and it says so.
        let none = RetiredSignIns {
            providers: vec!["copilot-sub".into()],
            chosen: Some(named("copilot-sub", "gpt-5.5")),
            moved: true,
            automations: Some(named("copilot-sub", "gpt-5-mini")),
            ..RetiredSignIns::default()
        };
        let one = retired_sign_in_notice(&none, &[copilot], false);
        assert_eq!(one.title, "GitHub Copilot sign-in removed");
        assert_eq!(
            one.detail.as_deref(),
            Some("No model chosen. Choose one in Settings → Model. Automations use the chat's model.")
        );
        assert_eq!(one.data["movedTo"], serde_json::Value::Null);

        // Signed in, but answering with another model: only the deleted sign-in is said.
        let stored_only = retired_sign_in_notice(&RetiredSignIns::default(), &[gemini], true);
        assert_eq!(stored_only.title, "Google Gemini sign-in removed");
        assert_eq!(
            stored_only.detail.as_deref(),
            Some("Its saved sign-in is deleted.")
        );
    }

    #[test]
    fn the_retired_sign_in_audit_has_ids_only() {
        let copilot = retired_sign_ins::by_id("copilot-sub").unwrap();
        let retired = RetiredSignIns {
            providers: vec!["copilot-sub".into()],
            chosen: Some(named("copilot-sub", "gpt-5.5")),
            moved: true,
            moved_to: None,
            ..RetiredSignIns::default()
        };
        let payload = retired_sign_in_audit(&retired, &[copilot], 1);
        assert_eq!(
            payload,
            json!({
                "action": "sign_in_retired",
                "providers": ["copilot-sub"],
                "moved": true,
                "from": { "provider": "copilot-sub", "model": "gpt-5.5" },
                "to": null,
                "automations": false,
                "accountsDeleted": 1,
            })
        );
    }

    #[test]
    fn the_retired_base_url_notice_says_where_answers_went() {
        let openai = BaseUrl {
            provider: ProviderId::OpenAI,
            url: "https://gw.example.com/v1".into(),
        };
        let one = retired_base_url_notice(std::slice::from_ref(&openai));
        assert_eq!(one.id, RETIRED_BASE_URL_NOTICE);
        assert_eq!(one.kind, InboxKind::Model);
        assert_eq!(one.status, InboxStatus::NeedsYou);
        assert_eq!(one.title, "Your OpenAI base URL was never used");
        let detail = one.detail.unwrap();
        assert!(detail.contains("OpenAI's own address"), "{detail}");
        assert!(detail.contains("https://gw.example.com/v1"), "{detail}");
        assert!(detail.contains("Your own API"), "{detail}");
        assert_eq!(one.link.unwrap().view, "settings");
        assert_eq!(one.data["providers"], json!(["openai"]));

        let both = retired_base_url_notice(&[
            openai,
            BaseUrl {
                provider: ProviderId::OpenRouter,
                url: "https://or.example.com/api/v1".into(),
            },
        ]);
        assert_eq!(
            both.title,
            "Your OpenAI and OpenRouter base URLs were never used"
        );
        assert!(both
            .detail
            .unwrap()
            .contains("not https://gw.example.com/v1 or https://or.example.com/api/v1"));
        assert_eq!(both.data["providers"], json!(["openai", "openrouter"]));
    }
    use shodh_rag::harness::model_choice::SelectionError;
    use shodh_rag::llm::LLMConfig;
    use tokio::sync::RwLock as AsyncRwLock;

    fn llm_with(mode: LLMMode) -> LLMState {
        let config = LLMConfig {
            mode,
            ..LLMConfig::default()
        };
        LLMState {
            manager: Arc::new(AsyncRwLock::new(None)),
            config: Arc::new(Mutex::new(config)),
            api_keys: Arc::new(Mutex::new(crate::llm_commands::ApiKeys::default())),
        }
    }

    fn external(provider: ApiProvider, model: &str) -> LLMMode {
        LLMMode::External {
            provider,
            api_key: "sk-test".into(),
            model: model.into(),
        }
    }

    #[test]
    fn the_active_model_says_where_it_was_set() {
        let picker = ModelPickerState::default();
        let env = ModelRef::new(ProviderId::Anthropic, "claude-haiku-4-5");
        picker.set_environment(Some(env.clone()));

        let from_env = llm_with(external(ApiProvider::Anthropic, "claude-haiku-4-5"));
        assert_eq!(
            picker.active(&from_env),
            Some(ActiveModel {
                model: env,
                source: ModelSource::Environment
            })
        );

        let overridden = ModelRef::new(ProviderId::OpenRouter, "qwen/qwen3-coder:free");
        picker.set_session_override(Some(overridden.clone()));
        let session = llm_with(external(ApiProvider::OpenRouter, "qwen/qwen3-coder:free"));
        assert_eq!(
            picker.active(&session).unwrap().source,
            ModelSource::Session
        );
        assert_eq!(picker.active(&session).unwrap().model, overridden);

        let saved = llm_with(external(ApiProvider::OpenAI, "gpt-5-mini"));
        assert_eq!(picker.active(&saved).unwrap().source, ModelSource::Settings);

        assert_eq!(picker.active(&llm_with(LLMMode::Disabled)), None);
        let built_in = llm_with(external(ApiProvider::BuiltIn, "qwen3.5-4b"));
        assert_eq!(
            picker.active(&built_in).unwrap().model,
            ModelRef::new(ProviderId::BuiltIn, "qwen3.5-4b")
        );
    }

    #[test]
    fn keys_come_from_the_keychain_copy_and_ollama_needs_none() {
        let llm = llm_with(LLMMode::Disabled);
        lock(&llm.api_keys).openrouter = Some("sk-or-test".into());
        assert_eq!(
            provider_key(&llm, ProviderId::OpenRouter).as_deref(),
            Some("sk-or-test"),
            "the saved key is used whatever the environment holds"
        );
        assert!(keyed_providers(&llm).contains(&ProviderId::OpenRouter));
        let prefs = ModelPrefs::default();
        let ollama =
            mode_for(&llm, &prefs, &ModelRef::new(ProviderId::Ollama, "qwen3:4b")).unwrap();
        assert!(matches!(
            ollama,
            LLMMode::External {
                provider: ApiProvider::Ollama,
                ..
            }
        ));
        if std::env::var("ANTHROPIC_API_KEY").is_err() {
            let missing = mode_for(
                &llm,
                &prefs,
                &ModelRef::new(ProviderId::Anthropic, "claude-haiku-4-5"),
            )
            .unwrap_err();
            assert_eq!(missing.code, "missing_key");
            assert!(!missing.message.contains("sk-"));
        }
    }

    #[test]
    fn the_environment_model_keeps_precedence_even_with_an_odd_id() {
        assert_eq!(
            model_ref_for(&ApiProvider::OpenRouter, " a/b "),
            Some(ModelRef::new(ProviderId::OpenRouter, "a/b"))
        );
        assert!(model_ref_for(&ApiProvider::OpenRouter, "--odd id").is_some());
        assert_eq!(model_ref_for(&ApiProvider::Perplexity, "x"), None);
    }

    #[test]
    fn refusals_carry_a_code_for_the_ui() {
        let e: PickerError = SelectionError::StealthNeedsConfirmation("stealth/x".into()).into();
        assert_eq!(e.code, "stealth_confirmation");
        let e: PickerError = SelectionError::MissingKey("OpenAI").into();
        assert_eq!(e.code, "missing_key");
        let json = serde_json::to_value(&e).unwrap();
        assert_eq!(json["code"], "missing_key");
        assert!(json["message"].as_str().unwrap().contains("OpenAI"));
    }

    #[test]
    fn a_failed_run_is_matched_to_the_subscription_it_used() {
        let sub = ModelRef::new(ProviderId::ClaudeSub, "claude-opus-5-5");
        let from_run = ModelRef::new(ProviderId::Anthropic, "claude-opus-5-5");
        assert_eq!(run_model(from_run.clone(), Some(&sub)), sub);
        let keyed = ModelRef::new(ProviderId::Anthropic, "claude-opus-5-5");
        assert_eq!(run_model(from_run.clone(), Some(&keyed)), keyed);
        let other = ModelRef::new(ProviderId::ClaudeSub, "claude-haiku-4-5");
        assert_eq!(run_model(from_run.clone(), Some(&other)), from_run);
        assert_eq!(run_model(from_run.clone(), None), from_run);
    }

    #[test]
    fn ollama_hosts_get_a_scheme() {
        // Read only when OLLAMA_HOST is not set in the test environment.
        if std::env::var("OLLAMA_HOST").is_err() {
            assert_eq!(ollama_host(), OLLAMA_DEFAULT_HOST);
        }
    }
}
