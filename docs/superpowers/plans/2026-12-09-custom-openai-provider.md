# Custom OpenAI-compatible provider (and a Sarvam card): plan

Date: 2026-12-09. Base: `origin/master` at 847aed46. Runtime: omp 18.4.10.
Status: plan only, for review. Nothing here is implemented.

Line references are to `origin/master` at 847aed46. omp references are to the
`v18.4.10` tag of github.com/can1357/oh-my-pi (commit cb0d5295).

## 0. Summary

Two new providers share one implementation:

- **Sarvam**: the address `https://api.sarvam.ai/v2` is fixed. The user pastes a
  key and picks a model.
- **OpenAI-compatible** (vLLM, gateways): the user enters an address, an optional
  key and an optional name.

Both reach the agent through omp's documented custom-provider config
(`models.yml`, `api: openai-completions`). The key goes to omp only as an
environment variable that `models.yml` names, so it is never written to disk.
The in-process path reuses the existing `ApiProvider::Custom { endpoint }`.

The split is two PRs (backend, then UI), plus two separate follow-ups:

- the existing OpenAI/OpenRouter base-URL overrides, which do nothing today
  (section 10);
- the sign-in change (section 11).

## 1. What exists today (verified)

| Fact | Evidence |
|---|---|
| A pasted OpenAI key is checked only against `https://api.openai.com/v1/models`. | `crates/shodh-rag/src/harness/catalog_fetch.rs:230` (`key_check`), `:496-554` (`check_key`), `:558-579` (`verify_key`) |
| `KeyCheck.url` is `&'static str`, so a URL the user chose cannot be used. | `catalog_fetch.rs:210-217` |
| 400/401/403 map to `Rejected`; any other status, 404 included, maps to `Unreachable`. | `catalog_fetch.rs:457-467` |
| LM Studio detection probes loopback addresses only. | `crates/shodh-rag/src/harness/lmstudio.rs:196` |
| `ProviderId` is a `Copy` enum. Locality is fixed per variant: `is_local()` is true only for `Local` kind. | `crates/shodh-rag/src/harness/model_catalog.rs:19-47`, `:125-134`, `:204-206` |
| `ApiProvider::Custom { endpoint }` exists. The in-process client posts to `endpoint` as-is (a full `/chat/completions` URL). Nothing in the app selects it; only a test in `memory_learn.rs` builds one. omp `mapping()` refuses it. | `crates/shodh-rag/src/llm/mod.rs:92-94`; `crates/shodh-rag/src/llm/simple_external.rs:114`, `:252`, `:438`; `app/src-tauri/src/memory_learn.rs:1717`; `crates/shodh-rag/src/harness/model.rs:149`, `:169` |
| Advanced base-URL overrides become runtime environment variables. | `crates/shodh-rag/src/harness/model_choice.rs:71-80`; `app/src-tauri/src/agent_session_commands.rs:2088-2101` |
| Plain `http` is allowed only for loopback. | `model_choice.rs:95-113` (uses `catalog_fetch::is_loopback_url`, `:145-158`) |
| Local-only is enforced in seven places: two match on omp provider-id strings, the rest use the per-variant `ProviderId::is_local()`. | `agent_session_commands.rs:2128-2132` (`is_cloud(model_arg)`, `crates/shodh-rag/src/audit/payload.rs:57-68`); `model_choice.rs:328`; `app/src-tauri/src/model_fallback.rs:305`; `crates/shodh-rag/src/harness/model_fallback/resolve.rs:242`, `:264`; `model_catalog.rs:617`; `model_picks.rs:240`, `:254`, `:372`; `app/src-tauri/src/research_commands.rs:495` |
| omp runs with an isolated home. `PI_CODING_AGENT_DIR` is `<app data>/omp/home/.omp/agent`, shared by every key-based session. The environment is cleared; `OmpModel.env` carries the credentials. | `crates/shodh-rag/src/harness/sidecar.rs:449`, `:764-823` (`:806-811`), `:1051-1062` |
| Each session's last `--config` disables every omp provider except its own. | `sidecar.rs:115-195`, `:709-717`, `:925` |
| A session is reused only while its model fingerprint (the model plus every environment value) is unchanged. | `agent_session_commands.rs:822-834`, `:2176-2183` |
| Keys live in the OS credential store under `KEY_PROVIDERS` ids. Other secrets use `store_secret`. | `app/src-tauri/src/api_key_store.rs:11-20`, `:90`; LM Studio token: `app/src-tauri/src/connect_commands.rs:672-694` |
| Direct (non-agent) calls such as tables and memory learning build `SimpleExternalProvider::new(provider.api_provider(), key, model)`. | `model_fallback.rs:292-350` (`:329-333`) |
| The in-process OpenAI SSE parser reads `choices[0]` through serde_json indexing, so a usage-only chunk with empty `choices` is harmless. | `crates/shodh-rag/src/llm/failure.rs:383` |
| Settings → Model → Connect has three rows (subscriptions, API key, run locally). "Model by id" is in Advanced and lists every connected provider. | `app/src/features/modelPicker/ConnectPanel.tsx:74-197`; `AdvancedModelSettings.tsx:88-128` |
| The phone never chooses a model. It only forwards an optional `model_override` (a `ModelRef`). | `app/src-tauri/src/phone_link.rs:790`; no provider or model code in `mobile/src` |

### Side finding (not part of this work)

The OpenAI and OpenRouter base-URL overrides in Advanced do nothing in omp
18.4.10:

- All 64 bundled `openai` chat models are `openai-responses` and carry
  `baseUrl: https://api.openai.com/v1` (`packages/catalog/src/models.json`).
- `resolveOpenAIRequestSetup` starts from `model.baseUrl`
  (`packages/ai/src/providers/openai-shared.ts:243`). It falls back to
  `OPENAI_BASE_URL` only when no base URL is set and a `defaultBaseUrl` is
  passed (`:330-331`). The Responses provider passes none
  (`packages/ai/src/providers/openai-responses.ts:484-492`).
- `OPENROUTER_BASE_URL` is read only by the memory backend
  (`packages/mnemopi/src/config.ts:91`), which Shodh turns off.

So the setting is saved and shown, but requests still go to the provider's own
host. This is also why the brief's question has an answer: the `openai`
provider calls `/responses`, not `/chat/completions`. See section 10.

## 2. Model and storage

### Decision: two fixed provider ids, one implementation

Add two `ProviderId` variants, `Custom` (`"custom"`) and `Sarvam` (`"sarvam"`),
with `ProviderKind::Endpoint`. Everything else is shared, in a new module
`crates/shodh-rag/src/harness/endpoint.rs`:

- URL rules, model listing, the key check and the `models.yml` block;
- the in-process `ApiProvider`;
- the locality decision.

The only differences between the two:

| | Sarvam | Custom |
|---|---|---|
| Address | `SARVAM_BASE_URL` (const) | stored |
| Label | "Sarvam" | "OpenAI-compatible" (the saved name is shown in the UI) |
| omp id | `shodh-sarvam` | `shodh-custom` |
| Key | required | optional (keyless vLLM) |

This is the smallest design in which the Sarvam card and a generic endpoint can
both be connected. With a single slot, connecting Sarvam would silently
disconnect the user's vLLM; see decision D1. It is one code path, not a second
provider implementation.

- The omp ids are prefixed with `shodh-`. They are not in `OMP_MODEL_PROVIDERS`
  (`sidecar.rs:115`), they cannot collide with a built-in omp provider added
  later (omp already has `local` and `vllm`), and they pass the filename filter
  of `provider_overlay` (`sidecar.rs:497-503`).
- `ProviderId::ALL` grows to 13. `KEYED` (`model_catalog.rs:74`) does **not**
  change: key-prefix detection must never guess an endpoint.
- Add `ProviderId::ENDPOINTS = [Custom, Sarvam]`.
- **The compiler will not catch everything.** Five `ProviderId` methods end in
  a wildcard arm, so a new variant compiles silently into a wrong value:

  | Method | Wildcard arm | What a new variant silently gets |
  |---|---|---|
  | `api_provider()` | `model_catalog.rs:165-167`, `sub => …unwrap_or(Claude)` | sent as a Claude Pro/Max sign-in |
  | `api_provider_omp_id()` | `:196-199` | `"anthropic"` (used for the cooling model string, `agent_session_commands.rs:2022`) |
  | `label()` | `:118-121` | `"Subscription"` |
  | `kind()` | `:132`, `_ => ApiKey` | `ApiKey` |
  | `from_api()` | `:181`, `_ => None` | `None`, so `configured_model()` and `answer_provider` (`agent_session_commands.rs:2135`) lose the endpoint |

  PR 1 makes all five exhaustive: no `_` and no `sub =>` arms. A test loops over
  `ProviderId::ALL` and checks, for every variant, that `from_api(api_provider())`
  round-trips (through the endpoint resolver for endpoint ids), that
  `api_provider_omp_id()` agrees with the `mapping()` omp id, and that
  `label()` is not `"Subscription"` unless `kind()` is `Subscription`.
- **Keys must not depend on `needs_key()`.** `needs_key()` is
  `kind() == ApiKey`, so it is false for `ProviderKind::Endpoint`. Three key
  lookups are gated on it:
  - `model_fallback.rs:313`: direct calls would send an empty key, and Sarvam
    answers 403;
  - `mode_for` (`model_picker_commands.rs:233`): the key never enters `LLMMode`;
  - `check_selection` (`model_choice.rs:335`): it reports `NotConnected`, not
    `MissingKey`.

  Add `key_for(provider, endpoint) -> Result<Option<String>, MissingKey>`. It
  knows `key_required`: Sarvam must have a key, and keyless Custom gets `None`.
  Use it at all three sites. `needs_key()` keeps its meaning (a pasted API-key
  provider) for the paste-key UI.

### Settings (`ModelPrefs`, `model_choice.rs:24-59`)

```rust
/// A connected OpenAI-compatible endpoint (no key here: keys stay in the OS credential store).
pub struct Endpoint {
    pub provider: ProviderId,            // Custom | Sarvam
    pub url: String,                     // checked; for Sarvam always SARVAM_BASE_URL
    pub name: Option<String>,            // Custom only, <= 40 chars, shown in the UI
    pub models: Vec<EndpointModel>,      // last listing, server order, <= 500
    pub by_id: Vec<String>,              // models added by id, <= 40
    pub listed: ListState,               // Listed { at_ms } | NoList (404/405 on /models)
    pub key_required: bool,              // false only for a keyless Custom endpoint
}
pub struct EndpointModel {
    pub id: String,
    pub context: Option<u32>,
    pub max_output: Option<u32>,
    pub access: Option<String>,
}
```

- Add `ModelPrefs.endpoints: Vec<Endpoint>`, with at most one entry per
  provider.
- `sanitized()` drops entries with a bad URL, bad ids or a duplicate provider.
- Old settings files read without the field (`default`).
- Downgrade risk: an older app version fails to parse a saved `"custom"` or
  `"sarvam"` `ModelRef`. Use the lenient `deserialize_with` pattern already in
  `app/src-tauri/src/app_settings.rs:115`, `:119`, `:537` for the `ModelRef`
  lists. That is needed anyway for section 11.

### Keys

- Add `"custom"` and `"sarvam"` to `KEY_PROVIDERS` (`api_key_store.rs:11`). They
  then load into `LLMState.api_keys` and reach `provider_key()`
  (`app/src-tauri/src/model_picker_commands.rs:180-185`) like any other key.
- Add `("sarvam", ["SARVAM_API_KEY"])` to `ENV_KEY_VARS` (`api_key_store.rs:144`);
  Sarvam's own docs use that name. Custom has no environment variable.
- The key is never in settings, never logged, never audited:
  `audit_payload::api_key_change` records only the id.

### Connected

A provider counts as connected when its `Endpoint` exists and either a key is
saved or `key_required` is false. Wire this into `keyed_providers` /
`connected_providers` (`model_picker_commands.rs:188-204`).

## 3. Address and key check

### Address rules

Factor `check_base_url` (`model_choice.rs:95-113`) into
`check_endpoint_url(url)`, which no longer depends on `base_url_var`:

- https, or plain http only to `localhost` or a numeric address on this
  computer or a private network (127/8, ::1, 10/8, 172.16/12, 192.168/16,
  fc00::/7). A host name always needs https (decided in D5; no DNS lookup);
- no credentials, query or fragment;
- at most 300 characters.

Normalising a pasted address:

- trim it and drop trailing `/`;
- drop a trailing `/chat/completions` or `/models` (people paste those);
- never add `/v1`. Sarvam is `/v2`, and omp's `injectV1` default is exactly the
  trap to avoid.

### The check

Turn `KeyCheck.url` into `Cow<'static, str>`. For endpoints:

```
GET {base}/models
Accept: application/json
Authorization: Bearer <key>      (only when a key is given)
```

The client is the same as `check_key` today: no redirects (`catalog_fetch.rs:516`),
12 s timeout, the body read to at most 16 KiB for errors. For the list itself,
read up to `MAX_LIST_BYTES` via a variant of `get_bounded` that keeps the
header.

### Outcomes

The UI states come from these outcomes (section 6). `EndpointCheck` is a new
enum in `endpoint.rs`.

| Answer | Outcome | Saved? |
|---|---|---|
| 200 with a parsable list | `Listed(models)` (empty → `NoModels`) | yes |
| 401 or 403 (Sarvam's bad key is 403 `invalid_api_key_error`) | `Rejected { status, message }` via `provider_message` (key-echo scrubbing, `catalog_fetch.rs:362-404`) | no |
| 402, or 429 / 403 classified as a quota | `Limited` (the key is right) | yes |
| 404 or 405 | `NoList`: "Connected. Add a model by id." | yes, unverified (D3) |
| 200 that is not an OpenAI list (HTML, a login page) | `NotOpenAi`: "That address isn't an OpenAI-compatible API." | no |
| 3xx | `Redirect`: "The server redirected. Enter the final address." | no |
| connect error or timeout | `Unreachable { message }` | no |
| 5xx | `Unreachable { "HTTP 5xx" }` | no |

- Run the 403-quota test (`catalog_fetch.rs:451-456`) before 403 → `Rejected`,
  as today.
- On 404, if the path has no version segment (`/v\d+`), add the hint "Try
  adding /v1".

### Model list parsing

Extend `parse_openai_models` (`catalog_fetch.rs:178-189`) into
`parse_endpoint_models`, which also reads:

- `context_length` / `max_model_len` (vLLM) / `limits.max_input_tokens`;
- `max_output_tokens` / `limits.max_output_tokens`;
- `access`, only when it is a short string. Sarvam documents the field but not
  its values (unknown U1). It is shown as given; nothing is decided from it.

The existing embedding filter (`text-embedding*`) stays. Ids still go through
`is_valid_model_id`, the command-line alphabet (`model.rs:174-181`).

## 4. Runtime (omp) — the hard part

### How omp 18.4.10 does it (from source)

- **Config file.** Custom providers live in `models.yml` in the agent directory
  that `PI_CODING_AGENT_DIR` points to (omp `docs/models.md` lines 21-31).
  Shodh already sets that directory (`sidecar.rs:806-811`).
- **Provider shape.** `providers.<id>` takes `baseUrl`, `api`, `apiKey`, `auth`
  and a `models` list (`docs/models.md` lines 50-98). `api: openai-completions`
  posts to `{baseUrl}/chat/completions` (`docs/models.md` line 1032;
  `packages/ai/src/providers/openai-completions.ts`). A full custom provider
  needs `baseUrl`, `api`, and `apiKey` unless `auth: none` (lines 160-166).
- **`apiKey` is an environment variable name first.**
  `resolveConfigValue(v)` returns `$envExact(v) || v`
  (`packages/coding-agent/src/config/resolve-config-value.ts:104-108`). So
  `apiKey: SHODH_CUSTOM_API_KEY` reads the key from the child environment, and
  the key never appears in the file.
- **Trap: an unset variable sends its own name.** If the variable is unset or
  empty, omp sends the *literal name* as the Bearer token (`docs/models.md`
  lines 523-526). `select_model` must refuse with `MissingApiKey` before
  spawning whenever `key_required`.
- **Bearer header.** For `openai-completions`, `Authorization: Bearer <key>` is
  set unless the provider is keyless (`openai-shared.ts:339-341`).
- **Do not reuse `OPENAI_API_KEY`.** `resolveOpenAIRequestSetup` falls back to
  it when no key resolves (`openai-shared.ts:217-226`). Shodh's env-clearing
  already keeps it out (`sidecar.rs:762-823`), and a dedicated name keeps it
  that way.
- **Exact model ids only.** `--model=shodh-sarvam/<id>` resolves only against
  models in the registry. An unknown id falls to a fuzzy provider-scoped match
  or fails with "Model … not found"
  (`packages/coding-agent/src/config/model-resolver.ts:2195-2231`).
  Consequences:
  - Every model a session may use must be listed in `models.yml`.
  - A fuzzy match could silently pick a different model, so the id must be
    exact. That is another reason to write the explicit list.
- **`max_tokens`.** `stream.ts:1853` defaults the request cap to
  `model.maxTokens`, and `resolveOpenAIOutputTokenParam`
  (`openai-shared.ts:634-655`) sends `max_tokens` clamped to it. Setting
  `maxTokens` on each model therefore guarantees Sarvam never gets its default
  of the full context.
- **Streaming.** omp parses the usage-only trailing chunk
  (`openai-completions.ts:1374-1388`) and reads `reasoning_content`, `reasoning`
  and `reasoning_text` (`:1404-1408`). Shodh does not parse this stream; omp
  does.
- **No vendor quirks.** Compat class rules are scoped to provider ids, for
  example `classes/qwen.kdl`: `on "vllm" { thinking-format "qwen-chat-template" }`.
  A fresh provider id therefore gets generic OpenAI-compatible shaping, with no
  vLLM `chat_template_kwargs` sent to Sarvam's `qwen38-27b`. This is why the
  built-in `vllm` provider is **not** reused.
- **Bad config is ignored.** If `models.yml` fails validation, omp keeps running
  with built-in models and reports the error only in its UI (`docs/models.md`
  lines 1111-1116). That is silent to Shodh, so a live test is required (section 8).

### What Shodh writes

The file is JSON, which is valid YAML, like the overlays. It goes to
`<agent_dir>/models.yml`:

```json
{ "providers": {
  "shodh-sarvam": {
    "baseUrl": "https://api.sarvam.ai/v2",
    "api": "openai-completions",
    "apiKey": "SHODH_SARVAM_API_KEY",
    "models": [
      { "id": "sarvam-105b", "name": "sarvam-105b", "contextWindow": 131072,
        "maxTokens": 8192, "reasoning": false, "input": ["text"] }
    ]
  },
  "shodh-custom": {
    "baseUrl": "https://vllm.internal.example/v1",
    "api": "openai-completions",
    "auth": "none",
    "models": [ … ]
  }
}}
```

- **Models.** Each provider lists its last listing plus `by_id` plus the session
  model. No `discovery` block. Three reasons:
  - Shodh's own listing is the single source of truth.
  - omp's `openai-models-list` would request `/v2/v1/models` unless
    `injectV1: false`.
  - A discovery block makes background requests from sessions.
- **`contextWindow`.** The listed value; otherwise 32768 for Custom, or 131072
  for Sarvam's documented 128K models. A window set too small only makes omp
  compact earlier; one set too large makes the server reject requests.
- **`maxTokens`.** The listed `max_output`; otherwise 8192 (Shodh's
  `LLMConfig::default().max_tokens`, `llm/mod.rs:161`). Clamp it to the context
  window.
- **`reasoning: false`.** No reasoning parameters are sent, because Sarvam's
  support for `reasoning_effort` is unconfirmed (U3). Reasoning text that does
  arrive in `reasoning_content` is still parsed by omp.
- **`apiKey`** names `SHODH_SARVAM_API_KEY` / `SHODH_CUSTOM_API_KEY`. A keyless
  endpoint gets `auth: none` and no `apiKey`.
- **When the file is written.** Its content is a function of saved settings
  alone; the session's model is added to `by_id` first if it is new. That way
  concurrent sessions never write different content, and the file only grows
  between listings. Write it under a process mutex with the existing atomic
  `write_if_changed` (`sidecar.rs:651-666`):
  - on connect, refresh and remove;
  - at the start of every Sarvam or Custom session.

  When no endpoint is configured, the file is removed.

### Changes in Shodh

1. **`model.rs`.**
   - Add `ProviderAuth::Endpoint { key_var }`.
   - `mapping()` (`:107-152`) maps `ApiProvider::Custom {..}` to `shodh-custom`.
   - Add `ApiProvider::Sarvam` as a unit variant. Sarvam needs no endpoint
     field; one fixed URL keeps the enum honest.
   - `select_model_with` (`:221-304`):
     - pushes `(key_var, EnvValue::Secret)` when a key is required, and fails
       with `MissingApiKey` when it is empty;
     - sets `is_local` from the locality resolver (section 5).
2. **Fingerprint.** Add `OmpModel.config_digest: Option<u64>`, a hash of the
   provider's `models.yml` block, and include it in `model_fingerprint`
   (`agent_session_commands.rs:822-834`). A changed address or model list then
   restarts the session instead of reusing one whose omp read old config.
3. **Disable for other sessions.** `provider_overlay_config` (`sidecar.rs:709-717`)
   chains `["shodh-custom", "shodh-sarvam"]` into `disabledProviders`. No other
   session can see or contact the endpoints, which keeps the isolation the
   overlay exists for.
4. **Session start** (`agent_session_commands.rs:2083-2132`): for Sarvam and
   Custom:
   - resolve the `Endpoint` from settings;
   - ensure the model id is in the list;
   - write `models.yml`;
   - attach the key secret and the digest.

   On connect, refresh, remove or a key change, call `stop_provider_sessions`
   (`:2726`), as the key commands already do.
5. **Logging.**
   - `LaunchSpec::describe` logs only variable names (`sidecar.rs:857-872`).
   - `SimpleExternalProvider::new` logs `provider = ?provider`
     (`simple_external.rs:79-83`), which would print the endpoint URL. That is
     acceptable because `check_endpoint_url` forbids userinfo and query, but add
     a unit test asserting no key in `Debug` output.
   - No log line, audit payload or error message contains the key. Provider
     messages go through `provider_message` scrubbing.

### In-process path

The direct calls are memory learning, evidence tables, side runs and
`LLMManager`. They must support the endpoints too. Otherwise a user whose only
provider is Sarvam gets silent failures in tables.

- Add one resolver,
  `endpoint::api_provider(provider, &settings) -> Option<ApiProvider>`. It
  returns `ApiProvider::Custom { endpoint: format!("{base}/chat/completions") }`
  or `ApiProvider::Sarvam`.
- Replace the three `provider.api_provider()` calls for endpoint ids:
  `model_fallback.rs:329`, `mode_for` (`model_picker_commands.rs:232-253`) and
  `memory_learn.rs:333`.
- `ProviderId::api_provider()` (`model_catalog.rs:156-169`) cannot carry a URL.
  Change it to return `Option<ApiProvider>`, `None` for endpoint ids, so every
  caller must go through the resolver instead of getting a URL-less guess.
- `simple_external.rs` already sends `max_tokens` from the config (`:153`, `:490`).
  - Add `ApiProvider::Sarvam` to the OpenAI-compatible arms (`:244-252`,
    `:374`, `:438`).
  - For a keyless Custom endpoint, skip the `Authorization` header instead of
    sending `Bearer ` (`:501`, `:551`).
  - Replace the hard-coded 4096 context for Custom (`:424`) with the listed
    value.

## 5. Local-only and privacy

- **Sarvam is always cloud.**
- **Custom on a non-loopback address is cloud, including LAN vLLM.** Local-only
  means "on this computer", per the copy at `model_choice.rs:290`.
- **Custom on loopback is allowed, as the brief asks (recommended, option B).**
  - `ProviderId::is_local()` stays `false` for both endpoint ids, the safe
    default. It is per variant and cannot know a URL.
  - One resolver, `endpoint::is_local(provider, &prefs)`, is true only for
    Custom whose saved URL passes `is_loopback_url`. It is computed once into a
    `local: Vec<ProviderId>` set: `ProviderId::is_local()` providers plus a
    loopback Custom.
  - That set is passed to the seven gates listed in section 1, instead of
    calling `provider.is_local()`:
    - `check_selection` (`SelectionContext` gains `local`);
    - `FallbackContext` (`model_catalog.rs:617`);
    - the resolver (`model_fallback/resolve.rs:242`, `:264`);
    - `model_picks.rs` (`:240`, `:254`, `:372`, via `PickContext`);
    - `model_fallback.rs:305` (it already loads settings);
    - `research_commands.rs:495`.
  - The session gate (`agent_session_commands.rs:2130`) uses `OmpModel.is_local`,
    set by the same resolver in `select_model_with`, instead of the
    `is_cloud(model_arg)` prefix test.
  - About a day of extra work, plus one test per gate. Six of the gates are
    pure functions already tested with a context, so the tests are small.
- **Rejected alternative (A): treat loopback Custom as cloud and send loopback
  users to "Run locally" (LM Studio).** It is smaller, but it routes them onto
  a path that is broken for direct calls: the in-process LM Studio client posts
  to the hard-coded `127.0.0.1:1234` (`simple_external.rs:108`, R2), so tables
  and memory learning would fail for a vLLM on `:8000`. It also puts their
  server under omp's `lm-studio` compat rules, which section 4 argues against.
  If the owner still prefers (A), R2 must be fixed in PR 1 first.
- **Tests.** `is_cloud` (`payload.rs:57-68`) still returns true for `shodh-*`
  model args. It is kept for audit payloads; add a unit test so a later rename
  to `local-…` cannot silently make it "local". A unit test also covers a
  loopback Custom being allowed under Local-only at every gate, while a remote
  Custom and Sarvam are refused.
- **In Local-only mode, the connect commands refuse Sarvam and any
  non-loopback Custom address** with the existing message pattern ("…sends
  prompts off this computer, and Local-only mode is on…"). The UI disables the
  Sarvam card there, the way it already disables sign-ins and key paste
  (`ConnectPanel.tsx:252`, `:394`).
- **Audit.** `model_change_payload` (`model_choice.rs:384-403`) records
  `cloud: true`. `audit/payload.rs:51` keeps `"custom"`; add `"sarvam"`.
- **The copy says what leaves the machine.** Sarvam: "Prompts go to Sarvam."
  Custom: "Prompts go to <host>." These are one-line hints.

## 6. UX (Settings → Model → Connect)

This matches `ConnectPanel` (`ConnectPanel.tsx`): `RowHeading`, `BUTTON`,
`PRIMARY_BUTTON`, `INPUT`, `role="status"` / `role="alert"`, and
`data-connect-target` for "Fix key" focus.

### A fourth row, "Your own API"

The row has two cards side by side, each about 12rem wide with a 32px mark:

| Card | Mark | Label | Hint |
|---|---|---|---|
| Sarvam | wordmark (see Logo) | Sarvam | "Indian models" |
| OpenAI-compatible | plug icon (lucide `Plug`) | OpenAI-compatible | "vLLM, gateways" |

Clicking a card opens its guided setup inline, below the cards. Only one setup
is open at a time.

### Sarvam setup

- **Address** is shown read-only (`https://api.sarvam.ai/v2`) with a lock
  icon.
- **Key** is a password field. Hint: "From Sarvam dashboard".
- **Connect** is the primary button.

After a successful check comes the model step:

- a list of models from `/v2/models`, searchable when there are more than 8;
- each row shows its id, plus `access` when present;
- **Use** selects through the normal `model_select`, with the same checks as
  the picker.

### OpenAI-compatible setup

| Field | Required | Hint |
|---|---|---|
| Address | yes | "Base URL, e.g. https://host/v1" |
| Key | no | "Leave empty if none" |
| Name | no | "Shown in the picker" |

The submit button is **Connect**.

### States

Each state is visible as a status line under the form, and none of them is
silent. The labels are 1-3 words; the detail is one line.

| State | Label | Detail / action |
|---|---|---|
| checking | "Checking…" (spinner) | fields disabled; **Cancel** |
| connected | "Connected · N models" | model step |
| connected, no list | "Connected · no list" | "Add a model by id." with an inline id field |
| no models | "No models" | "The server lists none." **Check again** |
| rejected key | "Key rejected" | the provider's scrubbed message; focus returns to the key field |
| limited | "Key OK · limited" | the provider's message (quota or rate) |
| unreachable | "Can't reach" | the error and **Check again** |
| not OpenAI | "Not an OpenAI API" | "Check the address." |
| redirect | "Redirected" | "Enter the final address." |
| insecure | "Use https" | "http only works on this computer." |
| local-only | Sarvam card disabled; Custom accepts only a loopback address | "Local-only mode is on." (same line as the sign-ins) |

When connected, the card shows a check mark and its name. The setup area then
offers **Refresh models**, **Change key**, and **Disconnect** (with a confirm
step that names what stops: "Stops answers using Sarvam").

### Model picker

- Endpoint models appear as `CatalogModel` with:
  - `tier: Paid` and `privacy: ProviderTerms` for Sarvam and remote Custom;
    `tier: Local` and `privacy: OnDevice` for loopback Custom;
  - prices `None`, shown as "price unknown";
  - `tools: Unknown`, already supported by `agent_capable` (`model_catalog.rs:390-392`).

  They come from saved settings in `build_catalog` (`model_catalog.rs:524-595`),
  so the picker opens without a network call.
- The group title is "Sarvam", or the Custom name / host.
- **Model by id** in Advanced (`AdvancedModelSettings.tsx:88`) lists the
  endpoints automatically once they are connected. A by-id model is saved to
  `by_id` so it survives.
- **Listed but not enabled.** Sarvam lists Provisioned Throughput models that
  return 400/404 until the organisation is granted access. An answer failing on
  an endpoint model with 400/404 and an "access", "not found" or "permission"
  body is classified `ModelUnavailable`, through the existing
  `provider_error::classify`. The error card says "Not enabled for your Sarvam
  account" and offers the existing fallback. The model is remembered in a
  session-scoped "unavailable" set (`model_fallback` cooling already exists) and
  shown greyed with that text.

  Nothing is pre-judged from `access` until its values are confirmed (U1).
- **Top-bar connection status** (`app/src-tauri/src/connection_health.rs`): add
  the endpoint ids to `listed_providers` (`:480`), checked on the existing
  cadence. Endpoint health must use `EndpointCheck`, not
  `classify_key_response`, which turns a 404 into `Unreachable("HTTP 404")`.
  Otherwise a server without `/models` would show as unreachable forever. A
  `NoList` result shows as neutral ("Connected · not checked").

### Logo (Sarvam)

Sarvam publishes brand guidelines at `https://www.sarvam.ai/brand-guidelines`
(read 2026-12-09):

- "Always use the original files as provided; never recreate the logo … or
  modify any element."
- "Use the wordmark only, not the logomark, in partnership lockups."
- The wordmark is black on light backgrounds and white on dark.
- **"Submit all co-branded materials for approval before publishing."**

The official files are `https://assets.sarvam.ai/assets/brand/logos/sarvam-wordmark-black.svg`
and `…-white.svg`. The trademark notice reads: "The Sarvam AI name, logo … are
the property of Sarvam AI."

**Recommendation.** Ship the card with a plain text wordmark ("Sarvam" in the
UI font, no styling that imitates the mark). Ask Sarvam for approval to show
the official wordmark. The owner sends that request.

Once approved, add `app/src/features/connectors/SarvamWordmark.tsx` following
`SlackLogo.tsx`:

- the official SVG, unaltered, inline;
- black/white by theme;
- the source URL and fetch date in a header comment;
- the trademark line and "not affiliated or endorsed".

This is decision D4.

### Phone

Nothing is needed. The phone never configures or lists models, and its
`model_override` deserialises a `ModelRef` whose new provider strings are
accepted. Fallback cards arrive as text. Checked: `phone_link.rs:783-794`;
`mobile/src` has no provider code.

## 7. Tauri commands (app/src-tauri/src/connect_commands.rs)

- **`connect_endpoint(provider, url?, key?, name?) -> EndpointStatus`**
  - Refuses in Local-only mode.
  - Normalises and checks the URL (Sarvam ignores `url`).
  - Runs the check:
    - on `Listed`, `NoList` or `Limited`, stores the key (`spawn_blocking`, as
      `connect_save_key` does at `:649`), saves the `Endpoint`, writes
      `models.yml`, stops that provider's sessions, notifies connection
      health and audits;
    - on any other outcome, saves nothing and returns `ConnectError` with codes
      `rejected`, `unreachable`, `not_openai`, `redirect`, `insecure`,
      `invalid` or `local_only`.
- **`connect_endpoint_refresh(provider)`** re-lists with the saved key.
- **`connect_endpoint_add_model(provider, id)`** validates the id and adds it to
  `by_id`.
- **`connect_endpoint_remove(provider)`** removes the key and the `Endpoint`,
  rewrites `models.yml`, stops sessions and audits. If the chosen model was on
  that endpoint, it clears it and shows the existing "no model" state, never a
  silent fallback.

## 8. Tests

### Rust, `crates/shodh-rag` (CI job "Tests", `cargo test --workspace --exclude shodh-rag-app --all-targets`)

`endpoint.rs` tests use a loopback `TcpListener` fake server, following
`lmstudio.rs:318-354` (`fake_server`) and `:445-474` (header capture):

- The key check sends `Authorization: Bearer k` only when a key is given, and
  requests `GET {base}/models`.
- 200 list → `Listed`, with order kept, embeddings dropped, and context, output
  and `access` parsed; an empty list → `NoModels`.
- 401 → `Rejected`.
- 403 with Sarvam's `invalid_api_key_error` body → `Rejected`; a 403 quota body
  → `Limited`.
- 404 and 405 → `NoList`, with the `/v1` hint present only when there is no
  version segment.
- 200 HTML → `NotOpenAi`; 302 → `Redirect`, and the redirect is not followed.
- Closed port → `Unreachable`; a hung server → `Unreachable` within the timeout.
- URL rules:
  - http on a non-loopback host → `Insecure`;
  - userinfo or query → `Invalid`;
  - trailing `/chat/completions` stripped;
  - `/v2` kept, with no `/v1` injected.
- `models.yml` block:
  - exact JSON for Sarvam with a key, and for keyless Custom (`auth: none`, no
    `apiKey`);
  - the key never appears in the file;
  - `maxTokens` clamped to the context;
  - the session model is added;
  - content is the same for the same settings (determinism).
- `select_model_with`:
  - an endpoint without a key → `MissingApiKey`, never spawned with an empty
    variable;
  - with a key → a `Secret` env var named `SHODH_SARVAM_API_KEY`;
  - `is_local` is true only for a loopback Custom endpoint.
- `provider_overlay_config("anthropic")` disables `shodh-sarvam` and
  `shodh-custom`.
- `ProviderId::ALL` round-trip test (section 2): `api_provider` / `from_api` /
  `api_provider_omp_id` / `label` for every variant.
- `key_for`: Sarvam without a key → `MissingKey`; keyless Custom → `None`; the
  key reaches `mode_for` and the direct-call client.
- Local-only: every gate refuses Sarvam and remote Custom and allows loopback
  Custom.
- `ModelPrefs` with `endpoints` round-trips and sanitises (a bad URL is
  dropped).
- `SimpleExternalProvider` with `ApiProvider::Custom`:
  - a keyless request has no `Authorization` header;
  - the Sarvam SSE stream ends with `{"choices":[],"usage":{…}}` and then
    `[DONE]`. It produces the text and `Done`, and a `reasoning_content`-only
    delta is not counted as output. This extends the existing `failure.rs`
    tests.

### Live omp test (ignored by default)

Add an ignored test in `crates/shodh-rag/src/harness/omp_live_tests.rs`, using
that file's pattern: a refusing proxy and a scripted loopback provider. The new
scripted provider serves OpenAI chat-completions SSE.

The session runs `--model=shodh-custom/test-model` with `models.yml` written by
the real writer, and asserts:

1. the request is `POST /v1/chat/completions` (not `/responses`);
2. `Authorization: Bearer <secret from env>`;
3. the body has `max_tokens` equal to the configured `maxTokens`;
4. no `n`;
5. the reply text reaches the RPC frames;
6. the refusing proxy saw no other host, apart from the documented `UNAVOIDABLE`
   (`omp_live_tests.rs:29`), re-checked for this provider.

A second case writes a `models.yml` with a by-id model and asserts that it
resolves. A third asserts that an id absent from the file fails with omp's
"not found" error, which Shodh then maps to a clear message.

Add a `--exact` step for it to the "Tests" job, next to the existing live step
at `.github/workflows/ci.yml:431`.

### App, `app/src-tauri` (CI job "App tests and doc tests")

- The `connect_endpoint` outcome-to-`ConnectError` code mapping.
- Nothing is saved on `rejected` or `unreachable`.
- `lmstudio_address`-style pure tests for normalisation.

### Frontend (CI job "Frontend Typecheck + Tests": `npx tsc --noEmit`, `npm test`)

Tests are `node --test` with no DOM. Put the setup logic in a pure
`app/src/features/modelPicker/endpointSetup.ts`, like `lmStudioStatus` in
`modelFormat.ts`:

- `endpointSetupState(input) -> { label, detail, tone, fields, actions }` for
  every state in the section 6 table;
- `normaliseAddress`;
- `endpointGroupTitle`.

Tests go in `app/tests/endpointSetup.test.ts`. Update `ProviderId`,
`PROVIDER_LABELS` and the related types in `modelTypes.ts:8-50`.

The UI is screenshot-verified in CI, the owner's rule. Add the Connect panel
with both cards to the existing screenshot tour if one covers Settings.
Otherwise the owner verifies it from the release build.

## 9. PR split (ordered)

**PR 1 — Backend: endpoint providers.** Medium-large, about 1,700 lines
including tests.

- `endpoint.rs`;
- the `ProviderId` variants;
- `ModelPrefs.endpoints`;
- the generalised `KeyCheck`;
- `models.yml` writing, the mapping, the overlay, the fingerprint and the
  session-start wiring;
- the in-process path;
- exhaustive `ProviderId` methods and `key_for`;
- Local-only through the locality set (D2-B);
- the key store;
- the Tauri commands;
- connection health;
- all Rust tests and the live test with its CI step.

It is usable through Advanced → Model by id only after PR 2 adds the Connect
UI. It is complete, not a stub: every command is real and tested.

**PR 2 — UI: the "Your own API" row.**

- the two cards and both guided setups;
- picker grouping and the "not enabled" state;
- the TypeScript types;
- `endpointSetup.ts` and its tests.

The Sarvam card ships with the text wordmark.

**PR 3 (optional, owner's call) — the official Sarvam wordmark.** Once Sarvam
approves (D4).

Both PR 1 and PR 2 are branched from master and go through CI and merge in
order. One combined PR would be around 2,300 lines. That is too large to review
well, and the backend can be reviewed on its own.

## 10. Separate follow-up: base-URL overrides that do nothing

Section 1 shows that `OPENAI_BASE_URL` and `OPENROUTER_BASE_URL` are ignored by
omp 18.4.10 for chat. The Anthropic, xAI and LM Studio overrides are honored
(`anthropic-state.ts:25`, `docs/environment-variables.md:280`, `docs/models.md`
line 379).

Two ways to fix it:

- **(a)** Remove OpenAI and OpenRouter from `base_url_var` (`model_choice.rs:71-80`),
  with a visible note for anyone who had set them.
- **(b)** Implement them as `models.yml` provider overrides
  (`providers.openai.baseUrl`, documented at `docs/models.md` lines 112-115).

Recommendation: (a) now. Gateways that speak `/chat/completions` are served by
the new Custom endpoint. A gateway that speaks OpenAI's `/responses` is a niche
case that can come later. This is its own small PR. It is a user-visible
correctness bug today: the user believes requests go to their gateway, but they
go to `api.openai.com` with their key.

## 11. Follow-up: sign-ins (separate PR; research only)

### Antigravity in omp 18.4.10: supported

- **Provider id:** `google-antigravity`. It is already in Shodh's
  `OMP_MODEL_PROVIDERS` (`sidecar.rs:142`).
- **Login.** OAuth installed-app flow with PKCE, declared as `login "oauth-code"`
  in `packages/catalog/src/compat/rules/auth/google-antigravity.kdl`.
  - Callback `http://127.0.0.1:51121/oauth-callback`; a paste-code flow is
    supported (omp `docs/provider-quirks.md` lines 294, 1038;
    `docs/auth-broker-gateway.md` line 61).
  - Scopes: `cloud-platform`, `userinfo.email`, `userinfo.profile`, `cclog`,
    `experimentsandconfigs`.
- **After the token exchange.** `googleAntigravityProjectHook`
  (`packages/ai/src/registry/oauth/google-antigravity.ts:297-331`) runs
  `loadCodeAssist` with `ideType: "ANTIGRAVITY"`. It onboards the free tier when
  the account has none (a 30 s deadline) and stores a `projectId`. Ineligible
  accounts get Google's validation URL in the error.
- **Endpoint:** `https://daily-cloudcode-pa.googleapis.com`, with failover to
  its `.sandbox.` host.
- **Models (bundled `models.json`, `google-antigravity`):**
  - Gemini 2.5 Flash / Flash-Lite / Pro, 3 Flash, 3 Pro, 3.1 Pro (the default,
    `rules/providers/google-antigravity.kdl`), 3.1 Flash Lite, 3.5 Flash /
    Flash Lite, 3.6 / 3.7 / 3.8 Flash;
  - Claude Opus 4.5 / 4.6 and Sonnet 4.5 / 4.6;
  - GPT-OSS 120B;
  - two image models: Nano Banana Pro and Nano Banana 2.

  Live discovery (`packages/catalog/src/discovery/antigravity.ts`) can update
  the list. Quota is tracked in daily and weekly buckets per model family
  (`packages/ai/src/usage/google-antigravity.ts`).
- **Terms risk (flag).** The flow uses Antigravity's own OAuth client and its
  user agent (`antigravity/hub/...`) to reach a Google-internal API (`v1internal`),
  as the Gemini CLI sign-in does. Google may restrict accounts. It needs a
  one-line note like Claude's (`connect_commands.rs:45-46`), and the owner
  should weigh it.

### What removing Copilot and Gemini touches

**Rust:**
- `llm/mod.rs:101-138`: the `SubscriptionService` variants, `ALL`,
  `omp_provider` and `label`.
- `model_catalog.rs:39-43`, `:59-71`, `:137-154`: `CopilotSub` and `GeminiSub`.
- `model_picks.json:6-7`, `:82-100`: the rows and the order.
- `harness/omp_auth.rs`, 28 references:
  - the Copilot enterprise prompt and device code (`:64-73`);
  - the sign-in hosts (`:116-117`);
  - the Gemini project handling (`:347`);
  - the tests.
- `model.rs:81`, `:282-291`: `GEMINI_PROJECT_VARS`, and its tests.
- `simple_external.rs`, `audit/payload.rs:42-46`, `sidecar.rs`,
  `catalog_fetch.rs` and `connect_commands.rs`: the remaining references.

The `GEMINI_API_KEY` web-search grounding (`harness/web/search.rs`) is the API
key, not the subscription, and stays.

**Frontend:** `modelTypes.ts`, 8 references.

**Add:**
- `SubscriptionService::Antigravity` (omp id `google-antigravity`);
- `ProviderId::AntigravitySub` (`"antigravity-sub"`), with its sign-in page host
  `accounts.google.com` and its terms note;
- a `model_picks.json` row;
- the `omp_auth` login args for oauth-code.

**Saved settings (the blocking risk).** `ModelPrefs.chosen`, `fallback`,
`recent`, `favourites` and `provider_order` are serde `ProviderId` values.
Deleting the variants makes a saved `"copilot-sub"` or `"gemini-sub"` fail to
deserialise. Then all settings fail to load and every session start errors
(`agent_session_commands.rs:2065-2072`). Needed:

- a lenient deserialiser that maps the retired ids to a `Retired` marker, which
  `sanitized()` drops. The pattern exists at `app_settings.rs:115` and `:537`.
- a one-time move:
  - if `chosen` was on a retired provider, re-resolve it through the user's
    `pick`, or "Best quality" when there is none, among connected providers;
  - record `ChangeReason::Startup` in the audit;
  - show a visible notice: "GitHub Copilot sign-in was removed. Now using X."
    If nothing is connected, the notice says "Connect a model" and the picker
    opens. It never fails silently.
- remove the stored tokens: run omp's logout for `github-copilot` and
  `google-gemini-cli` in `accounts_dir`, so the tokens do not sit on disk.
- `LLMMode` is not persisted (it is rebuilt from `ModelPrefs.chosen`), so
  nothing else on disk points at them. Audit history keeps its strings
  unchanged.

**Size:** about 600-800 lines including tests, mostly removals, the migration
and the Antigravity login. A single PR, after PR 1 and PR 2 here. It changes
`ProviderId` too, so serialise it after PR 1 to avoid conflicts.

## 12. Decisions for the owner

Ruled 2026-12-09: D1 two ids; D2 (B) loopback allowed; D3, D6 and D7 as
recommended; D4 changed: Sarvam's official logo, unchanged, sized like the other
provider logos (PR 2); D5 changed: plain http to `localhost` and numeric private
addresses (IPv6 ULA included), host names need https, with a visible "Not
encrypted" state; D8 done in #226.

- **D1. Two fixed provider ids (Sarvam, Custom) vs one slot.** Recommend two.
  It is the smallest design in which Sarvam and a self-hosted server coexist,
  with one implementation. More than one generic endpoint is deferred.
- **D2. Loopback Custom under Local-only.** Recommend (B): allow it, as the
  brief asks, through one locality set passed to the seven gates. It costs
  about one extra day. The cheaper (A), treating it as cloud and sending users
  to the LM Studio route, is rejected: that route is broken for direct calls on
  any port but 1234 (R2). If (A) is chosen anyway, R2 must be fixed first.
- **D3. A server without `/models` (404/405).** Recommend saving it unverified,
  as "Connected · no list", plus Model by id. The first answer verifies it, and
  failures use the existing error card.

  The alternative is a one-token test chat call. That is explicit and visible,
  but it spends a request, against the free-quota rule.
- **D4. Sarvam logo.** Recommend the text wordmark until Sarvam approves the
  co-branding (their guidelines require approval). The owner sends the
  request.
- **D5. Plain http on a LAN.** Recommend keeping "http only on loopback". This
  blocks defence and air-gapped vLLM that runs plain http on a LAN until it is
  put behind TLS. An opt-in "allow http on a private network" would send the
  key unencrypted on the LAN. Decide later, once a customer asks.
- **D6. Model list freshness.** Recommend listing on connect and on **Refresh
  models**, and reading from settings in the picker (no network on open). The
  connection-health check re-validates the key on its normal cadence.
- **D7. `maxTokens` default 8192 when the server doesn't say.** Reasoning
  models may need more. Sarvam may report limits in `/models`. To confirm with
  a real key (U2).
- **D8. Base-URL no-op (section 10).** Recommend removing the OpenAI and
  OpenRouter overrides in a small separate PR.

## 13. Unknowns and risks

- **U1.** The values of Sarvam's `access` field are not in the public docs. I
  could not find the models-list page. The plan shows it as text only. Confirm
  with a real key before PR 2.
- **U2.** Whether Sarvam's `/v2/models` reports context or output limits. If
  not, the defaults in section 4 apply.
- **U3.** Sarvam's support for `reasoning_effort` and `stream_options`. omp
  sends `stream_options.include_usage` by default for non-Cerebras hosts
  (`docs/models.md` line 778). The brief says the usage chunk arrives, so it is
  probably accepted. Unverified without a key.
- **U4.** The tool `strict` field. omp's default for an unknown base URL is
  "conservative auto-detect". I did not trace the exact decision for a custom
  `openai-completions` host. If Sarvam rejects `strict`, set
  `compat.supportsStrictMode: false` on the provider. Check it in the live test
  by asserting the request body.
- **U5.** omp's schema validation. A rejected `models.yml` is silently ignored
  (`docs/models.md` lines 1111-1116). Only the live test catches a schema
  mistake. That test must run in CI, not just exist.
- **U6.** omp may not re-read `models.yml` within a running process. Shodh never
  depends on that: a config change changes the fingerprint and restarts the
  session.
- **R1.** Code mode's `bash` tool inherits omp's environment, launcher-owned
  variables included. So `SHODH_SARVAM_API_KEY` is visible to commands that
  Code mode runs, exactly as `OPENAI_API_KEY` etc. are today. This is existing
  behaviour, not new, but worth stating. The sandbox plan should strip provider
  keys from the child environment.
- **R2.** The in-process LM Studio path ignores the configured LM Studio address
  (`simple_external.rs:108` hard-codes `127.0.0.1:1234`). Direct calls (tables,
  memory learning) therefore fail for LM Studio on any other port today. This
  is an existing bug and a separate small fix; it is why D2-A was rejected.
- **R3.** Any `ProviderId` code outside the five methods in section 2 that
  matches with a wildcard could still route an endpoint id wrongly. Before
  writing PR 1, `grep` for `match` on `ProviderId` with a `_` arm across both
  crates and list the hits in the PR description.
