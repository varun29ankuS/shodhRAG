//! LM Studio and Ollama as providers of the runtime's `models.yml`.
//!
//! omp 18.4.10 knows a local server's models only from a list it saved earlier: a
//! session (`--mode rpc`) reads that list and never asks the server before it looks its
//! model up, so on a computer where nothing filled it every session ended with "Model
//! … not found". A session's model is therefore written out in full, the way a server of
//! the person's own is ([`super::endpoint`]), and needs no list.
//!
//! The file is shared by all sessions, so models are only added to a server
//! ([`LocalServers::add`]): a session starting never takes away the model another one is
//! about to read.

use std::collections::BTreeMap;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{json, Value};

use super::catalog_fetch::{get_bounded_as, is_loopback_url};
use super::endpoint::{config_digest, CUSTOM_DEFAULT_CONTEXT, DEFAULT_MAX_OUTPUT};
use super::lmstudio::LM_STUDIO_API_KEY_VAR;
use super::model_catalog::ProviderId;

/// Time allowed for LM Studio to describe its models (it answers at once when running).
const DETAILS_TIMEOUT: Duration = Duration::from_millis(1_500);
/// The port Ollama listens on when its address names none.
const OLLAMA_PORT: u16 = 11434;

/// What a local server says of a model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelDetails {
    /// The context window it answers with, in tokens.
    pub context: u32,
    /// It reads images.
    pub images: bool,
}

impl Default for ModelDetails {
    /// Of a model whose server does not say.
    fn default() -> Self {
        Self {
            context: CUSTOM_DEFAULT_CONTEXT,
            images: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Server {
    base: String,
    /// The server asks for its API token, which only the session's environment carries.
    needs_token: bool,
    models: BTreeMap<String, ModelDetails>,
}

impl Server {
    fn config(&self, id: &str) -> Value {
        self.config_of(self.models.iter().filter(|(known, _)| known.as_str() == id))
    }

    fn config_of<'a>(&self, models: impl Iterator<Item = (&'a String, &'a ModelDetails)>) -> Value {
        let models: Vec<Value> = models
            .map(|(id, details)| {
                let input: &[&str] = if details.images {
                    &["text", "image"]
                } else {
                    &["text"]
                };
                json!({
                    "id": id,
                    "name": id,
                    "reasoning": false,
                    "input": input,
                    "contextWindow": details.context,
                    "maxTokens": DEFAULT_MAX_OUTPUT.min(details.context),
                })
            })
            .collect();
        let mut block = json!({
            "baseUrl": self.base,
            "api": "openai-completions",
            "compat": {
                "maxTokensField": "max_tokens",
                "supportsStore": false,
                "supportsDeveloperRole": false,
            },
            "models": models,
        });
        if self.needs_token {
            block["apiKey"] = json!(LM_STUDIO_API_KEY_VAR);
        } else {
            block["auth"] = json!("none");
        }
        block
    }
}

/// The local servers sessions were started with, and their models.
#[derive(Debug, Default)]
pub struct LocalServers {
    servers: BTreeMap<&'static str, Server>,
}

impl LocalServers {
    pub const fn new() -> Self {
        Self {
            servers: BTreeMap::new(),
        }
    }

    /// Add `model` of `provider`'s server at `base` ([`api_root`]). Without `details` (the
    /// server did not answer) what it said before stands. A server whose address or need
    /// for a token changed starts over. Returns a digest of the server and this model: a
    /// session started with another is not reused.
    pub fn add(
        &mut self,
        provider: ProviderId,
        base: String,
        needs_token: bool,
        model: &str,
        details: Option<ModelDetails>,
    ) -> u64 {
        let fresh = Server {
            base,
            needs_token,
            models: BTreeMap::new(),
        };
        let server = self
            .servers
            .entry(provider.api_provider_omp_id())
            .or_insert_with(|| fresh.clone());
        if server.base != fresh.base || server.needs_token != needs_token {
            *server = fresh;
        }
        let known = server.models.entry(model.to_string()).or_default();
        if let Some(details) = details {
            *known = details;
        }
        config_digest(&server.config(model))
    }

    /// The runtime's `models.yml` ([`super::endpoint::models_config`]) with these servers.
    pub fn add_to(&self, config: Option<Value>) -> Option<Value> {
        if self.servers.is_empty() {
            return config;
        }
        let mut config = config.unwrap_or_else(|| json!({ "providers": {} }));
        for (provider, server) in &self.servers {
            config["providers"][*provider] = server.config_of(server.models.iter());
        }
        Some(config)
    }
}

/// Where `provider`'s server at `address` answers chat completions. `OLLAMA_HOST` is
/// written the way Ollama reads it: often without a scheme or a port, and `0.0.0.0` for
/// a server that listens everywhere, which is reached on this computer.
pub fn api_root(provider: ProviderId, address: &str) -> Option<String> {
    let address = address.trim().trim_end_matches('/');
    if provider != ProviderId::Ollama {
        return url::Url::parse(address).ok().map(|_| address.to_string());
    }
    let bare = !address.contains("://");
    let mut url = if bare {
        url::Url::parse(&format!("http://{address}")).ok()?
    } else {
        url::Url::parse(address).ok()?
    };
    if bare && url.port().is_none() {
        url.set_port(Some(OLLAMA_PORT)).ok()?;
    }
    let everywhere = match url.host()? {
        url::Host::Ipv4(ip) => ip.is_unspecified(),
        url::Host::Ipv6(ip) => ip.is_unspecified(),
        url::Host::Domain(_) => false,
    };
    if everywhere {
        url.set_host(Some("127.0.0.1")).ok()?;
    }
    let root = url.as_str().trim_end_matches('/');
    Some(if root.ends_with("/v1") {
        root.to_string()
    } else {
        format!("{root}/v1")
    })
}

#[derive(Deserialize)]
struct LmStudioList {
    #[serde(default)]
    data: Vec<LmStudioModel>,
}

#[derive(Deserialize)]
struct LmStudioModel {
    #[serde(default)]
    id: String,
    #[serde(default, rename = "type")]
    kind: String,
    #[serde(default)]
    loaded_context_length: Option<u32>,
    #[serde(default)]
    max_context_length: Option<u32>,
}

/// What LM Studio's own list (`GET /api/v0/models`) says of `model`. The window it was
/// loaded with; of a model it has yet to load, no more than [`CUSTOM_DEFAULT_CONTEXT`],
/// since the largest one possible is seldom the one it will get.
fn parse_lmstudio_details(body: &str, model: &str) -> Option<ModelDetails> {
    let list: LmStudioList = serde_json::from_str(body).ok()?;
    let found = list.data.into_iter().find(|m| m.id == model)?;
    let context = found
        .loaded_context_length
        .filter(|n| *n > 0)
        .or_else(|| {
            found
                .max_context_length
                .filter(|n| *n > 0)
                .map(|n| n.min(CUSTOM_DEFAULT_CONTEXT))
        })
        .unwrap_or(CUSTOM_DEFAULT_CONTEXT);
    Some(ModelDetails {
        context,
        images: found.kind == "vlm",
    })
}

/// Ask LM Studio at `base` (`…/v1`) about `model`. `None` when it does not say, and for a
/// server on another computer, which is not asked.
pub async fn lmstudio_details(
    base: &str,
    token: Option<&str>,
    model: &str,
) -> Option<ModelDetails> {
    if !is_loopback_url(base) {
        return None;
    }
    let root = base.strip_suffix("/v1").unwrap_or(base);
    let url = format!("{root}/api/v0/models");
    match get_bounded_as(&url, token, DETAILS_TIMEOUT).await {
        Ok(body) => parse_lmstudio_details(&body, model),
        Err(e) => {
            tracing::debug!(target: "shodh::harness", error = %e, "LM Studio did not describe its models");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str = "http://127.0.0.1:1234/v1";

    #[test]
    fn a_session_adds_its_model_and_takes_no_other_away() {
        let mut servers = LocalServers::new();
        assert_eq!(servers.add_to(None), None);

        let details = ModelDetails {
            context: 4096,
            images: true,
        };
        let first = servers.add(
            ProviderId::LmStudio,
            BASE.into(),
            false,
            "one",
            Some(details),
        );
        servers.add(ProviderId::LmStudio, BASE.into(), false, "two", None);
        servers.add(
            ProviderId::Ollama,
            "http://127.0.0.1:11434/v1".into(),
            false,
            "qwen3:4b",
            None,
        );
        let own = json!({ "providers": { "shodh-custom": { "baseUrl": "x" } } });
        let config = servers.add_to(Some(own)).unwrap();
        let providers = &config["providers"];
        assert_eq!(providers["shodh-custom"]["baseUrl"], "x");
        assert_eq!(providers["ollama"]["models"][0]["id"], "qwen3:4b");
        let studio = &providers["lm-studio"];
        assert_eq!(studio["baseUrl"], BASE);
        assert_eq!(studio["auth"], "none");
        assert_eq!(studio["models"][0]["id"], "one");
        assert_eq!(studio["models"][0]["contextWindow"], 4096);
        assert_eq!(studio["models"][0]["maxTokens"], 4096);
        assert_eq!(studio["models"][0]["input"], json!(["text", "image"]));
        assert_eq!(studio["models"][1]["id"], "two");
        assert_eq!(studio["models"][1]["contextWindow"], CUSTOM_DEFAULT_CONTEXT);

        // The same again, and once when the server did not answer: the session is reused.
        for said in [Some(details), None] {
            let again = servers.add(ProviderId::LmStudio, BASE.into(), false, "one", said);
            assert_eq!(again, first);
        }
        // Loaded with another window: it is not.
        let larger = ModelDetails {
            context: 8192,
            ..details
        };
        let changed = servers.add(
            ProviderId::LmStudio,
            BASE.into(),
            false,
            "one",
            Some(larger),
        );
        assert_ne!(changed, first);
    }

    #[test]
    fn another_address_or_a_token_starts_the_server_over() {
        let mut servers = LocalServers::new();
        servers.add(ProviderId::LmStudio, BASE.into(), false, "one", None);
        servers.add(ProviderId::LmStudio, BASE.into(), true, "two", None);
        let config = servers.add_to(None).unwrap();
        let studio = &config["providers"]["lm-studio"];
        // Named, never written.
        assert_eq!(studio["apiKey"], LM_STUDIO_API_KEY_VAR);
        assert!(studio.get("auth").is_none());
        assert_eq!(studio["models"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn an_ollama_address_is_read_the_way_ollama_reads_it() {
        for (address, root) in [
            ("http://127.0.0.1:11434", "http://127.0.0.1:11434/v1"),
            ("http://127.0.0.1:11434/", "http://127.0.0.1:11434/v1"),
            ("127.0.0.1", "http://127.0.0.1:11434/v1"),
            ("0.0.0.0", "http://127.0.0.1:11434/v1"),
            ("0.0.0.0:9000", "http://127.0.0.1:9000/v1"),
            ("localhost:11434", "http://localhost:11434/v1"),
            ("http://[::]:11434", "http://127.0.0.1:11434/v1"),
            ("https://box.local/ollama", "https://box.local/ollama/v1"),
            ("http://127.0.0.1:11434/v1", "http://127.0.0.1:11434/v1"),
        ] {
            assert_eq!(
                api_root(ProviderId::Ollama, address).as_deref(),
                Some(root),
                "{address}"
            );
        }
        assert_eq!(
            api_root(ProviderId::LmStudio, " http://127.0.0.1:1234/v1/ ").as_deref(),
            Some(BASE)
        );
        assert_eq!(api_root(ProviderId::LmStudio, "nonsense"), None);
        assert_eq!(api_root(ProviderId::Ollama, ""), None);
    }

    #[test]
    fn lm_studio_says_the_window_a_model_was_loaded_with() {
        let body = r#"{"data":[
            {"id":"loaded","type":"llm","loaded_context_length":8192,"max_context_length":131072},
            {"id":"eyes","type":"vlm","max_context_length":131072},
            {"id":"small","type":"llm","max_context_length":2048},
            {"id":"silent"}
        ]}"#;
        let of = |id| parse_lmstudio_details(body, id).map(|d| (d.context, d.images));
        assert_eq!(of("loaded"), Some((8192, false)));
        assert_eq!(of("eyes"), Some((CUSTOM_DEFAULT_CONTEXT, true)));
        assert_eq!(of("small"), Some((2048, false)));
        assert_eq!(of("silent"), Some((CUSTOM_DEFAULT_CONTEXT, false)));
        assert_eq!(of("absent"), None);
        assert_eq!(parse_lmstudio_details("not json", "loaded"), None);
    }
}
