//! Map the app's LLM configuration to omp's `--model provider/id` and the
//! provider credentials passed (only) through the child's environment.

use std::fmt;

use super::error::HarnessError;
use crate::llm::{ApiProvider, LLMMode};

/// A secret value. Its `Debug` and `Display` never reveal the content.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// The raw value, for placing into the child environment only.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

impl fmt::Display for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

/// Environment value for the omp child: plain or secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnvValue {
    Plain(String),
    Secret(Secret),
}

impl EnvValue {
    pub fn as_str(&self) -> &str {
        match self {
            EnvValue::Plain(v) => v,
            EnvValue::Secret(s) => s.expose(),
        }
    }
}

/// The resolved model for an omp session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OmpModel {
    /// `provider/model-id`, passed as `--model=`.
    pub model_arg: String,
    /// Human label of the provider, e.g. "Anthropic".
    pub provider_label: &'static str,
    /// Whether prompts leave the machine.
    pub is_local: bool,
    /// Variables for the child environment (credentials, endpoints).
    pub env: Vec<(String, EnvValue)>,
    /// Data-handling warning the UI shows for every run with this model.
    pub warning: Option<String>,
    /// Signed-in subscription: the session reads the account token from the
    /// runtime's accounts directory (never from the environment).
    pub uses_accounts: bool,
    /// An endpoint's runtime config (its block of `models.yml`) as a digest: a
    /// session started with another address or model list is not reused. `None`
    /// for every other provider.
    pub config_digest: Option<u64>,
}

impl OmpModel {
    /// Whether the local server this session talks to (Ollama's `OLLAMA_HOST`,
    /// LM Studio's [`LM_STUDIO_URL_VAR`]) is on this computer. A local provider is
    /// only as local as its address: a base URL in Advanced or an environment
    /// variable can point at another computer, which Local-only mode refuses.
    /// `true` when the session is given no such address.
    pub fn local_server_on_device(&self) -> bool {
        self.env
            .iter()
            .filter(|(name, _)| LOCAL_SERVER_VARS.contains(&name.as_str()))
            .all(|(_, value)| match value {
                EnvValue::Plain(address) => server_address_on_device(address),
                EnvValue::Secret(_) => false,
            })
    }
}

impl OmpModel {
    /// The address of the local server (LM Studio, Ollama) this model is reached at.
    pub fn local_server_address(&self) -> Option<String> {
        self.env.iter().find_map(|(name, value)| match value {
            EnvValue::Plain(address) if LOCAL_SERVER_VARS.contains(&name.as_str()) => {
                Some(address.clone())
            }
            _ => None,
        })
    }
}

/// The variables that carry a local server's address to the runtime.
const LOCAL_SERVER_VARS: [&str; 2] = ["OLLAMA_HOST", LM_STUDIO_URL_VAR];

/// Whether a server address (a URL, or `host:port` as `OLLAMA_HOST` is often
/// written) is this computer: `localhost`, a loopback address, or the unspecified
/// address (`0.0.0.0`, `[::]`), which a client reaches only on this computer. A
/// private-network address is another computer.
pub fn server_address_on_device(address: &str) -> bool {
    let address = address.trim();
    let with_scheme = if address.contains("://") {
        address.to_string()
    } else {
        format!("http://{address}")
    };
    let Ok(parsed) = url::Url::parse(&with_scheme) else {
        return false;
    };
    if !matches!(parsed.scheme(), "http" | "https") {
        return false;
    }
    match parsed.host() {
        Some(url::Host::Domain(d)) => d.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(ip)) => ip.is_loopback() || ip.is_unspecified(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback() || ip.is_unspecified(),
        None => false,
    }
}

/// Opt-in for OpenRouter stealth models (`1` allows them).
pub const ALLOW_STEALTH_ENV: &str = "SHODH_ALLOW_STEALTH_MODELS";

/// Warning attached to runs that use a stealth model.
pub const STEALTH_WARNING: &str =
    "This model's provider may log prompts. Don't use with confidential files.";

static STEALTH_WARNED: std::sync::Once = std::sync::Once::new();

/// LM Studio's address for the runtime (and the user's override of it).
pub const LM_STUDIO_URL_VAR: &str = "LM_STUDIO_BASE_URL";

/// Default Ollama endpoint, matching the in-app Ollama provider.
pub const OLLAMA_DEFAULT_HOST: &str = "http://127.0.0.1:11434";

/// How a provider authenticates.
enum ProviderAuth {
    /// An API key in this environment variable.
    Key(&'static str),
    /// Ollama on this computer: `OLLAMA_HOST`.
    OllamaHost,
    /// LM Studio on this computer: `LM_STUDIO_BASE_URL`.
    LmStudioUrl,
    /// A model Shodh runs itself: the session's start adds the address and key of
    /// the running server (`crate::local_models::Connection::runtime_env`).
    BuiltIn,
    /// A signed-in subscription: the runtime holds the token.
    Account,
    /// An OpenAI-compatible endpoint: its key in this environment variable, which
    /// the runtime's `models.yml` names (`optional`: a server of the person's own
    /// may need none, and is then written `auth: none`).
    Endpoint { var: &'static str, optional: bool },
}

struct ProviderMapping {
    omp_provider: &'static str,
    label: &'static str,
    auth: ProviderAuth,
}

fn mapping(provider: &ApiProvider) -> Result<ProviderMapping, HarnessError> {
    let m = match provider {
        ApiProvider::OpenRouter => ProviderMapping {
            omp_provider: "openrouter",
            label: "OpenRouter",
            auth: ProviderAuth::Key("OPENROUTER_API_KEY"),
        },
        ApiProvider::Anthropic => ProviderMapping {
            omp_provider: "anthropic",
            label: "Anthropic",
            auth: ProviderAuth::Key("ANTHROPIC_API_KEY"),
        },
        ApiProvider::OpenAI => ProviderMapping {
            omp_provider: "openai",
            label: "OpenAI",
            auth: ProviderAuth::Key("OPENAI_API_KEY"),
        },
        ApiProvider::Google => ProviderMapping {
            omp_provider: "google",
            label: "Google",
            auth: ProviderAuth::Key("GEMINI_API_KEY"),
        },
        ApiProvider::Grok => ProviderMapping {
            omp_provider: "xai",
            label: "xAI",
            auth: ProviderAuth::Key("XAI_API_KEY"),
        },
        ApiProvider::Ollama => ProviderMapping {
            omp_provider: "ollama",
            label: "Ollama",
            auth: ProviderAuth::OllamaHost,
        },
        ApiProvider::LmStudio => ProviderMapping {
            omp_provider: "lm-studio",
            label: "LM Studio",
            auth: ProviderAuth::LmStudioUrl,
        },
        ApiProvider::BuiltIn => ProviderMapping {
            omp_provider: crate::local_models::OMP_PROVIDER,
            label: "Built-in",
            auth: ProviderAuth::BuiltIn,
        },
        ApiProvider::Subscription(service) => ProviderMapping {
            omp_provider: service.omp_provider(),
            label: service.label(),
            auth: ProviderAuth::Account,
        },
        ApiProvider::Sarvam => ProviderMapping {
            omp_provider: super::endpoint::SARVAM_OMP_PROVIDER,
            label: "Sarvam",
            auth: ProviderAuth::Endpoint {
                var: super::endpoint::SARVAM_KEY_VAR,
                optional: false,
            },
        },
        ApiProvider::Custom { .. } => ProviderMapping {
            omp_provider: super::endpoint::CUSTOM_OMP_PROVIDER,
            label: "OpenAI-compatible",
            auth: ProviderAuth::Endpoint {
                var: super::endpoint::CUSTOM_KEY_VAR,
                optional: true,
            },
        },
        other @ (ApiProvider::Together
        | ApiProvider::Perplexity
        | ApiProvider::Replicate
        | ApiProvider::Baseten
        | ApiProvider::HuggingFace { .. }) => {
            return Err(HarnessError::UnsupportedProvider(provider_name(other)))
        }
    };
    Ok(m)
}

fn provider_name(provider: &ApiProvider) -> String {
    match provider {
        ApiProvider::OpenAI => "OpenAI".into(),
        ApiProvider::Anthropic => "Anthropic".into(),
        ApiProvider::OpenRouter => "OpenRouter".into(),
        ApiProvider::Together => "Together".into(),
        ApiProvider::Grok => "xAI".into(),
        ApiProvider::Perplexity => "Perplexity".into(),
        ApiProvider::Google => "Google".into(),
        ApiProvider::Replicate => "Replicate".into(),
        ApiProvider::Baseten => "Baseten".into(),
        ApiProvider::Ollama => "Ollama".into(),
        ApiProvider::LmStudio => "LM Studio".into(),
        ApiProvider::BuiltIn => "Built-in".into(),
        ApiProvider::Subscription(service) => service.label().into(),
        ApiProvider::HuggingFace { .. } => "Hugging Face".into(),
        ApiProvider::Sarvam => "Sarvam".into(),
        ApiProvider::Custom { .. } => "OpenAI-compatible".into(),
    }
}

/// Model ids are passed on the command line; keep them to a safe alphabet.
pub fn is_valid_model_id(model: &str) -> bool {
    !model.is_empty()
        && model.len() <= 200
        && !model.starts_with('-')
        && model
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | ':' | '/' | '@'))
}

fn validate_model_id(model: &str) -> Result<(), HarnessError> {
    if is_valid_model_id(model) {
        Ok(())
    } else {
        Err(HarnessError::InvalidModel(model.to_string()))
    }
}

/// OpenRouter stealth models log prompts for training (ADR 0001, consequence 5).
pub fn is_stealth(model: &str) -> bool {
    model
        .split('/')
        .next()
        .map(|first| first.eq_ignore_ascii_case("stealth"))
        .unwrap_or(false)
}

/// Whether an Ollama model runs in Ollama's cloud. The local server answers for it at the
/// same address as for the models on this computer, and passes the prompts on: only the
/// name tells (`gpt-oss:120b-cloud`, `glm-4.6:cloud`).
pub fn in_ollamas_cloud(model: &str) -> bool {
    let model = model.trim().to_lowercase();
    model.ends_with("-cloud") || model.ends_with(":cloud")
}

/// Resolve the omp model for the configured LLM mode.
///
/// `fallback_key` supplies a key from the app's key store when the mode
/// itself carries none. Stealth models are refused unless
/// `SHODH_ALLOW_STEALTH_MODELS=1`.
pub fn select_model(
    mode: &LLMMode,
    fallback_key: impl Fn(&ApiProvider) -> Option<String>,
) -> Result<OmpModel, HarnessError> {
    select_model_with(mode, fallback_key, stealth_allowed_by_env())
}

/// Whether `SHODH_ALLOW_STEALTH_MODELS=1` is set (the in-app opt-in is the
/// other way to allow stealth models).
pub fn stealth_allowed_by_env() -> bool {
    std::env::var(ALLOW_STEALTH_ENV)
        .map(|v| v.trim() == "1")
        .unwrap_or(false)
}

/// [`select_model`] with the stealth opt-in passed explicitly.
pub fn select_model_with(
    mode: &LLMMode,
    fallback_key: impl Fn(&ApiProvider) -> Option<String>,
    allow_stealth: bool,
) -> Result<OmpModel, HarnessError> {
    let (provider, api_key, model) = match mode {
        LLMMode::Disabled => return Err(HarnessError::LlmDisabled),
        LLMMode::External {
            provider,
            api_key,
            model,
        } => (provider, api_key, model.trim()),
    };
    let mapping = mapping(provider)?;
    validate_model_id(model)?;
    let warning = if is_stealth(model) {
        if !allow_stealth {
            return Err(HarnessError::DisallowedModel(model.to_string()));
        }
        STEALTH_WARNED.call_once(|| {
            tracing::warn!(
                target: "shodh::harness",
                model,
                "stealth model allowed by the user's opt-in; its provider may log prompts"
            );
        });
        Some(STEALTH_WARNING.to_string())
    } else {
        None
    };

    let mut env = Vec::new();
    let env_value = |name: &str| {
        std::env::var(name)
            .ok()
            .map(|h| h.trim().to_string())
            .filter(|h| !h.is_empty())
    };
    let (is_local, uses_accounts) = match mapping.auth {
        ProviderAuth::Key(var) => {
            let key = Some(api_key.trim().to_string())
                .filter(|k| !k.is_empty())
                .or_else(|| fallback_key(provider).map(|k| k.trim().to_string()))
                .filter(|k| !k.is_empty())
                .ok_or(HarnessError::MissingApiKey(mapping.label))?;
            env.push((var.to_string(), EnvValue::Secret(Secret::new(key))));
            (false, false)
        }
        ProviderAuth::OllamaHost => {
            let host = env_value("OLLAMA_HOST").unwrap_or_else(|| OLLAMA_DEFAULT_HOST.to_string());
            env.push(("OLLAMA_HOST".to_string(), EnvValue::Plain(host)));
            (!in_ollamas_cloud(model), false)
        }
        ProviderAuth::LmStudioUrl => {
            let url = env_value(LM_STUDIO_URL_VAR)
                .unwrap_or_else(|| crate::llm::LM_STUDIO_DEFAULT_BASE_URL.to_string());
            env.push((LM_STUDIO_URL_VAR.to_string(), EnvValue::Plain(url)));
            (true, false)
        }
        ProviderAuth::BuiltIn => (true, false),
        // A signed-in subscription's account (and, for Antigravity, the Cloud Code
        // project its sign-in stored) is in the accounts directory: nothing to pass.
        ProviderAuth::Account => (false, true),
        ProviderAuth::Endpoint { var, optional } => {
            let key = Some(api_key.trim().to_string())
                .filter(|k| !k.is_empty())
                .or_else(|| fallback_key(provider).map(|k| k.trim().to_string()))
                .filter(|k| !k.is_empty());
            match key {
                Some(key) => env.push((var.to_string(), EnvValue::Secret(Secret::new(key)))),
                None if optional => {}
                // omp sends an unset variable's own name as the key: never start without it.
                None => return Err(HarnessError::MissingApiKey(mapping.label)),
            }
            // Whether the person's own server is on this computer depends on its
            // address, which the app knows: it sets this for the session.
            (false, false)
        }
    };

    Ok(OmpModel {
        model_arg: format!("{}/{}", mapping.omp_provider, model),
        provider_label: mapping.label,
        is_local,
        env,
        warning,
        uses_accounts,
        config_digest: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn external(provider: ApiProvider, key: &str, model: &str) -> LLMMode {
        LLMMode::External {
            provider,
            api_key: key.into(),
            model: model.into(),
        }
    }

    #[test]
    fn providers_map_to_omp_model_and_key_variables() {
        let cases = [
            (
                ApiProvider::OpenRouter,
                "anthropic/claude-haiku-4.5",
                "openrouter/anthropic/claude-haiku-4.5",
                "OPENROUTER_API_KEY",
            ),
            (
                ApiProvider::Anthropic,
                "claude-haiku-4-5",
                "anthropic/claude-haiku-4-5",
                "ANTHROPIC_API_KEY",
            ),
            (
                ApiProvider::OpenAI,
                "gpt-5-mini",
                "openai/gpt-5-mini",
                "OPENAI_API_KEY",
            ),
            (
                ApiProvider::Google,
                "gemini-2.5-flash",
                "google/gemini-2.5-flash",
                "GEMINI_API_KEY",
            ),
            (ApiProvider::Grok, "grok-4", "xai/grok-4", "XAI_API_KEY"),
        ];
        for (provider, model, arg, var) in cases {
            let selected = select_model(&external(provider, "sk-test", model), |_| None).unwrap();
            assert_eq!(selected.model_arg, arg);
            assert_eq!(selected.env.len(), 1);
            assert_eq!(selected.env[0].0, var);
            assert_eq!(selected.env[0].1.as_str(), "sk-test");
            assert!(!selected.is_local);
        }
    }

    #[test]
    fn ollama_needs_no_key_and_sets_a_host() {
        let selected =
            select_model(&external(ApiProvider::Ollama, "", "qwen3:4b"), |_| None).unwrap();
        assert_eq!(selected.model_arg, "ollama/qwen3:4b");
        assert_eq!(selected.env[0].0, "OLLAMA_HOST");
        assert!(selected.is_local);
    }

    #[test]
    fn a_model_in_ollamas_cloud_is_not_on_this_computer() {
        for (model, local) in [
            ("gpt-oss:120b-cloud", false),
            ("glm-4.6:cloud", false),
            ("GLM-4.6:Cloud", false),
            ("gpt-oss:20b", true),
            ("cloudy:7b", true),
        ] {
            let selected =
                select_model(&external(ApiProvider::Ollama, "", model), |_| None).unwrap();
            assert_eq!(selected.is_local, local, "{model}");
        }
    }

    #[test]
    fn subscriptions_use_the_accounts_directory_and_no_key() {
        use crate::llm::SubscriptionService;
        let cases = [
            (SubscriptionService::Claude, "anthropic/claude-opus-5-5"),
            (SubscriptionService::ChatGpt, "openai-codex/gpt-5.5"),
            (
                SubscriptionService::Antigravity,
                "google-antigravity/gemini-3.1-pro",
            ),
        ];
        for (service, arg) in cases {
            let model = arg.split_once('/').map(|(_, m)| m).unwrap_or(arg);
            let selected = select_model(
                &external(ApiProvider::Subscription(service), "", model),
                |_| Some("never-used".into()),
            )
            .unwrap();
            assert_eq!(selected.model_arg, arg);
            assert!(selected.uses_accounts);
            assert!(
                selected.env.is_empty(),
                "no key reaches a subscription session"
            );
            assert!(!selected.is_local);
        }
    }

    #[test]
    fn lm_studio_is_local_and_gets_its_address() {
        let selected =
            select_model(&external(ApiProvider::LmStudio, "", "qwen3-8b"), |_| None).unwrap();
        assert_eq!(selected.model_arg, "lm-studio/qwen3-8b");
        assert_eq!(selected.env[0].0, LM_STUDIO_URL_VAR);
        assert!(selected.local_server_address().is_some());
        assert!(selected.is_local);
        assert!(!selected.uses_accounts);
    }

    #[test]
    fn keys_fall_back_to_the_key_store_and_are_required() {
        let selected = select_model(&external(ApiProvider::Anthropic, " ", "claude-x"), |_| {
            Some("from-store".into())
        })
        .unwrap();
        assert_eq!(selected.env[0].1.as_str(), "from-store");
        assert!(matches!(
            select_model(&external(ApiProvider::Anthropic, "", "claude-x"), |_| None),
            Err(HarnessError::MissingApiKey("Anthropic"))
        ));
    }

    #[test]
    fn unsupported_modes_and_models_are_typed_errors() {
        assert!(matches!(
            select_model(&LLMMode::Disabled, |_| None),
            Err(HarnessError::LlmDisabled)
        ));
        assert!(matches!(
            select_model(&external(ApiProvider::Together, "k", "m"), |_| None),
            Err(HarnessError::UnsupportedProvider(_))
        ));
        assert!(matches!(
            select_model_with(
                &external(ApiProvider::OpenRouter, "k", "stealth/space-bunny-alpha"),
                |_| None,
                false
            ),
            Err(HarnessError::DisallowedModel(_))
        ));
        assert!(matches!(
            select_model(
                &external(ApiProvider::OpenAI, "k", "--config=/tmp/x"),
                |_| None
            ),
            Err(HarnessError::InvalidModel(_))
        ));
        assert!(matches!(
            select_model(&external(ApiProvider::OpenAI, "k", "gpt 5"), |_| None),
            Err(HarnessError::InvalidModel(_))
        ));
    }

    #[test]
    fn stealth_models_need_the_opt_in_and_carry_a_warning() {
        let stealth = external(ApiProvider::OpenRouter, "k", "stealth/space-bunny-alpha");
        let refused = select_model_with(&stealth, |_| None, false).unwrap_err();
        let message = refused.to_string();
        assert!(message.contains("may log prompts"), "{message}");
        assert!(
            message.contains("model picker"),
            "says where to accept the risk: {message}"
        );
        let allowed = select_model_with(&stealth, |_| None, true).unwrap();
        assert_eq!(allowed.model_arg, "openrouter/stealth/space-bunny-alpha");
        assert_eq!(allowed.warning.as_deref(), Some(STEALTH_WARNING));
        let normal = select_model_with(
            &external(ApiProvider::OpenRouter, "k", "anthropic/claude-haiku-4.5"),
            |_| None,
            true,
        )
        .unwrap();
        assert_eq!(normal.warning, None);
    }

    #[test]
    fn endpoints_pass_their_key_in_their_own_variable() {
        let sarvam = select_model(
            &external(ApiProvider::Sarvam, "sk-sarvam", "sarvam-105b"),
            |_| None,
        )
        .unwrap();
        assert_eq!(sarvam.model_arg, "shodh-sarvam/sarvam-105b");
        assert_eq!(sarvam.env.len(), 1);
        assert_eq!(sarvam.env[0].0, "SHODH_SARVAM_API_KEY");
        assert!(matches!(sarvam.env[0].1, EnvValue::Secret(_)));
        assert!(!format!("{:?}", sarvam.env).contains("sk-sarvam"));
        assert!(!sarvam.is_local && !sarvam.uses_accounts);
        // Sarvam never starts without its key (omp would send the variable's name).
        assert!(matches!(
            select_model(&external(ApiProvider::Sarvam, " ", "sarvam-105b"), |_| None),
            Err(HarnessError::MissingApiKey("Sarvam"))
        ));
        let custom = ApiProvider::Custom {
            endpoint: "http://10.0.0.5:8000/v1/chat/completions".into(),
        };
        let keyless =
            select_model(&external(custom.clone(), "", "Qwen/Qwen3-8B"), |_| None).unwrap();
        assert_eq!(keyless.model_arg, "shodh-custom/Qwen/Qwen3-8B");
        assert!(
            keyless.env.is_empty(),
            "a server without a key gets no variable"
        );
        let keyed = select_model(&external(custom, "", "Qwen/Qwen3-8B"), |_| {
            Some("own-key".into())
        })
        .unwrap();
        assert_eq!(keyed.env[0].0, "SHODH_CUSTOM_API_KEY");
        assert_eq!(keyed.env[0].1.as_str(), "own-key");
    }

    #[test]
    fn a_local_server_is_on_this_computer_only_at_a_loopback_address() {
        for address in [
            "http://127.0.0.1:11434",
            "http://localhost:1234/v1",
            "127.0.0.1:11434",
            "localhost:11434",
            "0.0.0.0:11434",
            "http://[::1]:1234/v1",
            "https://LOCALHOST:8443/v1",
        ] {
            assert!(server_address_on_device(address), "{address}");
        }
        for address in [
            "http://192.168.1.20:1234/v1",
            "10.0.0.5:11434",
            "https://gateway.example.com/v1",
            "http://localhost.example.com:1234",
            "ftp://127.0.0.1",
            "",
        ] {
            assert!(!server_address_on_device(address), "{address}");
        }
        let lan = |var: &str| OmpModel {
            model_arg: "lm-studio/qwen".into(),
            provider_label: "LM Studio",
            is_local: true,
            env: vec![(
                var.to_string(),
                EnvValue::Plain("http://192.168.1.20:1234/v1".into()),
            )],
            warning: None,
            uses_accounts: false,
            config_digest: None,
        };
        assert!(!lan(LM_STUDIO_URL_VAR).local_server_on_device());
        assert!(!lan("OLLAMA_HOST").local_server_on_device());
        // Other variables (a key) say nothing about where the server is.
        assert!(lan("LM_STUDIO_API_KEY").local_server_on_device());
        let own = select_model(&external(ApiProvider::LmStudio, "", "qwen"), |_| None).unwrap();
        if std::env::var(LM_STUDIO_URL_VAR).is_err() {
            assert!(
                own.local_server_on_device(),
                "the default address is this computer"
            );
        }
    }

    #[test]
    fn secrets_never_print() {
        let s = Secret::new("sk-live-123");
        assert_eq!(format!("{s:?} {s}"), "[REDACTED] [REDACTED]");
        let v = EnvValue::Secret(s);
        assert!(!format!("{v:?}").contains("sk-live"));
    }
}
