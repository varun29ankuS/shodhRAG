//! Persistence of LLM provider API keys in the operating system's credential
//! store (Windows Credential Manager, macOS Keychain, Secret Service on Linux).
//!
//! Keys never touch the webview's storage and are never returned to the
//! frontend; the UI only learns which providers have a key configured.

use keyring::Entry;

/// Provider ids that can hold a stored API key. These are the ids the
/// frontend and `switch_llm_mode` use.
pub const KEY_PROVIDERS: &[&str] = &[
    "openai",
    "anthropic",
    "openrouter",
    "kimi",
    "grok",
    "perplexity",
    "google",
    "baseten",
    "sarvam",
    "custom",
];

/// Returns true when `provider` is a known provider id.
pub fn is_known_provider(provider: &str) -> bool {
    KEY_PROVIDERS.contains(&provider)
}

/// Why the credential store failed, in words. On Linux it is a program of the
/// desktop's, which may not run or may be locked.
fn problem(error: &keyring::Error) -> String {
    match error {
        keyring::Error::PlatformFailure(_) | keyring::Error::NoStorageAccess(_)
            if cfg!(target_os = "linux") =>
        {
            format!(
                "no unlocked keyring was found. Install or unlock GNOME Keyring or KWallet and \
                 try again ({error})"
            )
        }
        other => other.to_string(),
    }
}

/// What to do instead when `provider`'s key cannot be saved, on the systems
/// where that can be for good (Linux without a keyring).
fn instead(provider: &str) -> String {
    ENV_KEY_VARS
        .iter()
        .find(|(id, _)| *id == provider)
        .and_then(|(_, vars)| vars.first())
        .filter(|_| cfg!(target_os = "linux"))
        .map(|var| format!(". Or set {var} before starting Shodh"))
        .unwrap_or_default()
}

fn entry(provider: &str) -> Result<Entry, String> {
    Entry::new(&crate::profile::active().keyring_service(), provider).map_err(|e| {
        format!(
            "Cannot open OS credential store entry for {provider}: {}",
            problem(&e)
        )
    })
}

/// Store `api_key` for `provider` in the OS credential store, replacing any
/// existing value.
pub fn store(provider: &str, api_key: &str) -> Result<(), String> {
    entry(provider)?.set_password(api_key).map_err(|e| {
        format!(
            "Failed to save {provider} API key to the OS credential store: {}{}",
            problem(&e),
            instead(provider)
        )
    })
}

/// Remove the stored key for `provider`. Removing a key that does not exist is
/// not an error.
pub fn remove(provider: &str) -> Result<(), String> {
    match entry(provider)?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(e) => Err(format!(
            "Failed to remove {provider} API key from the OS credential store: {}",
            problem(&e)
        )),
    }
}

/// Load the stored key for `provider`. `Ok(None)` means no key is stored.
pub fn load(provider: &str) -> Result<Option<String>, String> {
    match entry(provider)?.get_password() {
        Ok(key) if key.trim().is_empty() => Ok(None),
        Ok(key) => Ok(Some(key)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(e) => Err(format!(
            "Failed to read {provider} API key from the OS credential store: {}",
            problem(&e)
        )),
    }
}

/// Credential-store user of the audit database key (hex-encoded 256-bit key).
/// Not a provider id: `is_known_provider` rejects it, so the provider
/// commands can never read, overwrite or delete it.
pub const AUDIT_DB_KEY_USER: &str = "audit-db-key";

/// Credential-store user of the phone link's node key (hex-encoded ed25519
/// secret key): the desktop's identity to its paired phones. Not a provider id.
pub const PHONE_NODE_KEY_USER: &str = "phone-link-node-key";

/// Credential-store user of the paired phones (JSON, see `phone_link`). Not a
/// provider id.
pub const PHONE_DEVICES_USER: &str = "phone-link-devices";

/// Load a non-provider secret (e.g. [`AUDIT_DB_KEY_USER`]). `Ok(None)` means
/// none is stored.
pub fn load_secret(user: &str) -> Result<Option<String>, String> {
    match entry(user)?.get_password() {
        Ok(value) if value.trim().is_empty() => Ok(None),
        Ok(value) => Ok(Some(value)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(e) => Err(format!(
            "Failed to read {user} from the OS credential store: {}",
            problem(&e)
        )),
    }
}

/// Store a non-provider secret, replacing any existing value.
pub fn store_secret(user: &str, value: &str) -> Result<(), String> {
    entry(user)?.set_password(value).map_err(|e| {
        format!(
            "Failed to save {user} to the OS credential store: {}",
            problem(&e)
        )
    })
}

/// Remove a non-provider secret. Removing one that does not exist is not an error.
pub fn remove_secret(user: &str) -> Result<(), String> {
    match entry(user)?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(e) => Err(format!(
            "Failed to remove {user} from the OS credential store: {}",
            problem(&e)
        )),
    }
}

/// Load every stored provider key. Providers whose entry cannot be read are
/// logged and skipped so one broken entry does not hide the others.
pub fn load_all() -> Vec<(&'static str, String)> {
    KEY_PROVIDERS
        .iter()
        .filter_map(|provider| match load(provider) {
            Ok(Some(key)) => Some((*provider, key)),
            Ok(None) => None,
            Err(e) => {
                tracing::warn!("{}", e);
                None
            }
        })
        .collect()
}

/// Where provider keys are kept. [`OsVault`] is the OS credential store;
/// tests use an in-memory vault (never the real one).
pub trait KeyVault {
    fn load(&self, provider: &str) -> Result<Option<String>, String>;
    fn store(&self, provider: &str, key: &str) -> Result<(), String>;
}

/// The OS credential store (Windows Credential Manager, macOS Keychain,
/// Secret Service), under this profile's service
/// ([`crate::profile::Profile::keyring_service`]).
pub struct OsVault;

impl KeyVault for OsVault {
    fn load(&self, provider: &str) -> Result<Option<String>, String> {
        load(provider)
    }
    fn store(&self, provider: &str, key: &str) -> Result<(), String> {
        store(provider, key)
    }
}

/// Provider key environment variables, by the key store's provider id.
pub const ENV_KEY_VARS: &[(&str, &[&str])] = &[
    ("openrouter", &["OPENROUTER_API_KEY"]),
    ("anthropic", &["ANTHROPIC_API_KEY"]),
    ("openai", &["OPENAI_API_KEY"]),
    ("google", &["GEMINI_API_KEY", "GOOGLE_API_KEY"]),
    ("grok", &["XAI_API_KEY"]),
    ("sarvam", &["SARVAM_API_KEY"]),
];

/// The first non-empty environment key of `provider`.
pub fn env_key(provider: &str, env: &impl Fn(&str) -> Option<String>) -> Option<String> {
    ENV_KEY_VARS
        .iter()
        .find(|(id, _)| *id == provider)
        .and_then(|(_, vars)| {
            vars.iter().find_map(|var| {
                env(var)
                    .map(|v| v.trim().to_string())
                    .filter(|v| !v.is_empty())
            })
        })
}

/// The environment key of `provider` in this process.
pub fn process_env_key(provider: &str) -> Option<String> {
    env_key(provider, &|var| std::env::var(var).ok())
}

/// The name of the first environment variable that holds a non-empty key
/// for `provider` (the one [`env_key`] reads), e.g. `OPENROUTER_API_KEY`.
pub fn env_key_var(provider: &str, env: &impl Fn(&str) -> Option<String>) -> Option<&'static str> {
    ENV_KEY_VARS
        .iter()
        .find(|(id, _)| *id == provider)
        .and_then(|(_, vars)| {
            vars.iter()
                .copied()
                .find(|var| env(var).is_some_and(|v| !v.trim().is_empty()))
        })
}

/// [`env_key_var`] in this process.
pub fn process_env_key_var(provider: &str) -> Option<&'static str> {
    env_key_var(provider, &|var| std::env::var(var).ok())
}

/// Where the key in use comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyOrigin {
    /// Saved in the app (the OS credential store).
    Saved,
    /// A provider environment variable such as `OPENROUTER_API_KEY`.
    Environment,
}

impl KeyOrigin {
    pub fn as_str(self) -> &'static str {
        match self {
            KeyOrigin::Saved => "vault",
            KeyOrigin::Environment => "environment",
        }
    }
}

/// The key to use: a key saved in the app wins over an environment
/// variable, so the key the person pastes (and the app verifies) is the
/// one sent. The environment is the fallback when nothing is saved.
pub fn choose_key(saved: Option<String>, env: Option<String>) -> Option<(String, KeyOrigin)> {
    let non_empty = |v: Option<String>| v.map(|k| k.trim().to_string()).filter(|k| !k.is_empty());
    non_empty(saved)
        .map(|k| (k, KeyOrigin::Saved))
        .or_else(|| non_empty(env).map(|k| (k, KeyOrigin::Environment)))
}

/// One-time copy of provider keys found in the environment
/// (`OPENROUTER_API_KEY`, …) into the vault, so the app keeps them after
/// the variables are gone. A key already in the vault is never replaced.
/// Returns the providers whose key was copied. At run time a saved key
/// wins over the environment ([`choose_key`]); the caller records that the
/// migration ran so a key the person removes is not copied back.
pub fn migrate_env_keys(
    vault: &impl KeyVault,
    env: impl Fn(&str) -> Option<String>,
) -> Result<Vec<&'static str>, String> {
    let mut copied = Vec::new();
    let mut failures = Vec::new();
    for (provider, _) in ENV_KEY_VARS {
        let Some(key) = env_key(provider, &env) else {
            continue;
        };
        match vault.load(provider) {
            Ok(Some(_)) => continue,
            Ok(None) => match vault.store(provider, &key) {
                Ok(()) => copied.push(*provider),
                Err(e) => failures.push(e),
            },
            Err(e) => failures.push(e),
        }
    }
    if failures.is_empty() {
        Ok(copied)
    } else {
        Err(failures.join("; "))
    }
}

#[cfg(test)]
pub(crate) mod test_vault {
    use super::KeyVault;
    use std::collections::HashMap;
    use std::sync::Mutex;

    /// An in-memory vault for tests.
    #[derive(Default)]
    pub struct MemoryVault {
        pub keys: Mutex<HashMap<String, String>>,
        pub fail_store: bool,
    }

    impl KeyVault for MemoryVault {
        fn load(&self, provider: &str) -> Result<Option<String>, String> {
            Ok(self
                .keys
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(provider)
                .cloned())
        }
        fn store(&self, provider: &str, key: &str) -> Result<(), String> {
            if self.fail_store {
                return Err(format!("store refused for {provider}"));
            }
            self.keys
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(provider.to_string(), key.to_string());
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_vault::MemoryVault;
    use super::*;

    fn env(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
        move |name| {
            pairs
                .iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| v.to_string())
        }
    }

    #[test]
    fn environment_keys_are_copied_once_and_never_replace_a_stored_key() {
        let vault = MemoryVault::default();
        vault.store("openai", "sk-proj-stored").unwrap();
        let copied = migrate_env_keys(
            &vault,
            env(&[
                ("OPENROUTER_API_KEY", " sk-or-env "),
                ("OPENAI_API_KEY", "sk-proj-env"),
                ("GOOGLE_API_KEY", "AIza-env"),
                ("XAI_API_KEY", "  "),
            ]),
        )
        .unwrap();
        assert_eq!(copied, vec!["openrouter", "google"]);
        assert_eq!(
            vault.load("openrouter").unwrap().as_deref(),
            Some("sk-or-env")
        );
        assert_eq!(
            vault.load("openai").unwrap().as_deref(),
            Some("sk-proj-stored"),
            "a stored key is kept"
        );
        assert_eq!(vault.load("google").unwrap().as_deref(), Some("AIza-env"));
        assert_eq!(
            vault.load("grok").unwrap(),
            None,
            "blank values are ignored"
        );
        // A second run copies nothing new.
        assert!(
            migrate_env_keys(&vault, env(&[("OPENROUTER_API_KEY", "sk-or-env")]))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn the_environment_variable_in_use_is_named() {
        let google = env(&[("GEMINI_API_KEY", " "), ("GOOGLE_API_KEY", "AIza-env")]);
        assert_eq!(env_key_var("google", &google), Some("GOOGLE_API_KEY"));
        assert_eq!(env_key_var("openrouter", &google), None);
        assert_eq!(
            env_key_var("openrouter", &env(&[("OPENROUTER_API_KEY", "sk-or-env")])),
            Some("OPENROUTER_API_KEY")
        );
    }

    #[test]
    fn a_vault_failure_is_reported() {
        let vault = MemoryVault {
            fail_store: true,
            ..MemoryVault::default()
        };
        let err =
            migrate_env_keys(&vault, env(&[("OPENROUTER_API_KEY", "sk-or-secret")])).unwrap_err();
        assert!(err.contains("openrouter"));
        assert!(!err.contains("sk-or-secret"), "never the key");
    }

    #[test]
    fn environment_keys_are_read_in_order() {
        let e = env(&[("GEMINI_API_KEY", "g1"), ("GOOGLE_API_KEY", "g2")]);
        assert_eq!(env_key("google", &e).as_deref(), Some("g1"));
        assert_eq!(env_key("openai", &e), None);
        for (provider, _) in ENV_KEY_VARS {
            assert!(is_known_provider(provider));
        }
    }

    #[test]
    fn a_saved_key_wins_over_the_environment() {
        assert_eq!(
            choose_key(Some("sk-or-saved".into()), Some("sk-or-env".into())),
            Some(("sk-or-saved".to_string(), KeyOrigin::Saved)),
            "a key pasted in the app is the one used, even with a stale variable set"
        );
        assert_eq!(
            choose_key(None, Some(" sk-or-env ".into())),
            Some(("sk-or-env".to_string(), KeyOrigin::Environment))
        );
        assert_eq!(
            choose_key(Some("  ".into()), Some("sk-or-env".into())),
            Some(("sk-or-env".to_string(), KeyOrigin::Environment)),
            "a blank saved key does not hide the environment"
        );
        assert_eq!(choose_key(None, Some(String::new())), None);
        assert_eq!(KeyOrigin::Saved.as_str(), "vault");
        assert_eq!(KeyOrigin::Environment.as_str(), "environment");
    }

    #[test]
    fn provider_ids_are_unique_and_known() {
        for (i, provider) in KEY_PROVIDERS.iter().enumerate() {
            assert!(is_known_provider(provider));
            assert!(!KEY_PROVIDERS[i + 1..].contains(provider));
        }
        assert!(!is_known_provider("ollama"));
        assert!(!is_known_provider(""));
        assert!(!is_known_provider(AUDIT_DB_KEY_USER));
        assert!(!is_known_provider(PHONE_NODE_KEY_USER));
        assert!(!is_known_provider(PHONE_DEVICES_USER));
    }
}
