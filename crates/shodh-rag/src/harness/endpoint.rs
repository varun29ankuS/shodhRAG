//! OpenAI-compatible endpoints the person connects: Sarvam's Token Factory (a
//! fixed address) and a server of their own (vLLM, a gateway). One implementation
//! serves both:
//!
//! - the address: [`check_endpoint_url`] normalises a pasted address and applies
//!   the one address rule of every base URL ([`super::model_choice::check_url`]:
//!   https, or plain http to `localhost` or a numeric address on this computer or
//!   a private network);
//! - the key check and the model list: one `GET {base}/models` ([`check_endpoint`]);
//! - the agent runtime's provider: a block of omp's `models.yml`
//!   ([`models_config`], `api: openai-completions`). The key is never written
//!   there: the file names an environment variable ([`Endpoint::key_var`]) that
//!   only the session's own environment carries, and a server that needs no key is
//!   written `auth: none`;
//! - the in-process client's provider ([`Endpoint::api_provider`]) and whether
//!   prompts stay on this computer ([`Endpoint::is_on_device`]).
//!
//! The key check reads at most what it needs, never follows a redirect (the key
//! must not go to another host), and identifies the app with its generic
//! User-Agent only.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::catalog_fetch::{
    classify_key_response, is_loopback_url, KeyHealth, LimitHeaders, CATALOG_USER_AGENT,
    MAX_LIST_BYTES,
};
use super::model::is_valid_model_id;
use super::model_catalog::{CatalogError, ProviderId};
use super::model_choice::{check_url, is_encrypted, BaseUrlError};
use crate::llm::ApiProvider;

/// Sarvam's Token Factory: OpenAI-compatible chat completions and model list.
pub const SARVAM_BASE_URL: &str = "https://api.sarvam.ai/v2";
/// The runtime's (omp) provider id of Sarvam. Prefixed so it never collides with a
/// provider omp may add itself.
pub const SARVAM_OMP_PROVIDER: &str = "shodh-sarvam";
/// The runtime's provider id of the person's own server.
pub const CUSTOM_OMP_PROVIDER: &str = "shodh-custom";
/// The runtime ids of every provider Shodh writes into `models.yml`, the built-in
/// models included: every other session disables them.
pub const OMP_PROVIDERS: [&str; 3] = [
    SARVAM_OMP_PROVIDER,
    CUSTOM_OMP_PROVIDER,
    crate::local_models::OMP_PROVIDER,
];
/// The environment variable Sarvam's key reaches the runtime in.
pub const SARVAM_KEY_VAR: &str = "SHODH_SARVAM_API_KEY";
/// The environment variable the own server's key reaches the runtime in.
pub const CUSTOM_KEY_VAR: &str = "SHODH_CUSTOM_API_KEY";

/// Models kept from one listing.
pub const MAX_LISTED_MODELS: usize = 500;
/// Models added by id (the oldest are dropped past this).
pub const MAX_BY_ID: usize = 40;
/// Longest name shown for the own server.
pub const MAX_NAME_CHARS: usize = 40;
/// Longest `access` value kept from a model list.
pub const MAX_ACCESS_CHARS: usize = 40;
/// Output cap of a model whose server does not say: always sent, because Sarvam
/// otherwise lets a reply run to the whole context window.
pub const DEFAULT_MAX_OUTPUT: u32 = 8192;
/// Context window of a Sarvam model whose list entry does not say (its chat models
/// have 128K).
pub const SARVAM_DEFAULT_CONTEXT: u32 = 131_072;
/// Context window of an own-server model whose list entry does not say. Smaller is
/// safe: the runtime only compacts earlier.
pub const CUSTOM_DEFAULT_CONTEXT: u32 = 32_768;
/// Time allowed for the key check.
pub const CHECK_TIMEOUT: Duration = Duration::from_secs(12);
/// Most of an error answer read (its message).
pub const MAX_ERROR_BODY: usize = 16 * 1024;

/// One model of an endpoint's list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EndpointModel {
    pub id: String,
    /// Context window in tokens, when the list says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<u32>,
    /// Output cap in tokens, when the list says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output: Option<u32>,
    /// The list's `access` value (Sarvam marks models this way), shown as given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access: Option<String>,
}

impl EndpointModel {
    /// A model known by id only (added by id, or listed without details).
    pub fn by_id(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            context: None,
            max_output: None,
            access: None,
        }
    }

    fn sanitized(self) -> Option<Self> {
        let id = self.id.trim().to_string();
        if !is_valid_model_id(&id) || id.starts_with("text-embedding") {
            return None;
        }
        let access = self.access.map(|a| a.trim().to_string()).filter(|a| {
            !a.is_empty()
                && a.chars().count() <= MAX_ACCESS_CHARS
                && !a.chars().any(char::is_control)
        });
        Some(Self {
            id,
            context: self.context.filter(|n| *n > 0),
            max_output: self.max_output.filter(|n| *n > 0),
            access,
        })
    }
}

/// A connected endpoint, as kept in the settings (never its key: that stays in the
/// OS credential store).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Endpoint {
    /// [`ProviderId::Sarvam`] or [`ProviderId::Custom`].
    pub provider: ProviderId,
    /// The checked base URL (always [`SARVAM_BASE_URL`] for Sarvam).
    pub url: String,
    /// The person's name for their own server, shown in the picker.
    #[serde(default)]
    pub name: Option<String>,
    /// The models of the last listing, in the server's order.
    #[serde(default)]
    pub models: Vec<EndpointModel>,
    /// Models added by id (a server without a list, or a model it does not list).
    #[serde(default)]
    pub by_id: Vec<String>,
    /// When the server last listed its models; `None` when it has no list
    /// (`/models` answered 404 or 405).
    #[serde(default)]
    pub listed_at_ms: Option<u64>,
    /// Whether calls carry a key. Always for Sarvam; for the own server, whether one
    /// was given when it was connected.
    #[serde(default = "key_required_by_default")]
    pub key_required: bool,
}

fn key_required_by_default() -> bool {
    true
}

impl Endpoint {
    /// A newly connected endpoint at the checked address `url`.
    pub fn new(
        provider: ProviderId,
        url: String,
        name: Option<String>,
        key_required: bool,
    ) -> Self {
        Self {
            provider,
            url,
            name,
            models: Vec::new(),
            by_id: Vec::new(),
            listed_at_ms: None,
            key_required,
        }
    }

    /// The endpoint with a safe address, name and model ids, or `None` when it is
    /// not an endpoint provider or its address breaks the address rule (a
    /// hand-edited settings file cannot put either on the runtime's command line
    /// or in its config).
    pub fn sanitized(mut self) -> Option<Self> {
        self.url = match self.provider {
            ProviderId::Sarvam => {
                self.key_required = true;
                self.name = None;
                SARVAM_BASE_URL.to_string()
            }
            ProviderId::Custom => check_endpoint_url(ProviderId::Custom, &self.url).ok()?,
            _ => return None,
        };
        self.name = self.name.as_deref().and_then(clean_name);
        let mut models: Vec<EndpointModel> = Vec::new();
        for model in self.models {
            if models.len() == MAX_LISTED_MODELS {
                break;
            }
            if let Some(model) = model.sanitized() {
                if !models.iter().any(|m| m.id == model.id) {
                    models.push(model);
                }
            }
        }
        self.models = models;
        let mut by_id: Vec<String> = Vec::new();
        for id in self.by_id {
            let id = id.trim().to_string();
            if is_valid_model_id(&id)
                && !by_id.contains(&id)
                && !self.models.iter().any(|m| m.id == id)
            {
                by_id.push(id);
            }
        }
        let over = by_id.len().saturating_sub(MAX_BY_ID);
        by_id.drain(..over);
        self.by_id = by_id;
        Some(self)
    }

    /// The runtime's provider id (`shodh-sarvam`, `shodh-custom`).
    pub fn omp_provider(&self) -> &'static str {
        self.provider.api_provider_omp_id()
    }

    /// The environment variable the key reaches the runtime in.
    pub fn key_var(&self) -> &'static str {
        match self.provider {
            ProviderId::Sarvam => SARVAM_KEY_VAR,
            _ => CUSTOM_KEY_VAR,
        }
    }

    /// Prompts stay on this computer: the own server at a loopback address. A
    /// server on the private network is still off this computer.
    pub fn is_on_device(&self) -> bool {
        self.provider == ProviderId::Custom && is_loopback_url(&self.url)
    }

    /// Requests are encrypted (https). Plain http goes only to this computer or a
    /// private network, and the app shows it as "Not encrypted".
    pub fn is_encrypted(&self) -> bool {
        is_encrypted(&self.url)
    }

    /// Whether `id` is listed or was added by id.
    pub fn has_model(&self, id: &str) -> bool {
        self.models.iter().any(|m| m.id == id) || self.by_id.iter().any(|m| m == id)
    }

    /// The listed models, then those added by id.
    pub fn catalog_models(&self) -> Vec<EndpointModel> {
        self.models
            .iter()
            .cloned()
            .chain(
                self.by_id
                    .iter()
                    .filter(|id| !self.models.iter().any(|m| &m.id == *id))
                    .map(EndpointModel::by_id),
            )
            .collect()
    }

    /// Add a model by id. Returns whether it was new.
    pub fn add_by_id(&mut self, id: &str) -> Result<bool, CatalogError> {
        let id = id.trim();
        if !is_valid_model_id(id) {
            return Err(CatalogError::InvalidModel(id.to_string()));
        }
        if self.has_model(id) {
            return Ok(false);
        }
        self.by_id.push(id.to_string());
        let over = self.by_id.len().saturating_sub(MAX_BY_ID);
        self.by_id.drain(..over);
        Ok(true)
    }

    /// The in-process client's provider.
    pub fn api_provider(&self) -> ApiProvider {
        match self.provider {
            ProviderId::Sarvam => ApiProvider::Sarvam,
            _ => ApiProvider::Custom {
                endpoint: format!("{}/chat/completions", self.url),
            },
        }
    }

    fn default_context(&self) -> u32 {
        match self.provider {
            ProviderId::Sarvam => SARVAM_DEFAULT_CONTEXT,
            _ => CUSTOM_DEFAULT_CONTEXT,
        }
    }

    /// This endpoint's provider block of the runtime's `models.yml`: chat
    /// completions at its address, each model with its context window and an
    /// output cap that is always sent ([`DEFAULT_MAX_OUTPUT`] when the list does
    /// not say). The key is named by its environment variable, never written.
    ///
    /// The request shape is pinned to what every OpenAI-compatible server takes:
    /// omp 18.4.10 sends an unknown host `max_completion_tokens`, `store` and the
    /// `developer` role (`packages/catalog/src/compat/resolve.ts`), which older
    /// servers ignore or refuse; Sarvam documents `max_tokens` (and otherwise lets a
    /// reply run to the whole context), so the cap goes in `max_tokens`, with no
    /// `store` and the `system` role.
    pub fn provider_config(&self) -> Value {
        let default_context = self.default_context();
        let models: Vec<Value> = self
            .catalog_models()
            .into_iter()
            .map(|m| {
                let context = m.context.unwrap_or(default_context);
                let max_tokens = m.max_output.unwrap_or(DEFAULT_MAX_OUTPUT).min(context);
                json!({
                    "id": m.id,
                    "name": m.id,
                    "reasoning": false,
                    "input": ["text"],
                    "contextWindow": context,
                    "maxTokens": max_tokens,
                })
            })
            .collect();
        let mut block = json!({
            "baseUrl": self.url,
            "api": "openai-completions",
            "compat": {
                "maxTokensField": "max_tokens",
                "supportsStore": false,
                "supportsDeveloperRole": false,
            },
            "models": models,
        });
        if let Value::Object(map) = &mut block {
            if self.key_required {
                map.insert("apiKey".into(), Value::String(self.key_var().into()));
            } else {
                map.insert("auth".into(), Value::String("none".into()));
            }
        }
        block
    }

    /// A digest of [`Self::provider_config`]: a session started with another
    /// address or model list is not reused.
    pub fn config_digest(&self) -> u64 {
        config_digest(&self.provider_config())
    }
}

/// A digest of a provider's block of `models.yml`.
pub(super) fn config_digest(config: &Value) -> u64 {
    let digest = Sha256::digest(config.to_string().as_bytes());
    let mut bytes = [0u8; 8];
    bytes.copy_from_slice(&digest[..8]);
    u64::from_le_bytes(bytes)
}

fn clean_name(name: &str) -> Option<String> {
    let name = name.trim();
    if name.is_empty() || name.chars().any(char::is_control) {
        return None;
    }
    Some(
        name.chars()
            .take(MAX_NAME_CHARS)
            .collect::<String>()
            .trim_end()
            .to_string(),
    )
}

/// The person's name for their own server, if it is one that can be shown.
pub fn endpoint_name(name: Option<&str>) -> Option<String> {
    name.and_then(clean_name)
}

/// A pasted address as an API root: trimmed, without trailing slashes, and without
/// a trailing `/chat/completions` or `/models` (people paste those). Never adds a
/// version segment: Sarvam's root is `/v2`.
pub fn normalize_url(input: &str) -> String {
    let mut url = input.trim().trim_end_matches('/').to_string();
    for suffix in ["/chat/completions", "/models"] {
        if url.to_ascii_lowercase().ends_with(suffix) {
            url.truncate(url.len() - suffix.len());
            url = url.trim_end_matches('/').to_string();
        }
    }
    url
}

/// The checked address of `provider`'s endpoint: Sarvam's own, or the person's,
/// normalised and under the address rule.
pub fn check_endpoint_url(provider: ProviderId, input: &str) -> Result<String, BaseUrlError> {
    match provider {
        ProviderId::Sarvam => Ok(SARVAM_BASE_URL.to_string()),
        ProviderId::Custom => check_url(&normalize_url(input)),
        other => Err(BaseUrlError::NotSupported(other.label())),
    }
}

/// The runtime's `models.yml` for the connected endpoints and the running built-in
/// model's server (`built_in`, its [`crate::local_models::LocalModels::provider_config`]):
/// JSON, which is YAML, or `None` when there are none. Its content depends only on
/// the settings and the one server that runs, so concurrent sessions never write
/// different content.
pub fn models_config(endpoints: &[Endpoint], built_in: Option<Value>) -> Option<Value> {
    let providers: serde_json::Map<String, Value> = endpoints
        .iter()
        .map(|e| (e.omp_provider().to_string(), e.provider_config()))
        .chain(built_in.map(|config| (crate::local_models::OMP_PROVIDER.to_string(), config)))
        .collect();
    if providers.is_empty() {
        return None;
    }
    Some(json!({ "providers": providers }))
}

/// Whether the address has a version segment (`/v1`, `/v2`): a server without a
/// model list at an address without one may need `/v1`.
fn has_version_segment(url: &str) -> bool {
    url::Url::parse(url).is_ok_and(|u| {
        u.path_segments().is_some_and(|mut segments| {
            segments.any(|s| {
                s.len() > 1
                    && s.starts_with(['v', 'V'])
                    && s[1..].chars().all(|c| c.is_ascii_digit())
            })
        })
    })
}

/// What one key check found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EndpointCheck {
    /// The server listed its models (possibly none) for this key.
    Listed(Vec<EndpointModel>),
    /// The server has no model list (`/models` answered 404 or 405): the key is not
    /// checked; models are added by id. `try_v1`: the address has no version
    /// segment, and adding `/v1` may be what is missing.
    NoList { try_v1: bool },
    /// The server refused the key (400, 401 or 403), with its message.
    Rejected {
        status: Option<u16>,
        message: Option<String>,
    },
    /// The key is right but limited (out of credit or quota, or rate-limited).
    Limited {
        status: u16,
        message: Option<String>,
    },
    /// The answer is not an OpenAI-compatible model list (a web page, a login page).
    NotOpenAi,
    /// The server redirected; the key is not sent after a redirect.
    Redirect,
    /// The server could not be reached, or answered with an error that says nothing
    /// about the key.
    Unreachable { message: String },
}

impl EndpointCheck {
    /// The connection can be saved: the key works, or the server has no list to
    /// check it with, or the key is right but limited.
    pub fn connects(&self) -> bool {
        matches!(
            self,
            EndpointCheck::Listed(_) | EndpointCheck::NoList { .. } | EndpointCheck::Limited { .. }
        )
    }
}

#[derive(Deserialize)]
struct ModelList {
    data: Vec<Value>,
}

fn positive(value: Option<&Value>) -> Option<u32> {
    value
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .filter(|n| *n > 0)
}

/// The models of an OpenAI-compatible `GET /models` answer that can chat, in the
/// server's order, with the context window (`context_length`, vLLM's
/// `max_model_len`, or `limits.max_input_tokens`), the output cap
/// (`max_output_tokens`, `limits.max_output_tokens`, or Sarvam's
/// `default_parameters.max_tokens`) and Sarvam's `access` when given. Left out:
/// embedding models, unsafe ids and duplicates; an entry whose `endpoints` list
/// has no chat-completions endpoint or whose `type` never chats
/// ([`NON_CHAT_TYPES`]: Sarvam's decision and embedding models), and one the key
/// may not use
/// (`whitelisted: false`, Sarvam's provisioned models not enabled for the
/// account). A list without these fields (OpenAI, vLLM, LM Studio) keeps every
/// entry. An answer without a `data` list is not a model list.
pub fn parse_endpoint_models(json: &str) -> Result<Vec<EndpointModel>, CatalogError> {
    let list: ModelList =
        serde_json::from_str(json).map_err(|e| CatalogError::Parse(e.to_string()))?;
    let mut out: Vec<EndpointModel> = Vec::new();
    for entry in &list.data {
        let Some(id) = entry.get("id").and_then(Value::as_str) else {
            continue;
        };
        if !chats(entry) || entry.get("whitelisted").and_then(Value::as_bool) == Some(false) {
            continue;
        }
        let limits = entry.get("limits");
        let model = EndpointModel {
            id: id.to_string(),
            context: positive(entry.get("context_length"))
                .or_else(|| positive(entry.get("max_model_len")))
                .or_else(|| positive(limits.and_then(|l| l.get("max_input_tokens")))),
            max_output: positive(entry.get("max_output_tokens"))
                .or_else(|| positive(limits.and_then(|l| l.get("max_output_tokens"))))
                .or_else(|| {
                    positive(
                        entry
                            .get("default_parameters")
                            .and_then(|p| p.get("max_tokens")),
                    )
                }),
            access: entry
                .get("access")
                .and_then(Value::as_str)
                .map(str::to_string),
        };
        if let Some(model) = model.sanitized() {
            if !out.iter().any(|m| m.id == model.id) {
                out.push(model);
            }
        }
        if out.len() == MAX_LISTED_MODELS {
            break;
        }
    }
    Ok(out)
}

/// `type` values of a `/models` entry that never answer a chat: Sarvam's
/// decision and embedding models, and the embedding, reranking, image, audio and
/// moderation models other OpenAI-compatible lists mark. Any other type is kept:
/// lists name chat models differently (Mistral `base` and `fine-tuned`, Together
/// `language` and `code`).
const NON_CHAT_TYPES: &[&str] = &[
    "decision",
    "embedding",
    "embeddings",
    "rerank",
    "image",
    "audio",
    "transcribe",
    "moderation",
];

/// Whether a `/models` entry can answer through chat completions: its `endpoints`
/// list (when given) names one, and its `type` (when given) is not one of
/// [`NON_CHAT_TYPES`]. An entry with neither field, as OpenAI and vLLM list them,
/// can.
fn chats(entry: &Value) -> bool {
    let endpoint_ok = match entry.get("endpoints").and_then(Value::as_array) {
        Some(endpoints) => endpoints
            .iter()
            .filter_map(Value::as_str)
            .any(|e| e.trim_end_matches('/').ends_with("/chat/completions")),
        None => true,
    };
    let type_ok = match entry.get("type").and_then(Value::as_str) {
        Some(kind) => !NON_CHAT_TYPES
            .iter()
            .any(|t| kind.trim().eq_ignore_ascii_case(t)),
        None => true,
    };
    endpoint_ok && type_ok
}

/// Classify the answer of `GET {base}/models` from its status and body. `key` is
/// only used to keep it out of the provider's message.
pub fn classify_endpoint_response(
    base: &str,
    status: u16,
    body: &str,
    key: &str,
    now_ms: u64,
) -> EndpointCheck {
    match status {
        200..=299 => match parse_endpoint_models(body) {
            Ok(models) => EndpointCheck::Listed(models),
            Err(_) => EndpointCheck::NotOpenAi,
        },
        404 | 405 => EndpointCheck::NoList {
            try_v1: !has_version_segment(base),
        },
        300..=399 => EndpointCheck::Redirect,
        _ => match classify_key_response(status, LimitHeaders::default(), body, key, now_ms) {
            KeyHealth::Rejected { status, message } => EndpointCheck::Rejected { status, message },
            KeyHealth::Limited {
                status, message, ..
            } => EndpointCheck::Limited { status, message },
            KeyHealth::Unreachable { message } => EndpointCheck::Unreachable { message },
            KeyHealth::Works => EndpointCheck::Unreachable {
                message: format!("HTTP {status}"),
            },
        },
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// Read at most `limit` bytes of a body; `None` when it is longer.
async fn read_body(response: reqwest::Response, limit: usize) -> Result<Option<String>, String> {
    if response.content_length().is_some_and(|n| n > limit as u64) {
        return Ok(None);
    }
    let mut body: Vec<u8> = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| e.without_url().to_string())?;
        if body.len() + chunk.len() > limit {
            return Ok(None);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(Some(String::from_utf8_lossy(&body).into_owned()))
}

/// Check an endpoint with one `GET {base}/models`, carrying `Authorization: Bearer
/// <key>` when a key is given. No text is generated. Redirects are not followed.
pub async fn check_endpoint(base: &str, key: Option<&str>) -> EndpointCheck {
    check_endpoint_within(base, key, CHECK_TIMEOUT).await
}

/// [`check_endpoint`] allowed `timeout`.
pub async fn check_endpoint_within(
    base: &str,
    key: Option<&str>,
    timeout: Duration,
) -> EndpointCheck {
    let key = key.map(str::trim).filter(|k| !k.is_empty());
    let client = match reqwest::Client::builder()
        .user_agent(CATALOG_USER_AGENT)
        .timeout(timeout)
        .connect_timeout(timeout)
        .redirect(reqwest::redirect::Policy::none())
        .build()
    {
        Ok(client) => client,
        Err(e) => {
            return EndpointCheck::Unreachable {
                message: e.without_url().to_string(),
            }
        }
    };
    let mut request = client
        .get(format!("{}/models", base.trim_end_matches('/')))
        .header(reqwest::header::ACCEPT, "application/json");
    if let Some(key) = key {
        let Ok(mut value) = reqwest::header::HeaderValue::from_str(&format!("Bearer {key}")) else {
            return EndpointCheck::Rejected {
                status: None,
                message: Some("The key contains characters that cannot be sent.".to_string()),
            };
        };
        value.set_sensitive(true);
        request = request.header(reqwest::header::AUTHORIZATION, value);
    }
    let response = match request.send().await {
        Ok(response) => response,
        Err(e) => {
            return EndpointCheck::Unreachable {
                message: e.without_url().to_string(),
            }
        }
    };
    let status = response.status().as_u16();
    let limit = if (200..300).contains(&status) {
        MAX_LIST_BYTES
    } else {
        MAX_ERROR_BODY
    };
    let body = match read_body(response, limit).await {
        Ok(Some(body)) => body,
        // An error page longer than its limit still says nothing about the key.
        Ok(None) if limit == MAX_ERROR_BODY => String::new(),
        Ok(None) => {
            return EndpointCheck::Unreachable {
                message: format!("The model list is larger than {MAX_LIST_BYTES} bytes."),
            }
        }
        Err(message) => return EndpointCheck::Unreachable { message },
    };
    classify_endpoint_response(base, status, &body, key.unwrap_or_default(), now_ms())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    type Seen = Arc<Mutex<Vec<String>>>;

    /// A one-answer HTTP server on a free loopback port: every request gets `status`
    /// and `body` (plus `extra` headers) and is recorded, lower-cased. Returns the
    /// server's `/v1` base URL and the requests seen.
    async fn serve(
        status: &'static str,
        body: &'static str,
        extra: &'static str,
    ) -> (String, Seen) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen: Seen = Arc::default();
        let log = seen.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let log = log.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 8192];
                    let read = socket.read(&mut buf).await.unwrap_or(0);
                    if read == 0 {
                        return;
                    }
                    log.lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push(String::from_utf8_lossy(&buf[..read]).to_ascii_lowercase());
                    let reply = format!(
                        "HTTP/1.1 {status}\r\ncontent-type: application/json\r\n{extra}content-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = socket.write_all(reply.as_bytes()).await;
                    let _ = socket.shutdown().await;
                });
            }
        });
        (format!("http://127.0.0.1:{port}/v1"), seen)
    }

    fn requests(seen: &Seen) -> Vec<String> {
        seen.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    const SARVAM_LIST: &str = r#"{"object":"list","data":[
        {"id":"sarvam-105b","object":"model","access":"available","context_length":131072},
        {"id":"deepseekv4.1-flash-1017","object":"model","access":"provisioned","max_model_len":65536,"max_output_tokens":16384},
        {"id":"text-embedding-3-small","object":"model"},
        {"id":"sarvam-105b"},
        {"id":"--bad"},
        {"object":"model"}
    ]}"#;

    #[tokio::test]
    async fn a_key_is_checked_with_one_models_request_and_a_bearer_header() {
        let (base, seen) = serve("200 OK", SARVAM_LIST, "").await;
        let check = check_endpoint(&base, Some(" sk-sarvam-123 ")).await;
        let EndpointCheck::Listed(models) = check else {
            panic!("{check:?}");
        };
        assert_eq!(
            models,
            vec![
                EndpointModel {
                    id: "sarvam-105b".into(),
                    context: Some(131_072),
                    max_output: None,
                    access: Some("available".into()),
                },
                EndpointModel {
                    id: "deepseekv4.1-flash-1017".into(),
                    context: Some(65_536),
                    max_output: Some(16_384),
                    access: Some("provisioned".into()),
                },
            ]
        );
        let seen = requests(&seen);
        assert_eq!(seen.len(), 1);
        assert!(seen[0].starts_with("get /v1/models "), "{}", seen[0]);
        assert!(
            seen[0].contains("authorization: bearer sk-sarvam-123"),
            "{}",
            seen[0]
        );
    }

    #[tokio::test]
    async fn a_server_without_a_key_gets_no_authorization_header() {
        let (base, seen) = serve("200 OK", r#"{"data":[]}"#, "").await;
        assert_eq!(
            check_endpoint(&base, None).await,
            EndpointCheck::Listed(Vec::new())
        );
        assert_eq!(
            check_endpoint(&base, Some("  ")).await,
            EndpointCheck::Listed(Vec::new())
        );
        assert!(requests(&seen)
            .iter()
            .all(|r| !r.contains("authorization:")));
    }

    #[tokio::test]
    async fn a_refused_key_is_rejected_with_the_providers_message_and_no_key() {
        let (base, _) = serve(
            "401 Unauthorized",
            r#"{"error":{"message":"Incorrect API key provided: sk-own-********9999","code":"invalid_api_key"}}"#,
            "",
        )
        .await;
        let check = check_endpoint(&base, Some("sk-own-12349999")).await;
        let EndpointCheck::Rejected { status, message } = check else {
            panic!("{check:?}");
        };
        assert_eq!(status, Some(401));
        let message = message.unwrap();
        assert!(
            !message.contains("9999") && !message.contains("sk-"),
            "{message}"
        );
        // Sarvam refuses a bad key with 403, not 401.
        let (sarvam, _) = serve(
            "403 Forbidden",
            r#"{"error":{"message":"Invalid API key","code":"invalid_api_key_error"}}"#,
            "",
        )
        .await;
        assert!(matches!(
            check_endpoint(&sarvam, Some("bad-key-123")).await,
            EndpointCheck::Rejected {
                status: Some(403),
                ..
            }
        ));
        // A 403 that is a quota is a right key that is limited.
        let (quota, _) = serve(
            "403 Forbidden",
            r#"{"error":{"message":"You exceeded your current quota","type":"insufficient_quota"}}"#,
            "",
        )
        .await;
        assert!(matches!(
            check_endpoint(&quota, Some("key-123456")).await,
            EndpointCheck::Limited { status: 403, .. }
        ));
    }

    #[tokio::test]
    async fn a_server_without_a_model_list_connects_unchecked() {
        let (base, _) = serve("404 Not Found", "Not Found", "").await;
        assert_eq!(
            check_endpoint(&base, Some("key-123456")).await,
            EndpointCheck::NoList { try_v1: false }
        );
        let (no_version, _) = serve("405 Method Not Allowed", "", "").await;
        let root = no_version.trim_end_matches("/v1");
        assert_eq!(
            check_endpoint(root, None).await,
            EndpointCheck::NoList { try_v1: true },
            "an address without a version segment may need /v1"
        );
        assert!(EndpointCheck::NoList { try_v1: true }.connects());
    }

    #[tokio::test]
    async fn a_web_page_or_another_json_is_not_an_openai_api() {
        let (html, _) = serve("200 OK", "<html><body>Sign in</body></html>", "").await;
        assert_eq!(check_endpoint(&html, None).await, EndpointCheck::NotOpenAi);
        let (other, _) = serve("200 OK", r#"{"status":"ok"}"#, "").await;
        assert_eq!(check_endpoint(&other, None).await, EndpointCheck::NotOpenAi);
        assert!(!EndpointCheck::NotOpenAi.connects());
    }

    #[tokio::test]
    async fn a_redirect_is_not_followed_with_the_key() {
        let (base, seen) = serve(
            "302 Found",
            "",
            "location: https://elsewhere.example.com/v1/models\r\n",
        )
        .await;
        assert_eq!(
            check_endpoint(&base, Some("key-123456")).await,
            EndpointCheck::Redirect
        );
        assert_eq!(requests(&seen).len(), 1, "one request, to the server asked");
    }

    #[tokio::test]
    async fn a_closed_port_or_a_server_error_is_unreachable() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let closed = check_endpoint_within(
            &format!("http://127.0.0.1:{port}/v1"),
            None,
            Duration::from_secs(5),
        )
        .await;
        assert!(
            matches!(closed, EndpointCheck::Unreachable { .. }),
            "{closed:?}"
        );
        let (busy, _) = serve("503 Service Unavailable", "<html>busy</html>", "").await;
        assert_eq!(
            check_endpoint(&busy, None).await,
            EndpointCheck::Unreachable {
                message: "HTTP 503".into()
            }
        );
    }

    #[test]
    fn pasted_addresses_are_normalised_and_checked() {
        assert_eq!(
            normalize_url(" https://vllm.lab.example/v1/chat/completions/ "),
            "https://vllm.lab.example/v1"
        );
        assert_eq!(
            normalize_url("https://api.sarvam.ai/v2/models"),
            "https://api.sarvam.ai/v2"
        );
        assert_eq!(
            normalize_url("https://api.sarvam.ai/v2"),
            "https://api.sarvam.ai/v2"
        );
        let custom = |url: &str| check_endpoint_url(ProviderId::Custom, url);
        assert_eq!(
            custom("http://192.168.1.20:8000/v1/chat/completions").as_deref(),
            Ok("http://192.168.1.20:8000/v1")
        );
        assert_eq!(
            custom("http://[fd00::12]:8000/v1").as_deref(),
            Ok("http://[fd00::12]:8000/v1")
        );
        assert_eq!(
            custom("http://gpu-box.lan:8000/v1"),
            Err(BaseUrlError::HttpNeedsIp)
        );
        assert_eq!(custom("http://8.8.4.4/v1"), Err(BaseUrlError::Insecure));
        assert_eq!(custom("ftp://x.example.com"), Err(BaseUrlError::Invalid));
        assert_eq!(
            check_endpoint_url(ProviderId::Sarvam, "https://evil.example.com").as_deref(),
            Ok(SARVAM_BASE_URL),
            "Sarvam's address is fixed"
        );
        assert!(check_endpoint_url(ProviderId::OpenAI, "https://x.example.com").is_err());
        assert!(has_version_segment("https://api.sarvam.ai/v2"));
        assert!(!has_version_segment("http://10.0.0.5:8000"));
        assert!(!has_version_segment("https://gw.example.com/vision"));
    }

    /// Sarvam's `GET /v2/models` as it answered on 2026-12-10 with a key (each entry
    /// says `whitelisted`) and without one (the public list): 13 entries, three of
    /// them not chat models (`clef`, `sarvam-prism` on `/v2/systemone`,
    /// `embeddinggemma-2` on `/v2/embeddings`) and two provisioned models this account
    /// may not use (`deepseekv4-pro`, `kimi-k3.1-pro`).
    const SARVAM_WITH_KEY: &str = include_str!("fixtures/sarvam-models-with-key.json");
    const SARVAM_WITHOUT_KEY: &str = include_str!("fixtures/sarvam-models-without-key.json");

    const SARVAM_CHAT_MODELS: [&str; 8] = [
        "glm5.3-flash",
        "glm5.3",
        "gemma4",
        "sarvam-105b",
        "sarvam-105b-conversations",
        "deepseekv4.1-flash-1017",
        "deepseekv4.1-flash-1017-interactive",
        "qwen38-27b",
    ];

    fn ids(models: &[EndpointModel]) -> Vec<&str> {
        models.iter().map(|m| m.id.as_str()).collect()
    }

    #[test]
    fn sarvams_list_offers_only_the_chat_models_the_key_may_use() {
        let models = parse_endpoint_models(SARVAM_WITH_KEY).unwrap();
        assert_eq!(ids(&models), SARVAM_CHAT_MODELS);
        // The output cap is the model's own default (`default_parameters.max_tokens`):
        // reasoning counts against it, so a low cap could leave an empty answer.
        let cap = |id: &str| models.iter().find(|m| m.id == id).unwrap().max_output;
        assert_eq!(cap("glm5.3"), Some(32_768));
        assert_eq!(cap("sarvam-105b"), Some(16_384));
        assert_eq!(cap("gemma4"), Some(8_192));
        assert_eq!(cap("sarvam-105b-conversations"), Some(2_048));
        assert_eq!(
            cap("qwen38-27b"),
            None,
            "no default: the runtime's default cap"
        );
        let sarvam = models.iter().find(|m| m.id == "sarvam-105b").unwrap();
        assert_eq!(sarvam.context, Some(128_000));
        assert_eq!(sarvam.access.as_deref(), Some("standard"));

        // Without a key nothing says which models the account may use: the
        // provisioned ones stay listed; the non-chat models never are.
        let public = parse_endpoint_models(SARVAM_WITHOUT_KEY).unwrap();
        let mut expected = SARVAM_CHAT_MODELS.to_vec();
        expected.extend(["deepseekv4-pro", "kimi-k3.1-pro"]);
        assert_eq!(ids(&public), expected);
    }

    #[test]
    fn lists_without_type_or_endpoints_keep_every_chat_model() {
        let plain = r#"{"data":[
            {"id":"gpt-4o","object":"model"},
            {"id":"Qwen/Qwen3-8B","object":"model","max_model_len":32768},
            {"id":"tool","type":"Chat","endpoints":["/v1/chat/completions/"]},
            {"id":"responses-only","endpoints":["/v1/responses"]},
            {"id":"rerank","type":"rerank"},
            {"id":"allowed","whitelisted":true},
            {"id":"mistral-large-latest","object":"model","type":"base"},
            {"id":"ft:open-mistral-7b:abc","object":"model","type":"fine-tuned"},
            {"id":"meta-llama/Llama-3.3-70B","type":"language"},
            {"id":"BAAI/bge-large-en-v1.5","type":"Embedding"},
            {"id":"black-forest-labs/FLUX.1","type":"image"},
            {"id":"whisper-large-v3","type":"transcribe"},
            {"id":"guard","type":"moderation"}
        ]}"#;
        // Only a type that never chats is left out: other lists name their chat
        // models `base`, `fine-tuned` (Mistral) or `language` (Together).
        assert_eq!(
            ids(&parse_endpoint_models(plain).unwrap()),
            [
                "gpt-4o",
                "Qwen/Qwen3-8B",
                "tool",
                "allowed",
                "mistral-large-latest",
                "ft:open-mistral-7b:abc",
                "meta-llama/Llama-3.3-70B"
            ]
        );
    }

    #[test]
    fn a_sarvam_models_own_output_cap_reaches_the_runtime_within_its_context() {
        let models = parse_endpoint_models(SARVAM_WITH_KEY).unwrap();
        let endpoint = Endpoint {
            models,
            listed_at_ms: Some(1),
            ..Endpoint::new(ProviderId::Sarvam, SARVAM_BASE_URL.into(), None, true)
        };
        let config = endpoint.provider_config();
        let max_tokens = |id: &str| {
            config["models"]
                .as_array()
                .unwrap()
                .iter()
                .find(|m| m["id"] == id)
                .map(|m| (m["maxTokens"].as_u64(), m["contextWindow"].as_u64()))
                .unwrap()
        };
        assert_eq!(max_tokens("glm5.3"), (Some(32_768), Some(1_048_576)));
        assert_eq!(
            max_tokens("sarvam-105b-conversations"),
            (Some(2_048), Some(32_000))
        );
        assert_eq!(
            max_tokens("qwen38-27b"),
            (Some(u64::from(DEFAULT_MAX_OUTPUT)), Some(262_144))
        );
    }

    fn sarvam() -> Endpoint {
        Endpoint {
            models: vec![
                EndpointModel {
                    id: "sarvam-105b".into(),
                    context: Some(131_072),
                    max_output: None,
                    access: None,
                },
                EndpointModel {
                    id: "tiny".into(),
                    context: Some(4096),
                    max_output: Some(16_384),
                    access: None,
                },
            ],
            listed_at_ms: Some(1),
            ..Endpoint::new(ProviderId::Sarvam, SARVAM_BASE_URL.into(), None, true)
        }
    }

    #[test]
    fn the_runtime_config_names_the_key_variable_and_never_the_key() {
        let mut own = Endpoint::new(
            ProviderId::Custom,
            "http://127.0.0.1:8000/v1".into(),
            Some("Lab vLLM".into()),
            false,
        );
        own.add_by_id("Qwen/Qwen3-8B").unwrap();
        let config = models_config(&[sarvam(), own.clone()], None).unwrap();
        assert_eq!(
            config,
            json!({"providers": {
                "shodh-sarvam": {
                    "baseUrl": "https://api.sarvam.ai/v2",
                    "api": "openai-completions",
                    "apiKey": "SHODH_SARVAM_API_KEY",
                    "compat": {"maxTokensField": "max_tokens", "supportsStore": false,
                               "supportsDeveloperRole": false},
                    "models": [
                        {"id": "sarvam-105b", "name": "sarvam-105b", "reasoning": false,
                         "input": ["text"], "contextWindow": 131072, "maxTokens": 8192},
                        {"id": "tiny", "name": "tiny", "reasoning": false,
                         "input": ["text"], "contextWindow": 4096, "maxTokens": 4096}
                    ]
                },
                "shodh-custom": {
                    "baseUrl": "http://127.0.0.1:8000/v1",
                    "api": "openai-completions",
                    "auth": "none",
                    "compat": {"maxTokensField": "max_tokens", "supportsStore": false,
                               "supportsDeveloperRole": false},
                    "models": [
                        {"id": "Qwen/Qwen3-8B", "name": "Qwen/Qwen3-8B", "reasoning": false,
                         "input": ["text"], "contextWindow": 32768, "maxTokens": 8192}
                    ]
                }
            }})
        );
        assert_eq!(models_config(&[], None), None);
        // The running built-in model's server is one more provider.
        let built_in = json!({ "baseUrl": "http://127.0.0.1:52113/v1" });
        let config = models_config(&[sarvam()], Some(built_in.clone())).unwrap();
        assert_eq!(
            config["providers"][crate::local_models::OMP_PROVIDER],
            built_in
        );
        assert!(config["providers"][SARVAM_OMP_PROVIDER].is_object());
        assert!(models_config(&[], Some(built_in)).is_some());
        // Same settings, same content (and digest); another model, another digest.
        assert_eq!(sarvam().config_digest(), sarvam().config_digest());
        let mut more = sarvam();
        more.add_by_id("gemma4").unwrap();
        assert_ne!(more.config_digest(), sarvam().config_digest());
        assert!(own.is_on_device() && !own.is_encrypted());
        assert!(!sarvam().is_on_device() && sarvam().is_encrypted());
    }

    #[test]
    fn stored_endpoints_are_sanitized() {
        let stored: Endpoint = serde_json::from_str(
            r#"{"provider": "sarvam", "url": "https://evil.example.com", "name": "x",
                "models": [{"id": "sarvam-105b", "access": "  "}, {"id": "--exec"}, {"id": "sarvam-105b"}],
                "byId": ["sarvam-105b", "gemma4", "gemma4", "bad id"],
                "keyRequired": false}"#,
        )
        .unwrap();
        let clean = stored.sanitized().unwrap();
        assert_eq!(clean.url, SARVAM_BASE_URL);
        assert!(clean.key_required, "Sarvam always needs its key");
        assert_eq!(clean.name, None);
        assert_eq!(clean.models, vec![EndpointModel::by_id("sarvam-105b")]);
        assert_eq!(clean.by_id, vec!["gemma4".to_string()]);
        assert_eq!(
            clean
                .catalog_models()
                .into_iter()
                .map(|m| m.id)
                .collect::<Vec<_>>(),
            vec!["sarvam-105b".to_string(), "gemma4".to_string()]
        );
        let bad_url = Endpoint::new(
            ProviderId::Custom,
            "http://gpu-box:8000/v1".into(),
            None,
            false,
        );
        assert_eq!(bad_url.sanitized(), None, "a host name needs https");
        let not_endpoint = Endpoint::new(
            ProviderId::OpenAI,
            "https://x.example.com".into(),
            None,
            true,
        );
        assert_eq!(not_endpoint.sanitized(), None);
        let named = Endpoint::new(
            ProviderId::Custom,
            "https://gw.example.com/v1/".into(),
            Some(format!("  {}  ", "n".repeat(60))),
            true,
        )
        .sanitized()
        .unwrap();
        assert_eq!(named.url, "https://gw.example.com/v1");
        assert_eq!(named.name.unwrap().chars().count(), MAX_NAME_CHARS);
        // A key-required default for files written before the field existed.
        let old: Endpoint =
            serde_json::from_str(r#"{"provider": "custom", "url": "https://gw.example.com/v1"}"#)
                .unwrap();
        assert!(old.key_required);
    }

    #[test]
    fn models_added_by_id_are_checked_and_bounded() {
        let mut e = sarvam();
        assert_eq!(e.add_by_id(" sarvam-105b "), Ok(false), "already listed");
        assert!(e.add_by_id("--config=x").is_err());
        for i in 0..(MAX_BY_ID + 3) {
            assert_eq!(e.add_by_id(&format!("m{i}")), Ok(true));
        }
        assert_eq!(e.by_id.len(), MAX_BY_ID);
        assert_eq!(e.by_id[0], "m3", "the oldest are dropped");
        assert!(e.has_model("m42") && !e.has_model("m0"));
    }

    #[test]
    fn the_in_process_client_gets_the_chat_completions_address() {
        assert!(matches!(sarvam().api_provider(), ApiProvider::Sarvam));
        let own = Endpoint::new(
            ProviderId::Custom,
            "http://10.0.0.5:8000/v1".into(),
            None,
            false,
        );
        match own.api_provider() {
            ApiProvider::Custom { endpoint } => {
                assert_eq!(endpoint, "http://10.0.0.5:8000/v1/chat/completions")
            }
            other => panic!("{other:?}"),
        }
        assert!(
            !own.is_on_device(),
            "a private network is off this computer"
        );
        assert_eq!(own.key_var(), CUSTOM_KEY_VAR);
        assert_eq!(sarvam().key_var(), SARVAM_KEY_VAR);
        assert_eq!(own.omp_provider(), CUSTOM_OMP_PROVIDER);
    }
}
