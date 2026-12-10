//! The sign-ins Shodh no longer offers (GitHub Copilot and the Google Gemini CLI
//! sign-in, removed in 0.0.12), and the one-time move off them.
//!
//! A settings file written by an earlier version may name them anywhere a provider
//! is stored: the chosen model, the backup model, the recent and starred models, the
//! provider order, a base URL, an endpoint, and the automations' model. [`strip_models`]
//! and [`take_model`] remove those mentions from the file's JSON before it is read, so
//! the file always loads and nothing else in it changes, and record what they removed
//! in [`RetiredSignIns`]. The settings keep that record until the app has said what
//! changed: at launch the chosen model moves to [`replacement`], the Inbox says what
//! was removed and where answers go now, and the accounts stored for the removed
//! sign-ins are deleted (`omp_auth::forget_accounts`). Then the record is marked done
//! ([`RetiredSignIns::finished`]) and nothing runs again.
//!
//! Pure: no I/O.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::model_catalog::{ModelRef, ProviderId};
use super::model_choice::ModelPrefs;

/// A sign-in Shodh no longer offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetiredSignIn {
    /// Its provider id in the settings files of earlier versions.
    pub id: &'static str,
    /// Its name, as earlier versions showed it.
    pub label: &'static str,
    /// The runtime's (omp) provider id its accounts are stored under.
    pub omp_provider: &'static str,
}

/// The removed sign-ins.
pub const RETIRED: [RetiredSignIn; 2] = [
    RetiredSignIn {
        id: "copilot-sub",
        label: "GitHub Copilot",
        omp_provider: "github-copilot",
    },
    RetiredSignIn {
        id: "gemini-sub",
        label: "Google Gemini",
        omp_provider: "google-gemini-cli",
    },
];

/// The removed sign-in with the settings id `id`.
pub fn by_id(id: &str) -> Option<&'static RetiredSignIn> {
    RETIRED.iter().find(|r| r.id == id)
}

/// The removed sign-in whose accounts the runtime keeps under `omp_provider`.
pub fn by_omp_provider(omp_provider: &str) -> Option<&'static RetiredSignIn> {
    RETIRED.iter().find(|r| r.omp_provider == omp_provider)
}

/// A model as the settings named it: its provider id and model id, as text, so a
/// provider this version does not know never makes the record unreadable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NamedModel {
    pub provider: String,
    pub model: String,
}

impl NamedModel {
    pub fn of(model: &ModelRef) -> Self {
        Self {
            provider: model.provider.as_str().to_string(),
            model: model.model.clone(),
        }
    }

    /// The model, when its provider is one this version offers.
    pub fn model_ref(&self) -> Option<ModelRef> {
        ProviderId::parse(&self.provider)
            .filter(|p| p.as_str() == self.provider)
            .map(|p| ModelRef::new(p, self.model.clone()))
    }
}

/// What removing the sign-ins found in the settings, kept in them (`retiredSignIns`)
/// until the app has told the person and removed the stored accounts.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RetiredSignIns {
    /// The removed sign-ins the settings named anywhere (settings ids, such as
    /// `copilot-sub`), in the order found.
    pub providers: Vec<String>,
    /// The chosen model, when it was on one of them.
    pub chosen: Option<NamedModel>,
    /// The automations' model, when it was on one of them (automations then run
    /// with the chat's model, their default).
    pub automations: Option<NamedModel>,
    /// The chosen model was moved at launch (to `moved_to`, or to none).
    pub moved: bool,
    /// Where the chosen model was moved: `None` when nothing of the person's own
    /// could answer, and they choose.
    pub moved_to: Option<NamedModel>,
    /// The launch step ran: the Inbox said what changed and the stored accounts
    /// were removed. It does not run again unless a removed sign-in shows up again.
    pub done: bool,
}

impl RetiredSignIns {
    /// Something removed is still to be told.
    pub fn pending(&self) -> bool {
        !self.providers.is_empty() || self.chosen.is_some() || self.automations.is_some()
    }

    /// The launch step is to run: it never ran, or something was removed since.
    pub fn due(&self) -> bool {
        !self.done || self.pending()
    }

    /// The chosen model was on a removed sign-in and is still to be moved.
    pub fn chosen_to_move(&self) -> bool {
        self.chosen.is_some() && !self.moved
    }

    /// Record that the settings named the removed sign-in `id`.
    pub fn note(&mut self, id: &str) {
        if !self.providers.iter().any(|p| p == id) {
            self.providers.push(id.to_string());
        }
    }

    /// The person was told and the accounts are removed: the record is cleared and
    /// marked done.
    pub fn finished(&mut self) {
        *self = RetiredSignIns {
            done: true,
            ..RetiredSignIns::default()
        };
    }
}

/// The removed sign-in a stored model or address (`{"provider": …}`) is on.
fn retired_provider_of(value: &Value) -> Option<&'static RetiredSignIn> {
    value.get("provider")?.as_str().and_then(by_id)
}

/// Removes a stored model (a `ModelRef`'s JSON) on a removed sign-in: `value`
/// becomes null and the model is returned as stored. Anything else is left as it is.
pub fn take_model(value: &mut Value, found: &mut RetiredSignIns) -> Option<NamedModel> {
    let retired = retired_provider_of(value)?;
    let model = value
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    found.note(retired.id);
    *value = Value::Null;
    Some(NamedModel {
        provider: retired.id.to_string(),
        model,
    })
}

/// Removes every mention of a removed sign-in from the stored model settings
/// (`models`: the JSON of [`ModelPrefs`]): the chosen and backup models, the recent
/// and starred models, the provider order, base URLs and endpoints. The chosen model
/// is recorded in `found` (it is moved at launch); every removed sign-in is noted.
/// Everything else is left exactly as stored.
pub fn strip_models(models: &mut Value, found: &mut RetiredSignIns) {
    let Some(map) = models.as_object_mut() else {
        return;
    };
    if let Some(chosen) = map.get_mut("chosen") {
        if let Some(model) = take_model(chosen, found) {
            found.chosen = Some(model);
        }
    }
    if let Some(fallback) = map.get_mut("fallback") {
        take_model(fallback, found);
    }
    for key in ["recent", "favourites", "baseUrls", "endpoints"] {
        if let Some(Value::Array(items)) = map.get_mut(key) {
            items.retain(|item| match retired_provider_of(item) {
                Some(retired) => {
                    found.note(retired.id);
                    false
                }
                None => true,
            });
        }
    }
    if let Some(Value::Array(order)) = map.get_mut("providerOrder") {
        order.retain(|id| match id.as_str().and_then(by_id) {
            Some(retired) => {
                found.note(retired.id);
                false
            }
            None => true,
        });
    }
}

/// Billed per token: an API key or an endpoint, except OpenRouter's free models.
fn billed(model: &ModelRef) -> bool {
    model.provider.bills_per_token() && model.quota_pool() != "openrouter:free"
}

/// The model that answers instead of a chosen model on a removed sign-in, from the
/// person's own list only:
/// 1. their backup model (`prefs.fallback`), when it can answer now;
/// 2. else the first model of their pick's list (`pick_chain`, resolved from the
///    providers `connected` now) that can answer and is not billed per token;
/// 3. else none: the person chooses. A model billed per token is never chosen for
///    them unless they made it their backup themselves.
///
/// In Local-only mode only a model on this computer qualifies.
pub fn replacement(
    prefs: &ModelPrefs,
    connected: &[ProviderId],
    pick_chain: &[ModelRef],
    local_only: bool,
) -> Option<ModelRef> {
    let can_answer = |m: &ModelRef| {
        connected.contains(&m.provider)
            && m.provider.works_with_agent()
            && (!local_only || prefs.is_on_device(m.provider))
    };
    if let Some(backup) = prefs.fallback.as_ref().filter(|m| can_answer(m)) {
        return Some(backup.clone());
    }
    pick_chain
        .iter()
        .find(|m| can_answer(m) && !billed(m))
        .cloned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The `models` section as 0.0.11 wrote it (`ModelPrefs` of v0.0.11): Copilot chosen
    /// from Best quality, a Gemini backup, both in the recent, starred and order lists,
    /// and an OpenAI base URL (retired by #226, kept until launch).
    fn models_0_0_11() -> Value {
        json!({
            "chosen": { "provider": "copilot-sub", "model": "gpt-5.5" },
            "fallback": { "provider": "gemini-sub", "model": "gemini-3-flash-preview" },
            "alwaysFallBack": true,
            "allowPaidBackups": false,
            "stealthAccepted": ["openrouter/sonoma-sky-alpha"],
            "recent": [
                { "provider": "copilot-sub", "model": "gpt-5.5" },
                { "provider": "claude-sub", "model": "claude-opus-5-5" },
                { "provider": "gemini-sub", "model": "gemini-3.1-pro-preview" },
                { "provider": "openrouter", "model": "nvidia/nemotron-3-super-120b-a12b:free" }
            ],
            "favourites": [
                { "provider": "gemini-sub", "model": "gemini-2.5-pro" },
                { "provider": "anthropic", "model": "claude-sonnet-5-5" }
            ],
            "pick": "best",
            "providerOrder": ["copilot-sub", "claude-sub", "gemini-sub", "anthropic"],
            "baseUrls": [{ "provider": "openai", "url": "https://gw.example.com/v1" }],
            "envKeysMigrated": true
        })
    }

    #[test]
    fn every_mention_is_removed_and_the_rest_is_kept_as_stored() {
        let mut models = models_0_0_11();
        // The record the strict reader would refuse: proof the fixture is the old schema.
        assert!(serde_json::from_value::<ModelPrefs>(models.clone()).is_err());
        let mut found = RetiredSignIns::default();
        strip_models(&mut models, &mut found);

        assert_eq!(found.providers, ["copilot-sub", "gemini-sub"]);
        assert_eq!(
            found.chosen,
            Some(NamedModel {
                provider: "copilot-sub".into(),
                model: "gpt-5.5".into()
            })
        );
        assert!(found.chosen_to_move() && found.pending() && found.due());

        let prefs: ModelPrefs = serde_json::from_value(models).expect("loads once stripped");
        assert_eq!(prefs.chosen, None);
        assert_eq!(prefs.fallback, None);
        assert_eq!(
            prefs.recent,
            [
                ModelRef::new(ProviderId::ClaudeSub, "claude-opus-5-5"),
                ModelRef::new(
                    ProviderId::OpenRouter,
                    "nvidia/nemotron-3-super-120b-a12b:free"
                ),
            ]
        );
        assert_eq!(
            prefs.favourites,
            [ModelRef::new(ProviderId::Anthropic, "claude-sonnet-5-5")]
        );
        assert_eq!(
            prefs.provider_order,
            [ProviderId::ClaudeSub, ProviderId::Anthropic]
        );
        // Untouched: the other settings, and #226's retired base URL (its own launch step).
        assert!(prefs.always_fall_back);
        assert_eq!(prefs.stealth_accepted, ["openrouter/sonoma-sky-alpha"]);
        assert_eq!(prefs.pick, Some(super::super::model_picks::Pick::Best));
        assert!(prefs.env_keys_migrated);
        assert_eq!(prefs.clone().sanitized().retired_base_urls().len(), 1);
    }

    #[test]
    fn stripping_again_finds_nothing_new() {
        let mut models = models_0_0_11();
        let mut found = RetiredSignIns::default();
        strip_models(&mut models, &mut found);
        let once = models.clone();
        let recorded = found.clone();
        strip_models(&mut models, &mut found);
        assert_eq!(models, once);
        assert_eq!(found, recorded);
    }

    #[test]
    fn other_stored_shapes_are_left_alone() {
        let mut found = RetiredSignIns::default();
        for mut value in [
            json!(null),
            json!([]),
            json!("copilot-sub"),
            json!({ "chosen": null, "recent": "not a list", "providerOrder": [1, "openai"] }),
        ] {
            let before = value.clone();
            strip_models(&mut value, &mut found);
            assert_eq!(value, before);
        }
        assert!(!found.pending());

        let mut current = json!({ "provider": "antigravity-sub", "model": "gemini-3.1-pro" });
        assert_eq!(take_model(&mut current, &mut found), None);
        assert_eq!(current["provider"], "antigravity-sub");

        let mut automations = json!({ "provider": "gemini-sub", "model": "gemini-2.5-flash" });
        let taken = take_model(&mut automations, &mut found).unwrap();
        assert_eq!(taken.model, "gemini-2.5-flash");
        assert_eq!(automations, Value::Null);
        assert_eq!(found.providers, ["gemini-sub"]);
    }

    #[test]
    fn the_record_is_done_once_told() {
        let mut found = RetiredSignIns::default();
        assert!(found.due() && !found.pending(), "a new profile checks once");
        found.note("copilot-sub");
        found.note("copilot-sub");
        assert_eq!(found.providers, ["copilot-sub"]);
        found.finished();
        assert_eq!(
            found,
            RetiredSignIns {
                done: true,
                ..RetiredSignIns::default()
            }
        );
        assert!(!found.due());
        // A removed sign-in found again (a file edited by hand) is told again.
        found.note("gemini-sub");
        assert!(found.due());
        // A provider this version does not know never makes the record unreadable.
        let later: RetiredSignIns = serde_json::from_value(
            json!({ "movedTo": { "provider": "later-sub", "model": "x" }, "moved": true }),
        )
        .unwrap();
        assert_eq!(later.moved_to.and_then(|m| m.model_ref()), None);
    }

    #[test]
    fn the_retired_ids_are_never_offered_again() {
        for retired in RETIRED {
            assert_eq!(ProviderId::parse(retired.id), None, "{}", retired.id);
            assert_eq!(by_id(retired.id), Some(&retired));
            assert_eq!(by_omp_provider(retired.omp_provider), Some(&retired));
            assert!(super::super::omp_auth::RETIRED_OMP_PROVIDERS.contains(&retired.omp_provider));
        }
        let named = NamedModel::of(&ModelRef::new(ProviderId::AntigravitySub, "gemini-3.1-pro"));
        assert_eq!(named.provider, "antigravity-sub");
        assert_eq!(
            named.model_ref(),
            Some(ModelRef::new(ProviderId::AntigravitySub, "gemini-3.1-pro"))
        );
        let gone = NamedModel {
            provider: "copilot-sub".into(),
            model: "gpt-5.5".into(),
        };
        assert_eq!(gone.model_ref(), None);
    }

    fn sub(id: &str) -> ModelRef {
        ModelRef::new(ProviderId::ClaudeSub, id)
    }

    #[test]
    fn the_replacement_comes_from_the_persons_own_list() {
        let opus = sub("claude-opus-5-5");
        let key = ModelRef::new(ProviderId::Anthropic, "claude-opus-5-5");
        let free = ModelRef::new(
            ProviderId::OpenRouter,
            "nvidia/nemotron-3-super-120b-a12b:free",
        );
        let lm = ModelRef::new(ProviderId::LmStudio, "qwen3-8b");
        let backup = ModelPrefs {
            fallback: Some(key.clone()),
            ..ModelPrefs::default()
        };
        let no_backup = ModelPrefs::default();
        let all = [
            ProviderId::ClaudeSub,
            ProviderId::Anthropic,
            ProviderId::OpenRouter,
            ProviderId::LmStudio,
        ];

        // 1. Their backup, even billed per token: they chose it themselves.
        assert_eq!(
            replacement(&backup, &all, &[opus.clone()], false),
            Some(key.clone())
        );
        // ... only when it can answer now.
        assert_eq!(
            replacement(&backup, &[ProviderId::ClaudeSub], &[opus.clone()], false),
            Some(opus.clone())
        );
        // 2. Their pick's list, skipping a model billed per token.
        assert_eq!(
            replacement(&no_backup, &all, &[key.clone(), opus.clone()], false),
            Some(opus.clone())
        );
        assert_eq!(
            replacement(&no_backup, &all, &[key.clone(), free.clone()], false),
            Some(free.clone()),
            "OpenRouter's free models are not billed"
        );
        // 3. Otherwise none: never a paid provider picked for them.
        assert_eq!(replacement(&no_backup, &all, &[key.clone()], false), None);
        assert_eq!(replacement(&no_backup, &all, &[], false), None);
        assert_eq!(
            replacement(&no_backup, &[ProviderId::Anthropic], &[opus.clone()], false),
            None,
            "a model that cannot answer now is skipped"
        );
        // Local-only: only a model on this computer.
        assert_eq!(
            replacement(&backup, &all, &[opus.clone(), lm.clone()], true),
            Some(lm.clone())
        );
        assert_eq!(replacement(&no_backup, &all, &[opus], true), None);
        // Ollama does not work through the agent.
        let ollama = ModelRef::new(ProviderId::Ollama, "qwen3:4b");
        assert_eq!(
            replacement(&no_backup, &[ProviderId::Ollama], &[ollama], false),
            None
        );
    }
}
