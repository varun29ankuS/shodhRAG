//! The pinned `omp` sidecar: binary resolution and integrity, isolated
//! layout, launch arguments and environment, process spawn, and download.
//!
//! The binary is never trusted by path alone: its SHA-256 is checked before
//! every launch. On Windows x64 the hash is pinned in this file. On other
//! platforms [`fetch_omp`] verifies the download against the release's
//! `SHA256SUMS.txt` (over HTTPS) and records the hash next to the binary.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};

use super::code_mode::{
    code_launch_args, code_overlay_config, host_tools_overlay_config, CodeFolder, CODE_ROOT_ENV,
    DISABLED_DISCOVERY, EDIT_VARIANT_ENV, GUARD_HOOK, HOST_TOOLS_ENV, READS_ONLY_ENV,
};
use super::error::HarnessError;
use super::model::{EnvValue, OmpModel};
use crate::download_retry::{self, Retries, Temporary};

/// Pinned omp release.
pub const OMP_VERSION: &str = "18.4.10";

/// SHA-256 of `omp-windows-x64.exe` from the v18.4.10 release.
pub const OMP_WINDOWS_X64_SHA256: &str =
    "7232c209641f0cad7e20bdb3a074cdb2fb31ae2aa73d42c491c705d28e0d3895";

/// Size in bytes of `omp-windows-x64.exe` from the v18.4.10 release (the
/// release asset's size), so setup can say how much it downloads before it starts.
pub const OMP_WINDOWS_X64_BYTES: u64 = 245_669_888;

/// Where the runtime is downloaded from, as setup names it.
pub const RUNTIME_SOURCE: &str = "GitHub";

/// Overrides the binary location (still hash-verified).
pub const OMP_PATH_ENV: &str = "SHODH_OMP_PATH";

const RELEASE_BASE_URL: &str = "https://github.com/can1357/oh-my-pi/releases/download/v18.4.10";
const SHA256SUMS_ASSET: &str = "SHA256SUMS.txt";
const MAX_DOWNLOAD_BYTES: u64 = 512 * 1024 * 1024;

/// Whether a session asks the model to reason before it answers (omp's
/// `--thinking`), from the user's "Think before answering" setting. Read
/// at launch: a change starts a new session for the next answer.
///
/// Off by default. `--thinking off` makes omp send OpenRouter `reasoning:
/// {enabled: false}`, so nothing is streamed and the Reasoning panel stays
/// hidden. On is `low`, the lowest level that makes every reasoning-capable
/// model stream its reasoning:
/// * omp clamps a level to the efforts the model lists, so a model without
///   `minimal` gets its lowest effort anyway, while on a model that lists it
///   `minimal` may mean almost no reasoning (OpenAI's), so `minimal` would
///   not reliably show any;
/// * a model omp knows cannot reason gets no reasoning parameter at all
///   (checked against omp 18.4.10: its `thinkingLevel` is null and the
///   request carries neither `reasoning` nor `reasoning_effort`).
///
/// Measured on `nvidia/nemotron-3-super-120b-a12b:free` (three one-search
/// questions, off against low): reasoning streamed from 0.6 s (850 to 1150
/// characters per answer), 200 to 290 more output tokens per answer, and
/// the first answer word 3 to 18 s later. A local thinking model (Ollama,
/// LM Studio) reasons only when the setting is on.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Thinking {
    #[default]
    Off,
    Low,
}

impl Thinking {
    /// The level for the "Think before answering" setting.
    pub fn from_setting(think_before_answering: bool) -> Self {
        if think_before_answering {
            Self::Low
        } else {
            Self::Off
        }
    }

    /// omp's `--thinking` value.
    pub fn flag(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Low => "low",
        }
    }
}

/// Launch flags (plan, Global Constraints). Built-in tools, extensions,
/// skills, rules, LSP and PTY are off; host tools are the only tools.
pub const BASE_FLAGS: [&str; 10] = [
    "--mode",
    "rpc",
    "--no-ui",
    "--no-tools",
    "--no-extensions",
    "--no-skills",
    "--no-rules",
    "--no-lsp",
    "--no-pty",
    "--no-session",
];

/// Every model provider omp 18.4.10 discovers models from at startup
/// (its catalog's provider descriptors, the special Google/Codex providers and
/// the implicit local servers). Discovery runs in the background of every
/// session and contacts each provider that needs no key: third-party model
/// catalogs (Venice, ZenMux, Kilo, Alibaba, Charm, CommandCode) and local
/// servers (Ollama, llama.cpp, LM Studio). Every one but the session's own is
/// disabled ([`provider_overlay_config`]).
pub const OMP_MODEL_PROVIDERS: [&str; 79] = [
    "abliteration",
    "aiand",
    "aimlapi",
    "alibaba-coding-plan",
    "alibaba-token-plan",
    "anthropic",
    "apple",
    "baseten",
    "bedrock-mantle",
    "cerebras",
    "charm-hyper",
    "cline-pass",
    "cloudflare-ai-gateway",
    "commandcode",
    "coreweave",
    "cursor",
    "deepinfra",
    "deepseek",
    "devin",
    "factory-droid",
    "firepass",
    "fireworks",
    "github-copilot",
    "gitlab-duo-agent",
    "gmi-cloud",
    "google",
    "google-antigravity",
    "google-gemini-cli",
    "google-vertex",
    "groq",
    "helmcode",
    "huggingface",
    "kilo",
    "kimi-code",
    "litellm",
    "llama.cpp",
    "lm-studio",
    "local",
    "meta",
    "mistral",
    "moonshot",
    "muse-code",
    "nanogpt",
    "novita",
    "nvidia",
    "ollama",
    "ollama-cloud",
    "openai",
    "openai-codex",
    "opencode-go",
    "opencode-zen",
    "openrouter",
    "qianfan",
    "qwen-portal",
    "sakana",
    "siliconflow",
    "siliconflow-cn",
    "singularityapi-dev",
    "singularityapi-tech",
    "stepfun",
    "synthetic",
    "together",
    "typesafe",
    "umans",
    "venice",
    "vercel-ai-gateway",
    "vllm",
    "wafer-serverless",
    "web",
    "xai",
    "xai-oauth",
    "xiaomi",
    "xiaomi-token-plan-ams",
    "xiaomi-token-plan-cn",
    "xiaomi-token-plan-sgp",
    "yolo-auto",
    "zai",
    "zenmux",
    "zhipu-coding-plan",
];

/// Release asset for the platform this binary was built for.
pub fn release_asset_name() -> Result<&'static str, HarnessError> {
    let asset = if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        "omp-windows-x64.exe"
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        "omp-linux-x64"
    } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        "omp-linux-arm64"
    } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        "omp-darwin-arm64"
    } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
        "omp-darwin-x64"
    } else {
        return Err(HarnessError::UnsupportedPlatform(format!(
            "{}-{}",
            std::env::consts::OS,
            std::env::consts::ARCH
        )));
    };
    Ok(asset)
}

/// The hash pinned in source for this platform, if any.
pub fn pinned_hash() -> Option<&'static str> {
    if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        Some(OMP_WINDOWS_X64_SHA256)
    } else {
        None
    }
}

/// The pinned release's download size on this platform, when it is pinned.
pub fn pinned_size() -> Option<u64> {
    pinned_hash().map(|_| OMP_WINDOWS_X64_BYTES)
}

/// Where the runtime download is written until it is complete and checked.
pub fn download_part_path(app_data_dir: &Path) -> PathBuf {
    let target = default_binary_path(app_data_dir);
    let dir = target
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| app_data_dir.to_path_buf());
    dir.join(format!(".{}.part", binary_file_name()))
}

/// Remove the leftovers of downloads that can never resume: parts written under the
/// random names earlier builds used, and parts of other runtime versions. The current
/// version's part ([`download_part_path`]) is kept to resume.
pub async fn sweep_stale_downloads(app_data_dir: &Path) {
    let keep = download_part_path(app_data_dir);
    let Some(dir) = keep.parent() else {
        return;
    };
    let Ok(mut entries) = tokio::fs::read_dir(dir).await else {
        return;
    };
    while let Ok(Some(entry)) = entries.next_entry().await {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if path != keep && is_runtime_part(&name) {
            match tokio::fs::remove_file(&path).await {
                Ok(()) => {
                    tracing::info!(target: "shodh::harness", file = %name, "removed a stale runtime download")
                }
                Err(e) => {
                    tracing::debug!(target: "shodh::harness", file = %name, error = %e, "a stale runtime download could not be removed")
                }
            }
        }
    }
}

/// Whether a file name is a runtime download part (`.omp-<version>[.exe][.<id>].part`).
fn is_runtime_part(name: &str) -> bool {
    name.starts_with(".omp-") && name.ends_with(".part") && !name.ends_with(".sha256.part")
}

/// Feed the first `len` bytes of `path` (a kept part) to `hasher`.
async fn hash_prefix(path: &Path, len: u64, hasher: &mut Sha256) -> Result<(), HarnessError> {
    use tokio::io::AsyncReadExt;
    let mut file = tokio::fs::File::open(path).await?;
    let mut left = len;
    let mut buf = vec![0u8; 1 << 16];
    while left > 0 {
        let want = usize::try_from(left.min(buf.len() as u64)).unwrap_or(buf.len());
        let n = file.read(&mut buf[..want]).await?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        left -= n as u64;
    }
    Ok(())
}

/// A download that broke off mid-stream: a dropped connection or a stall is the
/// network (resumable, said as such); anything else a download failure.
fn stream_failure(url: &str, error: reqwest::Error) -> HarnessError {
    if error.is_timeout() || error.is_connect() || error.is_body() {
        tracing::warn!(target: "shodh::harness", %url, error = %error, "the agent runtime download broke off");
        HarnessError::Unreachable(RUNTIME_SOURCE)
    } else {
        HarnessError::Download(format!("{url}: {error}"))
    }
}

/// A request that failed before any answer came back: no connection (offline,
/// DNS, a firewall) or no reply in time. Anything else (an HTTP error status, a
/// broken body) is a download failure.
fn send_failure(url: &str, error: reqwest::Error) -> HarnessError {
    if error.is_connect() || error.is_timeout() {
        tracing::warn!(target: "shodh::harness", %url, error = %error, "the agent runtime download could not connect");
        HarnessError::Unreachable(RUNTIME_SOURCE)
    } else {
        HarnessError::Download(format!("{url}: {error}"))
    }
}

/// `omp-<version>[.exe]`.
pub fn binary_file_name() -> String {
    if cfg!(windows) {
        format!("omp-{OMP_VERSION}.exe")
    } else {
        format!("omp-{OMP_VERSION}")
    }
}

/// `<app_data>/bin/omp-<version>[.exe]`.
pub fn default_binary_path(app_data_dir: &Path) -> PathBuf {
    app_data_dir.join("bin").join(binary_file_name())
}

/// `SHODH_OMP_PATH` if set, else the default location.
pub fn resolve_binary_path(app_data_dir: &Path) -> PathBuf {
    std::env::var_os(OMP_PATH_ENV)
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| default_binary_path(app_data_dir))
}

fn recorded_hash_path(binary: &Path) -> PathBuf {
    let mut name = binary.as_os_str().to_owned();
    name.push(".sha256");
    PathBuf::from(name)
}

/// The hash the binary must have: pinned on Windows x64, otherwise the one
/// recorded by [`fetch_omp`] after verifying against the release checksums.
pub fn expected_hash(binary: &Path) -> Result<String, HarnessError> {
    if let Some(pinned) = pinned_hash() {
        return Ok(pinned.to_string());
    }
    let recorded = std::fs::read_to_string(recorded_hash_path(binary))
        .map_err(|_| HarnessError::NoPinnedHash(std::env::consts::OS.to_string()))?;
    let recorded = recorded.trim().to_ascii_lowercase();
    if recorded.len() == 64 && recorded.chars().all(|c| c.is_ascii_hexdigit()) {
        Ok(recorded)
    } else {
        Err(HarnessError::NoPinnedHash(std::env::consts::OS.to_string()))
    }
}

/// SHA-256 of a file, computed off the async runtime.
pub async fn sha256_file(path: &Path) -> Result<String, HarnessError> {
    let path = path.to_path_buf();
    tokio::task::spawn_blocking(move || -> Result<String, std::io::Error> {
        use std::io::Read;
        let mut file = std::fs::File::open(&path)?;
        let mut hasher = Sha256::new();
        let mut buf = vec![0u8; 1 << 20];
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
        }
        Ok(hex::encode(hasher.finalize()))
    })
    .await
    .map_err(|e| HarnessError::Spawn(format!("hashing task failed: {e}")))?
    .map_err(HarnessError::Io)
}

/// Check the binary exists and matches its expected hash.
pub async fn verify_binary(binary: &Path) -> Result<(), HarnessError> {
    if !binary.is_file() {
        return Err(HarnessError::BinaryMissing {
            path: binary.to_path_buf(),
            version: OMP_VERSION,
        });
    }
    let expected = expected_hash(binary)?;
    let actual = sha256_file(binary).await?;
    if actual.eq_ignore_ascii_case(&expected) {
        Ok(())
    } else {
        // The checksums are for diagnostics: the log keeps them, the message
        // the user reads says what the mismatch means.
        tracing::warn!(target: "shodh::harness", path = %binary.display(), %expected, %actual, "the agent runtime failed its integrity check");
        Err(HarnessError::HashMismatch {
            path: binary.to_path_buf(),
            expected,
            actual,
        })
    }
}

/// Isolated directories for omp under the app data dir.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OmpLayout {
    pub root: PathBuf,
    /// Used as HOME/USERPROFILE so omp never reads the user's own config.
    pub home: PathBuf,
    pub agent_dir: PathBuf,
    /// The runtime's directory for signed-in subscriptions (`omp auth-broker
    /// login`). Only subscription sessions and the sign-in commands use it,
    /// so a stored account token can never stand in for an API key (omp
    /// prefers stored credentials over key variables).
    pub accounts_dir: PathBuf,
    pub temp: PathBuf,
    pub overlay: PathBuf,
    pub sessions: PathBuf,
    /// The private folder of the sessions' system prompt files
    /// ([`SystemPromptFile`]): outside every session's working folder and
    /// every code folder, readable by the user only.
    pub prompts: PathBuf,
    /// Code mode's overlay and guard hook (outside every code folder).
    pub code_overlay: PathBuf,
    pub guard_hook: PathBuf,
}

impl OmpLayout {
    pub fn new(app_data_dir: &Path) -> Self {
        let root = app_data_dir.join("omp");
        let home = root.join("home");
        let code = root.join("code");
        Self {
            agent_dir: home.join(".omp").join("agent"),
            accounts_dir: root.join("accounts"),
            temp: root.join("tmp"),
            overlay: root.join("overlay.yml"),
            sessions: root.join("sessions"),
            prompts: root.join("prompts"),
            code_overlay: code.join("overlay.yml"),
            guard_hook: code.join("guard.js"),
            home,
            root,
        }
    }

    /// Write Code mode's overlay (pinning every one of omp's `settings`, see
    /// [`code_overlay_config`]) and guard hook. Files whose content is
    /// already current are left alone (another Code session may be loading
    /// them).
    pub fn prepare_code(
        &self,
        settings: &serde_json::Map<String, Value>,
    ) -> Result<(), HarnessError> {
        let overlay = serde_json::to_string_pretty(&code_overlay_config(settings))?;
        write_if_changed(&self.code_overlay, &overlay)?;
        write_if_changed(&self.guard_hook, GUARD_HOOK)?;
        Ok(())
    }

    fn create_folders(&self) -> Result<(), HarnessError> {
        for dir in [
            &self.home,
            &self.agent_dir,
            &self.accounts_dir,
            &self.temp,
            &self.sessions,
        ] {
            std::fs::create_dir_all(dir)?;
        }
        Ok(())
    }

    /// Create the directories and (re)write the overlay config.
    pub fn prepare(&self) -> Result<(), HarnessError> {
        self.create_folders()?;
        let overlay = serde_json::to_string_pretty(&overlay_config())?;
        let tmp = self.overlay.with_extension("yml.tmp");
        std::fs::write(&tmp, overlay)?;
        std::fs::rename(&tmp, &self.overlay)?;
        Ok(())
    }

    /// The last `--config` overlay of every session with `provider`'s model
    /// ([`provider_overlay_config`]). Its content depends only on the
    /// provider, so concurrent sessions never write different content to it.
    pub fn provider_overlay(&self, provider: &str) -> PathBuf {
        let safe: String = provider
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.'))
            .collect();
        self.root.join(format!("providers-{safe}.yml"))
    }

    /// The overlay allowing a Code session's `host` tools
    /// ([`host_tools_overlay_config`]), named by the hash of the names.
    pub fn host_tools_overlay(&self, host: &[String]) -> PathBuf {
        let digest = hex::encode(Sha256::digest(host.join(",").as_bytes()));
        self.root
            .join("code")
            .join(format!("host-tools-{}.yml", &digest[..16]))
    }

    /// omp's custom provider config in its agent folder (`models.yml`): the
    /// connected endpoints ([`super::endpoint::models_config`]).
    pub fn models_config(&self) -> PathBuf {
        self.agent_dir.join("models.yml")
    }

    /// Write the endpoints' `models.yml` (JSON, which is YAML), or remove it when
    /// there are none. Content already current is left alone (a session may be
    /// reading it); a new one replaces it at once.
    pub fn write_models_config(&self, config: Option<&Value>) -> Result<(), HarnessError> {
        let path = self.models_config();
        match config {
            Some(config) => write_if_changed(&path, &serde_json::to_string_pretty(config)?),
            None => match std::fs::remove_file(&path) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(e) => Err(e.into()),
            },
        }
    }

    /// Where [`omp_settings`] caches omp's settings (per omp version).
    pub fn code_settings_cache(&self) -> PathBuf {
        self.root
            .join("code")
            .join(format!("settings-{OMP_VERSION}.json"))
    }

    /// An empty working directory for one session.
    pub fn session_dir(&self, session_id: &str) -> Result<PathBuf, HarnessError> {
        let safe: String = session_id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
            .collect();
        let dir = self
            .sessions
            .join(if safe.is_empty() { "session" } else { &safe });
        if dir.exists() {
            std::fs::remove_dir_all(&dir)?;
        }
        std::fs::create_dir_all(&dir)?;
        Ok(dir)
    }

    /// Write one session's system prompt to a new file of the private
    /// [`prompts`](Self::prompts) folder; omp is given its path, never the
    /// text (Windows limits a command line to 32,767 characters, and the
    /// prompt can be longer). The file is removed when the returned value is
    /// dropped. Files a previous run of the app left behind (it stopped before
    /// its sessions ended) are removed before this process writes its first
    /// ([`sweep_left_prompts_once`]).
    pub fn write_system_prompt(&self, text: &str) -> Result<SystemPromptFile, HarnessError> {
        super::run_command::prepare_scratch(&self.prompts).map_err(HarnessError::Spawn)?;
        sweep_left_prompts_once(&self.prompts);
        SystemPromptFile::create(&self.prompts, text)
    }
}

/// Prompt folders this process has swept ([`sweep_left_prompts_once`]).
static SWEPT_PROMPT_DIRS: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashSet<PathBuf>>,
> = std::sync::LazyLock::new(Default::default);

/// How old a prompt file of another process must be before a sweep removes
/// it: omp reads its prompt file as it starts, well within this time, so an
/// older file is no longer needed by any omp (another app instance's
/// included), while a newer one may be about to be read.
const LEFT_PROMPT_AGE: Duration = Duration::from_secs(10 * 60);

/// Remove the files of `dir` older than [`LEFT_PROMPT_AGE`] the first time
/// this process writes a prompt there. Before that first write no session of
/// this process has a file in it, so they were left by an earlier run (it
/// stopped before its sessions ended). The lock is held through the sweep,
/// so a concurrent first write waits for it.
fn sweep_left_prompts_once(dir: &Path) {
    let mut swept = SWEPT_PROMPT_DIRS.lock().unwrap_or_else(|e| e.into_inner());
    if !swept.insert(dir.to_path_buf()) {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let left = entry.metadata().is_ok_and(|meta| {
            meta.is_file()
                && meta
                    .modified()
                    .ok()
                    .and_then(|modified| modified.elapsed().ok())
                    .is_some_and(|age| age > LEFT_PROMPT_AGE)
        });
        if !left {
            continue;
        }
        let path = entry.path();
        if let Err(e) = std::fs::remove_file(&path) {
            tracing::warn!(target: "shodh::harness", path = %path.display(), error = %e, "a system prompt file left by an earlier run could not be removed");
        }
    }
}

/// A session's system prompt in a file of the layout's private prompts
/// folder, passed to omp as `--system-prompt=<path>`. omp 18.4.10 documents
/// the flag as `--system-prompt <text|file>` (docs/cli-reference.md); its
/// resolver reads a value without a line break as a file path and keeps
/// the value as the prompt text only when the file cannot be read. So the
/// path is absolute (omp's working folder differs by mode) and has no line
/// break, and the file exists from before omp starts until the session
/// ends: dropping this value removes it. Its content is never logged.
#[derive(Debug)]
pub struct SystemPromptFile {
    path: PathBuf,
}

impl SystemPromptFile {
    fn create(dir: &Path, text: &str) -> Result<Self, HarnessError> {
        use std::io::Write;
        let name = format!("system-prompt-{}.txt", uuid::Uuid::new_v4().simple());
        let path = std::path::absolute(dir.join(name))?;
        if path.as_os_str().to_string_lossy().contains(['\n', '\r']) {
            return Err(HarnessError::Spawn(format!(
                "the folder {} has a line break in its path, so omp would read the path as \
                 the prompt",
                dir.display()
            )));
        }
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut handle = options.open(&path)?;
        // The file is new and the guard owns it: a failed write removes it.
        let file = Self { path };
        handle.write_all(text.as_bytes())?;
        handle.flush()?;
        Ok(file)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for SystemPromptFile {
    fn drop(&mut self) {
        match std::fs::remove_file(&self.path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                tracing::warn!(target: "shodh::harness", path = %self.path.display(), error = %e, "a session's system prompt file could not be removed");
            }
        }
    }
}

fn write_if_changed(path: &Path, content: &str) -> Result<(), HarnessError> {
    if std::fs::read_to_string(path).is_ok_and(|current| current == content) {
        return Ok(());
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4().simple()));
    std::fs::write(&tmp, content)?;
    if let Err(e) = std::fs::rename(&tmp, path) {
        // Best effort: the temporary copy is useless.
        let _ = std::fs::remove_file(&tmp);
        return Err(e.into());
    }
    Ok(())
}

/// The `--config` overlay. YAML is a superset of JSON, so it is written as
/// JSON. Keys follow the plan's Global Constraints plus every discovery and
/// background-feature toggle observed in omp's `config list`.
pub fn overlay_config() -> Value {
    json!({
        "providers": { "cacheWarming": "off" },
        "retry": { "fallbackChains": { "judge": [] } },
        "memory": { "backend": "off" },
        "memories": { "enabled": false },
        "advisor": { "enabled": false },
        "autolearn": { "enabled": false },
        "lsp": { "enabled": false },
        "marketplace": { "autoUpdate": "off" },
        "dev": { "autoqa": false, "autoqaConsent": "denied" },
        "telemetry": { "otlpExportEnabled": false },
        "skills": {
            "enabled": false,
            "enableCodexUser": false,
            "enableClaudeUser": false,
            "enableClaudeProject": false,
            "enablePiUser": false,
            "enablePiProject": false,
            "enableAgentsUser": false,
            "enableAgentsProject": false,
            "enableSkillCommands": false
        },
        "commands": {
            "enableClaudeUser": false,
            "enableClaudeProject": false,
            "enableOpencodeUser": false,
            "enableOpencodeProject": false
        }
    })
}

/// The provider overlay of a session using `provider` (omp's provider id):
/// every model provider but `provider` is disabled, so background model
/// discovery contacts only the configured provider. omp's `disabledProviders`
/// also names the discovery sources Code mode turns off
/// ([`DISABLED_DISCOVERY`]); it is one list (overlays replace lists), so it
/// carries both, in Research sessions too (they work in an empty folder). The
/// endpoints Shodh adds to omp's `models.yml` ([`super::endpoint::OMP_PROVIDERS`])
/// are disabled in every session but their own the same way.
pub fn provider_overlay_config(provider: &str) -> Value {
    let disabled: Vec<&str> = DISABLED_DISCOVERY
        .iter()
        .chain(OMP_MODEL_PROVIDERS.iter())
        .chain(super::endpoint::OMP_PROVIDERS.iter())
        .copied()
        .filter(|id| *id != provider)
        .collect();
    let mut config = json!({ "disabledProviders": disabled });
    if provider == crate::local_models::OMP_PROVIDER {
        // omp's own values (16384 kept free, the last 20000 kept) are meant for much
        // larger windows: in a built-in model's they leave nothing to summarize, and
        // every answer would start with another summary.
        config["compaction"] = json!({
            "reserveTokens": crate::local_models::MAX_OUTPUT_TOKENS,
            "keepRecentTokens": 6000,
        });
        // An argument omp adds to every tool, and the model's file name: words to read
        // (and, for every call, to write) that change nothing. A step then shows its
        // tool's own label.
        config["tools"] = json!({ "intentTracing": false });
        config["includeModelInPrompt"] = json!(false);
    }
    config
}

/// Full argument list for one session. The system prompt travels in a file
/// ([`SystemPromptFile`]): only its path is on the command line.
pub fn launch_args(
    model_arg: &str,
    overlay: &Path,
    system_prompt_file: &Path,
    thinking: Thinking,
) -> Vec<String> {
    let mut args: Vec<String> = BASE_FLAGS.iter().map(|s| s.to_string()).collect();
    args.push("--thinking".to_string());
    args.push(thinking.flag().to_string());
    args.push(format!("--model={model_arg}"));
    args.push(format!("--config={}", overlay.display()));
    args.push(format!("--system-prompt={}", system_prompt_file.display()));
    args
}

/// The variables of the user's environment omp starts with (see
/// [`child_env`]); MCP servers get these too ([`super::mcp::client`]).
pub(crate) const PASSTHROUGH_VARS: [&str; 18] = [
    // Windows process essentials.
    "SystemRoot",
    "windir",
    "SystemDrive",
    "PATHEXT",
    "COMSPEC",
    "NUMBER_OF_PROCESSORS",
    "PROCESSOR_ARCHITECTURE",
    "OS",
    // Shared.
    "PATH",
    "LANG",
    "LC_ALL",
    "TZ",
    // Corporate proxies, so the configured LLM endpoint stays reachable.
    "HTTPS_PROXY",
    "HTTP_PROXY",
    "NO_PROXY",
    "https_proxy",
    "http_proxy",
    "no_proxy",
];

/// The child's complete environment. Everything else is cleared, so provider
/// keys and tokens in the user's environment never reach omp.
pub fn child_env(
    layout: &OmpLayout,
    model: &OmpModel,
    parent: impl Fn(&str) -> Option<String>,
) -> Vec<(String, EnvValue)> {
    let mut env: Vec<(String, EnvValue)> = PASSTHROUGH_VARS
        .iter()
        .filter_map(|name| parent(name).map(|v| (name.to_string(), EnvValue::Plain(v))))
        .collect();
    let home = layout.home.display().to_string();
    let path = |p: PathBuf| EnvValue::Plain(p.display().to_string());
    env.extend([
        ("HOME".to_string(), EnvValue::Plain(home.clone())),
        ("USERPROFILE".to_string(), EnvValue::Plain(home)),
        (
            "APPDATA".to_string(),
            path(layout.home.join("AppData").join("Roaming")),
        ),
        (
            "LOCALAPPDATA".to_string(),
            path(layout.home.join("AppData").join("Local")),
        ),
        (
            "XDG_CONFIG_HOME".to_string(),
            path(layout.home.join(".config")),
        ),
        (
            "XDG_DATA_HOME".to_string(),
            path(layout.home.join(".local").join("share")),
        ),
        (
            "XDG_STATE_HOME".to_string(),
            path(layout.home.join(".local").join("state")),
        ),
        (
            "XDG_CACHE_HOME".to_string(),
            path(layout.home.join(".cache")),
        ),
        ("TEMP".to_string(), path(layout.temp.clone())),
        ("TMP".to_string(), path(layout.temp.clone())),
        ("TMPDIR".to_string(), path(layout.temp.clone())),
        (
            "PI_CODING_AGENT_DIR".to_string(),
            path(if model.uses_accounts {
                layout.accounts_dir.clone()
            } else {
                layout.agent_dir.clone()
            }),
        ),
        ("PI_AUTO_QA".to_string(), EnvValue::Plain("0".into())),
        ("PI_NO_TITLE".to_string(), EnvValue::Plain("1".into())),
        (
            "OTEL_SDK_DISABLED".to_string(),
            EnvValue::Plain("true".into()),
        ),
        ("NO_COLOR".to_string(), EnvValue::Plain("1".into())),
    ]);
    env.extend(model.env.iter().cloned());
    env
}

/// Everything needed to start one omp process.
#[derive(Debug, Clone)]
pub struct LaunchSpec {
    pub binary: PathBuf,
    pub layout: OmpLayout,
    pub model: OmpModel,
    pub system_prompt: String,
    pub session_id: String,
    /// Code mode: omp's coding tools, confined to this folder. `None` is a
    /// Research session (host tools only).
    pub code: Option<CodeFolder>,
    /// Code mode: the session's host tools (set by `OmpSession::start`).
    pub host_tools: Vec<String>,
    /// Whether the model reasons before answering (the user's setting).
    pub thinking: Thinking,
    /// Code mode in a mode that only reads ([`super::modes::AgentMode::Plan`]):
    /// omp gets only its reading tools ([`super::code_mode::READ_TOOLS`]), and
    /// the guard refuses every edit and write.
    pub code_reads_only: bool,
    /// Creator mode ([`super::modes::AgentMode::creates`]): omp's own git (if it
    /// runs any) finds no repository, so a `.git` a sandboxed command wrote in
    /// the creation folder (fsmonitor, hooks) is never run outside the sandbox.
    /// Set by the session from the profile's mode.
    pub code_no_git: bool,
}

/// Where a Creator session's omp is told git's folder is: a path in Shodh's
/// data that nothing creates, so every git command there fails before it
/// reads any configuration of the creation folder.
pub const NO_GIT_DIR: &str = "creator-no-git";

impl LaunchSpec {
    /// A loggable description: no environment values, no prompt text.
    pub fn describe(&self) -> String {
        let env_names: Vec<&str> = self.model.env.iter().map(|(k, _)| k.as_str()).collect();
        let mode = match &self.code {
            Some(folder) => format!("code in {}", folder.display()),
            None => "research".to_string(),
        };
        format!(
            "omp {} at {} (model {}, provider env {:?}, session {}, {mode})",
            OMP_VERSION,
            self.binary.display(),
            self.model.model_arg,
            env_names,
            self.session_id
        )
    }

    /// omp's id of the session's provider (`anthropic/claude-x` → `anthropic`).
    fn omp_provider(&self) -> &str {
        self.model
            .model_arg
            .split_once('/')
            .map_or(self.model.model_arg.as_str(), |(provider, _)| provider)
    }

    /// The process's arguments and working directory, and the file holding
    /// the system prompt (kept until the session ends). A Code session works
    /// in its folder; a Research session gets an empty one of its own. The
    /// provider overlay is written here and loaded last in both.
    fn command_line(&self) -> Result<(Vec<String>, PathBuf, SystemPromptFile), HarnessError> {
        let provider = self.omp_provider();
        let providers = self.layout.provider_overlay(provider);
        write_if_changed(
            &providers,
            &serde_json::to_string_pretty(&provider_overlay_config(provider))?,
        )?;
        let prompt = self.layout.write_system_prompt(&self.system_prompt)?;
        let (mut args, cwd) = match &self.code {
            None => (
                launch_args(
                    &self.model.model_arg,
                    &self.layout.overlay,
                    prompt.path(),
                    self.thinking,
                ),
                self.layout.session_dir(&self.session_id)?,
            ),
            Some(folder) => (
                code_launch_args(
                    &self.model.model_arg,
                    &self.layout.overlay,
                    &self.layout.code_overlay,
                    &self.layout.guard_hook,
                    prompt.path(),
                    self.thinking,
                    self.code_reads_only,
                ),
                folder.root().to_path_buf(),
            ),
        };
        if self.code.is_some() && !self.host_tools.is_empty() {
            let overlay = self.layout.host_tools_overlay(&self.host_tools);
            write_if_changed(
                &overlay,
                &serde_json::to_string_pretty(&host_tools_overlay_config(&self.host_tools))?,
            )?;
            args.push(format!("--config={}", overlay.display()));
        }
        args.push(format!("--config={}", providers.display()));
        Ok((args, cwd, prompt))
    }

    /// The child's environment: [`child_env`], plus the guard's folder and
    /// the edit format in Code mode.
    fn environment(&self) -> Vec<(String, EnvValue)> {
        let mut env = child_env(&self.layout, &self.model, crate::appimage::system_var);
        if let Some(folder) = &self.code {
            env.push((CODE_ROOT_ENV.to_string(), EnvValue::Plain(folder.display())));
            env.push((
                EDIT_VARIANT_ENV.0.to_string(),
                EnvValue::Plain(EDIT_VARIANT_ENV.1.to_string()),
            ));
            env.push((
                HOST_TOOLS_ENV.to_string(),
                EnvValue::Plain(self.host_tools.join(",")),
            ));
            if self.code_reads_only {
                env.push((READS_ONLY_ENV.to_string(), EnvValue::Plain("1".to_string())));
            }
            if self.code_no_git {
                let missing = self.layout.overlay.with_file_name(NO_GIT_DIR);
                env.push((
                    "GIT_DIR".to_string(),
                    EnvValue::Plain(missing.display().to_string()),
                ));
                env.push((
                    "GIT_CEILING_DIRECTORIES".to_string(),
                    EnvValue::Plain(folder.root().display().to_string()),
                ));
            }
        }
        env
    }
}

/// A running omp process with its pipes, and the file its system prompt is
/// in (keep it until the session ends: dropping it removes the file).
pub struct SidecarProcess {
    pub child: Child,
    pub stdin: ChildStdin,
    pub stdout: ChildStdout,
    pub stderr: ChildStderr,
    pub system_prompt: SystemPromptFile,
}

/// omp's settings as `omp config list --json` reports them in an empty folder
/// of the isolated home (each key with its `value`, if set, and `type`). Read
/// once per omp version and cached in the layout; Code sessions pin all of
/// them ([`code_overlay_config`]), so a Code session does not start without.
pub async fn omp_settings(
    binary: &Path,
    layout: &OmpLayout,
) -> Result<serde_json::Map<String, Value>, HarnessError> {
    let cache = layout.code_settings_cache();
    if let Some(settings) = std::fs::read_to_string(&cache)
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Map<String, Value>>(&text).ok())
        .filter(|settings| !settings.is_empty())
    {
        return Ok(settings);
    }
    let failed = |reason: String| {
        HarnessError::CodeGuard(format!("omp's settings could not be read: {reason}"))
    };
    let output = list_settings(binary, layout).await?.map_err(failed)?;
    if !output.status.success() {
        return Err(failed(format!(
            "{} ({})",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    let settings: serde_json::Map<String, Value> =
        serde_json::from_slice(&output.stdout).map_err(|e| failed(e.to_string()))?;
    if settings.is_empty() {
        return Err(failed("it listed none".to_string()));
    }
    write_if_changed(&cache, &serde_json::to_string(&settings)?)?;
    Ok(settings)
}

/// Run omp once without a model, a key or anything of the user's, so that the system has
/// checked and read the program when the first session starts: that start then takes a
/// second instead of several.
pub async fn warm_up(binary: &Path, layout: &OmpLayout) -> Result<(), HarnessError> {
    verify_binary(binary).await?;
    layout.create_folders()?;
    let output = list_settings(binary, layout)
        .await?
        .map_err(HarnessError::Spawn)?;
    if !output.status.success() {
        return Err(HarnessError::Spawn(output.status.to_string()));
    }
    Ok(())
}

/// `omp config list --json` in an empty folder of the isolated home; the inner error says
/// why it gave no answer.
async fn list_settings(
    binary: &Path,
    layout: &OmpLayout,
) -> Result<Result<std::process::Output, String>, HarnessError> {
    let cwd = layout.root.join("code").join("empty");
    std::fs::create_dir_all(&cwd)?;
    // No model and no credentials: listing settings needs neither.
    let no_model = OmpModel {
        model_arg: String::new(),
        provider_label: "none",
        is_local: true,
        env: Vec::new(),
        warning: None,
        uses_accounts: false,
        config_digest: None,
    };
    let mut command = Command::new(binary);
    command
        .args(["config", "list", "--json"])
        .env_clear()
        .current_dir(&cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    for (name, value) in child_env(layout, &no_model, crate::appimage::system_var) {
        command.env(name, value.as_str());
    }
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    Ok(
        match tokio::time::timeout(Duration::from_secs(60), command.output()).await {
            Ok(output) => output.map_err(|e| e.to_string()),
            Err(_) => Err("it did not answer in time".to_string()),
        },
    )
}

/// Verify the binary, prepare the isolated layout and start omp.
pub async fn spawn(spec: &LaunchSpec) -> Result<SidecarProcess, HarnessError> {
    let started = std::time::Instant::now();
    verify_binary(&spec.binary).await?;
    let verify_ms = started.elapsed().as_millis();
    spec.layout.prepare()?;
    if spec.code.is_some() {
        let settings = omp_settings(&spec.binary, &spec.layout).await?;
        spec.layout.prepare_code(&settings)?;
    }
    let (args, cwd, system_prompt) = spec.command_line()?;

    let mut command = Command::new(&spec.binary);
    command
        .args(args)
        .env_clear()
        .current_dir(&cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    for (name, value) in spec.environment() {
        command.env(name, value.as_str());
    }
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }

    // Never log `command` itself: its Debug output includes the environment.
    tracing::info!(target: "shodh::harness", verify_ms, "starting {}", spec.describe());
    let mut child = command
        .spawn()
        .map_err(|e| HarnessError::Spawn(format!("{}: {e}", spec.binary.display())))?;
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| HarnessError::Spawn("stdin pipe unavailable".into()))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| HarnessError::Spawn("stdout pipe unavailable".into()))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| HarnessError::Spawn("stderr pipe unavailable".into()))?;
    Ok(SidecarProcess {
        child,
        stdin,
        stdout,
        stderr,
        system_prompt,
    })
}

/// Parse a `SHA256SUMS.txt` body and return the hash listed for `asset`.
pub fn hash_from_sums(sums: &str, asset: &str) -> Option<String> {
    sums.lines().find_map(|line| {
        let mut parts = line.split_whitespace();
        let hash = parts.next()?;
        let name = parts.next()?.trim_start_matches('*');
        (name == asset && hash.len() == 64 && hash.chars().all(|c| c.is_ascii_hexdigit()))
            .then(|| hash.to_ascii_lowercase())
    })
}

/// A verified runtime installed by [`fetch_omp`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledRuntime {
    pub path: PathBuf,
    /// SHA-256 the download was verified against.
    pub sha256: String,
}

/// How far the runtime download is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fetching {
    pub downloaded: u64,
    /// The whole size, when it is known.
    pub total: Option<u64>,
    /// The connection failed: it is tried again after a wait.
    pub waiting: bool,
}

/// Download progress, as bytes arrive and whenever it waits to go on.
pub type FetchProgress = dyn Fn(Fetching) + Send + Sync;

/// Why one try at the download ended.
struct Interrupted {
    error: HarnessError,
    /// Trying again may work.
    temporary: Option<Temporary>,
}

impl From<HarnessError> for Interrupted {
    fn from(error: HarnessError) -> Self {
        Self {
            error,
            temporary: None,
        }
    }
}

impl From<std::io::Error> for Interrupted {
    fn from(error: std::io::Error) -> Self {
        HarnessError::from(error).into()
    }
}

/// The answer to a request, or why there is none. An error status is one, but for
/// `allowed`.
async fn answer(
    request: reqwest::RequestBuilder,
    url: &str,
    allowed: Option<reqwest::StatusCode>,
) -> Result<reqwest::Response, Interrupted> {
    let response = request.send().await.map_err(|e| Interrupted {
        temporary: download_retry::of_request(&e),
        error: send_failure(url, e),
    })?;
    match response.error_for_status_ref() {
        Err(e) if Some(response.status()) != allowed => Err(Interrupted {
            temporary: download_retry::of_status(response.status(), response.headers()),
            error: HarnessError::Download(format!("{url}: {e}")),
        }),
        _ => Ok(response),
    }
}

/// Do `attempt`, and again after a wait while its failure may pass
/// ([`download_retry`]). `part` is what arrived so far.
async fn until_done<T, F>(
    part: &Path,
    progress: &FetchProgress,
    attempt: impl Fn() -> F,
) -> Result<T, HarnessError>
where
    F: std::future::Future<Output = Result<T, Interrupted>>,
{
    let mut retries = Retries::new(length(part).await);
    loop {
        let Interrupted { error, temporary } = match attempt().await {
            Ok(done) => return Ok(done),
            Err(interrupted) => interrupted,
        };
        let downloaded = length(part).await;
        let Some(wait) = temporary.and_then(|t| retries.wait(t, downloaded)) else {
            return Err(error);
        };
        tracing::warn!(target: "shodh::harness", %error, seconds = wait.as_secs(), "the agent runtime download was interrupted; it goes on after a wait");
        progress(Fetching {
            downloaded,
            total: pinned_size(),
            waiting: true,
        });
        tokio::time::sleep(wait).await;
    }
}

/// The size of the file at `path`, 0 when there is none.
async fn length(path: &Path) -> u64 {
    tokio::fs::metadata(path).await.map_or(0, |m| m.len())
}

/// One try at the runtime: what is missing of `part` is appended to it. The SHA-256 of
/// the whole file once it is complete.
async fn receive(
    client: &reqwest::Client,
    url: &str,
    part: &Path,
    progress: &FetchProgress,
) -> Result<String, Interrupted> {
    const BEYOND: reqwest::StatusCode = reqwest::StatusCode::RANGE_NOT_SATISFIABLE;
    let kept = length(part).await;
    let mut request = client.get(url);
    if kept > 0 {
        request = request.header(reqwest::header::RANGE, format!("bytes={kept}-"));
    }
    let mut response = answer(request, url, (kept > 0).then_some(BEYOND)).await?;
    if response.status() == BEYOND {
        // The kept part no longer matches the release: start over.
        let _ = tokio::fs::remove_file(part).await;
        response = answer(client.get(url), url, None).await?;
    }
    let resumed = kept > 0 && response.status() == reqwest::StatusCode::PARTIAL_CONTENT;
    let start = if resumed { kept } else { 0 };
    let total = response.content_length().map(|n| n + start);
    let too_large = || HarnessError::Download(format!("{url}: the file is larger than expected"));
    if total.unwrap_or(0) > MAX_DOWNLOAD_BYTES {
        return Err(too_large().into());
    }

    let mut hasher = Sha256::new();
    let mut file = if resumed {
        // The kept bytes count toward the checksum like the new ones.
        hash_prefix(part, start, &mut hasher).await?;
        tokio::fs::OpenOptions::new()
            .append(true)
            .open(part)
            .await?
    } else {
        tokio::fs::File::create(part).await?
    };
    let report = |downloaded| {
        progress(Fetching {
            downloaded,
            total,
            waiting: false,
        })
    };
    let mut written = start;
    report(written);
    let ended = loop {
        let chunk = match response.chunk().await {
            Ok(Some(chunk)) => chunk,
            Ok(None) => break Ok(()),
            Err(e) => {
                break Err(Interrupted {
                    error: stream_failure(url, e),
                    temporary: Some(Temporary::default()),
                })
            }
        };
        written += chunk.len() as u64;
        if written > MAX_DOWNLOAD_BYTES {
            return Err(too_large().into());
        }
        hasher.update(&chunk);
        file.write_all(&chunk).await?;
        report(written);
    };
    file.flush().await?;
    file.sync_all().await?;
    ended?;
    Ok(hex::encode(hasher.finalize()))
}

/// Download the pinned omp release for this platform into
/// `<app_data>/bin`, verify its SHA-256 and move it into place atomically.
/// `progress` is called as bytes arrive. A failure that may pass is tried again from
/// where the download stopped.
pub async fn fetch_omp(
    app_data_dir: &Path,
    progress: &FetchProgress,
) -> Result<InstalledRuntime, HarnessError> {
    let asset = release_asset_name()?;
    let target = default_binary_path(app_data_dir);
    let dir = target
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| app_data_dir.to_path_buf());
    tokio::fs::create_dir_all(&dir).await?;

    let client = reqwest::Client::builder()
        .https_only(true)
        .connect_timeout(Duration::from_secs(30))
        .read_timeout(crate::embeddings::model_store::DEFAULT_IDLE_TIMEOUT)
        .timeout(Duration::from_secs(15 * 60))
        .user_agent(concat!("shodh/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| HarnessError::Download(e.to_string()))?;

    // One fixed name, so a download interrupted (the app closed, the network dropped)
    // resumes where it stopped; leftovers of earlier builds' random names are removed.
    sweep_stale_downloads(app_data_dir).await;
    let temp = download_part_path(app_data_dir);

    let expected = match pinned_hash() {
        Some(hash) => hash.to_string(),
        None => {
            let url = format!("{RELEASE_BASE_URL}/{SHA256SUMS_ASSET}");
            let sums = until_done(&temp, progress, || async {
                let response = answer(client.get(&url), &url, None).await?;
                response.text().await.map_err(|e| Interrupted {
                    error: stream_failure(&url, e),
                    temporary: Some(Temporary::default()),
                })
            })
            .await?;
            hash_from_sums(&sums, asset).ok_or_else(|| {
                HarnessError::UnsupportedPlatform(format!(
                    "the omp {OMP_VERSION} release has no {asset}"
                ))
            })?
        }
    };

    let url = format!("{RELEASE_BASE_URL}/{asset}");
    let result = async {
        let actual =
            until_done(&temp, progress, || receive(&client, &url, &temp, progress)).await?;
        if !actual.eq_ignore_ascii_case(&expected) {
            tracing::warn!(target: "shodh::harness", %url, %expected, %actual, "the downloaded agent runtime failed its integrity check");
            return Err(HarnessError::HashMismatch {
                path: PathBuf::from(&url),
                expected: expected.clone(),
                actual,
            });
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            tokio::fs::set_permissions(&temp, std::fs::Permissions::from_mode(0o755)).await?;
        }
        if pinned_hash().is_none() {
            let record = recorded_hash_path(&target);
            let record_tmp = dir.join(format!(".{}.sha256.part", binary_file_name()));
            tokio::fs::write(&record_tmp, format!("{expected}\n")).await?;
            tokio::fs::rename(&record_tmp, &record).await?;
        }
        tokio::fs::rename(&temp, &target).await?;
        Ok(())
    }
    .await;

    match &result {
        // An interrupted download is kept to resume next time.
        Err(HarnessError::Unreachable(_) | HarnessError::Download(_)) => {}
        // A file that failed its check (or could not be written) is never resumed.
        Err(_) => {
            let _ = tokio::fs::remove_file(&temp).await;
        }
        Ok(()) => {}
    }
    result?;
    tracing::info!(target: "shodh::harness", "installed omp {OMP_VERSION} at {}", target.display());
    Ok(InstalledRuntime {
        path: target,
        sha256: expected,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::model::Secret;

    #[tokio::test]
    async fn stale_runtime_downloads_are_swept_and_the_resumable_one_kept() {
        let tmp = tempfile::tempdir().unwrap();
        let keep = download_part_path(tmp.path());
        let dir = keep.parent().unwrap().to_path_buf();
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&keep, b"partial").unwrap();
        let random = dir.join(format!(".{}.0b6f3c2e.part", binary_file_name()));
        std::fs::write(&random, b"orphan").unwrap();
        let older = dir.join(".omp-1.0.0.exe.part");
        std::fs::write(&older, b"orphan").unwrap();
        let record = dir.join(format!(".{}.sha256.part", binary_file_name()));
        std::fs::write(&record, b"hash").unwrap();
        let unrelated = dir.join("notes.part");
        std::fs::write(&unrelated, b"x").unwrap();
        sweep_stale_downloads(tmp.path()).await;
        assert!(keep.exists(), "the current part resumes");
        assert!(
            !random.exists() && !older.exists(),
            "parts that can never resume go"
        );
        assert!(record.exists() && unrelated.exists(), "other files stay");
    }

    #[tokio::test]
    async fn a_kept_part_is_hashed_like_the_rest_of_the_download() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("part");
        std::fs::write(&path, b"hello world").unwrap();
        let mut resumed = Sha256::new();
        hash_prefix(&path, 5, &mut resumed).await.unwrap();
        resumed.update(b" world");
        let mut whole = Sha256::new();
        whole.update(b"hello world");
        assert_eq!(
            hex::encode(resumed.finalize()),
            hex::encode(whole.finalize())
        );
    }

    /// Serves `answers` over HTTP on this computer, one connection each, and returns the
    /// address and the `Range` each request asked for.
    async fn serve(answers: Vec<Vec<u8>>) -> (String, tokio::task::JoinHandle<Vec<String>>) {
        use tokio::io::AsyncReadExt;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/runtime", listener.local_addr().unwrap());
        let served = tokio::spawn(async move {
            let mut ranges = Vec::new();
            for answer in answers {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    request.push(stream.read_u8().await.unwrap());
                }
                let request = String::from_utf8(request).unwrap().to_ascii_lowercase();
                let range = request.lines().find_map(|l| l.strip_prefix("range: "));
                ranges.push(range.unwrap_or_default().to_string());
                stream.write_all(&answer).await.unwrap();
                stream.shutdown().await.unwrap();
            }
            ranges
        });
        (url, served)
    }

    /// Time is paused, so the client has no time limits of its own here.
    fn plain_client() -> reqwest::Client {
        reqwest::Client::builder().no_proxy().build().unwrap()
    }

    #[tokio::test(start_paused = true)]
    async fn the_runtime_download_goes_on_by_itself() {
        const BODY: &[u8] = b"the runtime, cut in the middle";
        let http = |head: &str, body: &[u8]| {
            let mut answer = format!("HTTP/1.1 {head}\r\nConnection: close\r\n\r\n").into_bytes();
            answer.extend_from_slice(body);
            answer
        };
        let size = BODY.len();
        let (url, served) = serve(vec![
            http(
                "503 Service Unavailable\r\nRetry-After: 40\r\nContent-Length: 0",
                b"",
            ),
            http(&format!("200 OK\r\nContent-Length: {size}"), &BODY[..10]),
            http(
                &format!("206 Partial Content\r\nContent-Length: {}", size - 10),
                &BODY[10..],
            ),
        ])
        .await;
        let tmp = tempfile::tempdir().unwrap();
        let part = tmp.path().join("part");
        let client = plain_client();
        let waits = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = waits.clone();
        let progress = move |p: Fetching| {
            if p.waiting {
                seen.lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(p.downloaded);
            }
        };
        let started = tokio::time::Instant::now();
        let sha = until_done(&part, &progress, || {
            receive(&client, &url, &part, &progress)
        })
        .await
        .unwrap();
        assert_eq!(sha, hex::encode(Sha256::digest(BODY)));
        assert_eq!(std::fs::read(&part).unwrap(), BODY);
        assert_eq!(served.await.unwrap(), ["", "", "bytes=10-"]);
        assert_eq!(*waits.lock().unwrap_or_else(|e| e.into_inner()), [0, 10]);
        assert!(started.elapsed() >= Duration::from_secs(45), "40 s, then 5");
    }

    #[tokio::test(start_paused = true)]
    async fn a_missing_runtime_is_not_asked_for_again() {
        let missing = b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        let (url, served) = serve(vec![missing.to_vec()]).await;
        let tmp = tempfile::tempdir().unwrap();
        let part = tmp.path().join("part");
        let client = plain_client();
        let progress = |p: Fetching| assert!(!p.waiting);
        let error = until_done(&part, &progress, || {
            receive(&client, &url, &part, &progress)
        })
        .await
        .unwrap_err();
        assert!(matches!(error, HarnessError::Download(_)), "{error}");
        assert_eq!(served.await.unwrap(), [""]);
    }

    fn model() -> OmpModel {
        OmpModel {
            model_arg: "anthropic/claude-haiku-4-5".into(),
            provider_label: "Anthropic",
            is_local: false,
            env: vec![(
                "ANTHROPIC_API_KEY".into(),
                EnvValue::Secret(Secret::new("sk-ant-secret")),
            )],
            warning: None,
            uses_accounts: false,
            config_digest: None,
        }
    }

    #[test]
    fn launch_args_carry_the_pinned_flags() {
        let args = launch_args(
            "openai/gpt-5-mini",
            Path::new("/data/omp/overlay.yml"),
            Path::new("/data/omp/prompts/system-prompt-1.txt"),
            Thinking::Off,
        );
        assert_eq!(&args[..10], &BASE_FLAGS.map(String::from));
        assert_eq!(&args[10..12], ["--thinking", "off"]);
        assert!(args.contains(&"--no-tools".to_string()));
        assert!(!args.iter().any(|a| a == "--tools"));
        assert!(args.contains(&"--model=openai/gpt-5-mini".to_string()));
        assert!(args.contains(&"--config=/data/omp/overlay.yml".to_string()));
        // The prompt's file, never its text.
        assert!(args.contains(&"--system-prompt=/data/omp/prompts/system-prompt-1.txt".to_string()));
        assert_eq!(
            args.iter()
                .filter(|a| a.starts_with("--system-prompt"))
                .count(),
            1
        );
    }

    /// Characters CreateProcess gets for `binary` and `args`: each argument
    /// with a separating space and the quotes it may need.
    fn command_line_chars(binary: &Path, args: &[String]) -> usize {
        binary.display().to_string().chars().count()
            + 2
            + args.iter().map(|a| a.chars().count() + 3).sum::<usize>()
    }

    /// Windows' limit on a whole command line (CreateProcess), in characters.
    const WINDOWS_COMMAND_LINE_LIMIT: usize = 32_767;

    /// A system prompt longer than Windows allows on a command line, with
    /// line breaks, non-ASCII text and a final marker, as workspace
    /// instructions and skills make it.
    fn long_prompt() -> String {
        let mut prompt = String::from("You are Shodh.\n");
        let mut n = 0;
        while prompt.chars().count() <= 45_000 {
            n += 1;
            prompt.push_str(&format!(
                "Rule {n}: cite every claim with its passage number — \"quoted\" & <tagged> ✓\n"
            ));
        }
        prompt.push_str("END-OF-PROMPT-MARKER");
        prompt
    }

    #[test]
    fn a_long_system_prompt_travels_in_a_private_file_not_on_the_command_line() {
        let data = tempfile::tempdir().unwrap();
        let code = tempfile::tempdir().unwrap();
        let prompt = long_prompt();
        assert!(prompt.chars().count() > 40_000);
        for folder in [None, Some(CodeFolder::open(code.path()).unwrap())] {
            let label = if folder.is_some() { "code" } else { "research" };
            let launch = LaunchSpec {
                system_prompt: prompt.clone(),
                host_tools: vec!["load_skill".to_string()],
                ..spec(data.path(), folder.clone())
            };
            let (args, cwd, file) = launch.command_line().unwrap();
            let chars = command_line_chars(&launch.binary, &args);
            assert!(chars < 8_000, "{label}: {chars} characters");
            assert!(chars < WINDOWS_COMMAND_LINE_LIMIT / 4);
            assert!(
                !args
                    .iter()
                    .any(|a| a.contains("Rule 1:") || a.contains("END-OF-PROMPT")),
                "{label}: prompt text on the command line"
            );
            // The one --system-prompt names the file, by an absolute path
            // (omp's working folder differs by mode) without a line break
            // (omp would read it as the prompt itself).
            let flags: Vec<&String> = args
                .iter()
                .filter(|a| a.starts_with("--system-prompt"))
                .collect();
            assert_eq!(flags.len(), 1, "{label}");
            let path = PathBuf::from(flags[0].trim_start_matches("--system-prompt="));
            assert_eq!(path, file.path());
            assert!(path.is_absolute(), "{label}: {}", path.display());
            assert!(!flags[0].contains(['\n', '\r']));
            // In the private prompts folder: never in omp's working folder,
            // the code folder, or where omp looks for its own prompt files.
            assert!(path.starts_with(&launch.layout.prompts), "{label}");
            assert!(!path.starts_with(&cwd), "{label}");
            assert!(!path.starts_with(code.path()), "{label}");
            let name = path.file_name().unwrap().to_string_lossy().to_string();
            assert!(name.starts_with("system-prompt-") && name.ends_with(".txt"));
            // Exactly the prompt, byte for byte.
            assert_eq!(std::fs::read_to_string(&path).unwrap(), prompt, "{label}");
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
                assert_eq!(mode(&path), 0o600, "{label}");
                assert_eq!(mode(&launch.layout.prompts), 0o700, "{label}");
            }
            // The session's end removes it.
            drop(file);
            assert!(
                !path.exists(),
                "{label}: the prompt file outlived its session"
            );
        }
    }

    #[test]
    fn launch_command_lines_stay_far_below_the_windows_limit() {
        let data = tempfile::tempdir().unwrap();
        let code = tempfile::tempdir().unwrap();
        let prompt = long_prompt();
        for folder in [None, Some(CodeFolder::open(code.path()).unwrap())] {
            for system_prompt in ["Be brief.".to_string(), prompt.clone()] {
                for host_tools in [
                    Vec::new(),
                    vec!["enola__explore".to_string(), "load_skill".to_string()],
                ] {
                    let launch = LaunchSpec {
                        system_prompt: system_prompt.clone(),
                        host_tools,
                        ..spec(data.path(), folder.clone())
                    };
                    let (args, _, _file) = launch.command_line().unwrap();
                    let chars = command_line_chars(&launch.binary, &args);
                    assert!(
                        chars < 8_000,
                        "code: {}, prompt of {} characters: {chars} on the command line",
                        folder.is_some(),
                        system_prompt.chars().count()
                    );
                }
            }
        }
    }

    #[test]
    fn concurrent_sessions_get_their_own_prompt_files_and_leftovers_are_swept() {
        let data = tempfile::tempdir().unwrap();
        let layout = OmpLayout::new(data.path());
        // A file an earlier run left (it stopped before its session ended),
        // and one another app instance just wrote for an omp still starting.
        std::fs::create_dir_all(&layout.prompts).unwrap();
        let left = layout.prompts.join("system-prompt-left.txt");
        std::fs::write(&left, "old instructions").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&left)
            .unwrap()
            .set_modified(std::time::SystemTime::now() - 2 * LEFT_PROMPT_AGE)
            .unwrap();
        let starting = layout.prompts.join("system-prompt-starting.txt");
        std::fs::write(&starting, "another instance's instructions").unwrap();
        let first = layout.write_system_prompt("first").unwrap();
        assert!(!left.exists(), "a leftover prompt file was kept");
        assert!(
            starting.exists(),
            "a file an omp may still read was removed"
        );
        // Later sessions never remove a live session's file.
        let second = layout.write_system_prompt("second").unwrap();
        assert_ne!(first.path(), second.path());
        assert_eq!(std::fs::read_to_string(first.path()).unwrap(), "first");
        assert_eq!(std::fs::read_to_string(second.path()).unwrap(), "second");
        let first_path = first.path().to_path_buf();
        drop(first);
        assert!(!first_path.exists());
        assert_eq!(std::fs::read_to_string(second.path()).unwrap(), "second");
    }

    #[test]
    fn think_before_answering_maps_to_the_thinking_flag() {
        // Off by default: no reasoning is requested.
        assert_eq!(Thinking::default(), Thinking::Off);
        assert_eq!(Thinking::from_setting(false).flag(), "off");
        assert_eq!(Thinking::from_setting(true).flag(), "low");
        let data = tempfile::tempdir().unwrap();
        let code = tempfile::tempdir().unwrap();
        for folder in [None, Some(CodeFolder::open(code.path()).unwrap())] {
            for (setting, flag) in [(false, "off"), (true, "low")] {
                let launch = LaunchSpec {
                    thinking: Thinking::from_setting(setting),
                    ..spec(data.path(), folder.clone())
                };
                let (args, _, _) = launch.command_line().unwrap();
                let at = args.iter().position(|a| a == "--thinking").unwrap();
                assert_eq!(args[at + 1], flag, "code: {}", folder.is_some());
                assert_eq!(args.iter().filter(|a| *a == "--thinking").count(), 1);
            }
        }
    }

    #[test]
    fn child_env_is_isolated_and_whitelisted() {
        let layout = OmpLayout::new(Path::new("/data"));
        let env = child_env(&layout, &model(), |name| match name {
            "PATH" => Some("/usr/bin".into()),
            "OPENAI_API_KEY" => Some("leak".into()),
            _ => None,
        });
        let get = |k: &str| {
            env.iter()
                .find(|(n, _)| n == k)
                .map(|(_, v)| v.as_str().to_string())
        };
        assert_eq!(get("PATH").as_deref(), Some("/usr/bin"));
        assert_eq!(get("OPENAI_API_KEY"), None);
        assert_eq!(get("HOME"), Some(layout.home.display().to_string()));
        assert_eq!(get("USERPROFILE"), Some(layout.home.display().to_string()));
        assert_eq!(get("PI_AUTO_QA").as_deref(), Some("0"));
        assert_eq!(get("OTEL_SDK_DISABLED").as_deref(), Some("true"));
        assert_eq!(get("ANTHROPIC_API_KEY").as_deref(), Some("sk-ant-secret"));
        assert!(!format!("{env:?}").contains("sk-ant-secret"));
    }

    #[test]
    fn only_subscription_sessions_read_the_accounts_directory() {
        let layout = OmpLayout::new(Path::new("/data"));
        let agent_dir = |model: &OmpModel| {
            child_env(&layout, model, |_| None)
                .into_iter()
                .find(|(n, _)| n == "PI_CODING_AGENT_DIR")
                .map(|(_, v)| v.as_str().to_string())
        };
        assert_eq!(
            agent_dir(&model()),
            Some(layout.agent_dir.display().to_string()),
            "an API-key session never sees a signed-in account"
        );
        let account = OmpModel {
            model_arg: "anthropic/claude-opus-5-5".into(),
            env: Vec::new(),
            uses_accounts: true,
            config_digest: None,
            ..model()
        };
        assert_eq!(
            agent_dir(&account),
            Some(layout.accounts_dir.display().to_string())
        );
        assert_ne!(layout.accounts_dir, layout.agent_dir);
    }

    #[test]
    fn describe_never_contains_secrets() {
        let spec = LaunchSpec {
            binary: PathBuf::from("/data/bin/omp"),
            layout: OmpLayout::new(Path::new("/data")),
            model: model(),
            system_prompt: "private instructions".into(),
            session_id: "s1".into(),
            code: None,
            host_tools: Vec::new(),
            thinking: Thinking::Off,
            code_reads_only: false,
            code_no_git: false,
        };
        let text = spec.describe();
        assert!(text.contains("ANTHROPIC_API_KEY"));
        assert!(!text.contains("sk-ant-secret"));
        assert!(!text.contains("private instructions"));
    }

    fn spec(data: &Path, code: Option<CodeFolder>) -> LaunchSpec {
        LaunchSpec {
            binary: data.join("bin").join("omp"),
            layout: OmpLayout::new(data),
            model: model(),
            system_prompt: "prompt".into(),
            session_id: "s1".into(),
            code,
            host_tools: Vec::new(),
            thinking: Thinking::default(),
            code_reads_only: false,
            code_no_git: false,
        }
    }

    #[test]
    fn research_sessions_run_without_tools_in_an_empty_folder() {
        let data = tempfile::tempdir().unwrap();
        let spec = spec(data.path(), None);
        let (args, cwd, _prompt) = spec.command_line().unwrap();
        assert_eq!(&args[..10], &BASE_FLAGS.map(String::from));
        assert!(!args
            .iter()
            .any(|a| a.starts_with("--tools") || a.starts_with("--hook")));
        assert_eq!(cwd, spec.layout.sessions.join("s1"));
        assert_eq!(std::fs::read_dir(&cwd).unwrap().count(), 0);
        assert_provider_overlay_is_last(&spec, &args);
        let env = spec.environment();
        assert!(!env
            .iter()
            .any(|(k, _)| k == CODE_ROOT_ENV || k == EDIT_VARIANT_ENV.0));
    }

    #[test]
    fn code_sessions_run_with_the_code_tools_in_the_code_folder() {
        let data = tempfile::tempdir().unwrap();
        let code = tempfile::tempdir().unwrap();
        std::fs::write(code.path().join("main.rs"), "fn main() {}").unwrap();
        let folder = CodeFolder::open(code.path()).unwrap();
        let spec = spec(data.path(), Some(folder.clone()));
        let settings = crate::harness::code_mode::tests::omp_settings_fixture();
        spec.layout.prepare_code(&settings).unwrap();
        let (args, cwd, _prompt) = spec.command_line().unwrap();
        // omp's shell is off: commands run through Shodh's run_command.
        assert!(args.contains(&"--tools=read,grep,glob,ast_grep,edit,write".to_string()));
        for tool in crate::harness::code_mode::OMP_EXECUTION_TOOLS {
            assert!(
                !args.iter().any(|a| a.starts_with("--tools=")
                    && a.trim_start_matches("--tools=")
                        .split(',')
                        .any(|t| t == tool)),
                "{tool} enabled"
            );
        }
        assert!(!args.iter().any(|a| a == "--no-tools" || a == "--no-ui"));
        assert!(args.contains(&format!("--hook={}", spec.layout.guard_hook.display())));
        assert!(args.contains(&format!("--config={}", spec.layout.code_overlay.display())));
        // The folder is worked in, never emptied.
        assert_eq!(cwd, folder.root());
        assert!(code.path().join("main.rs").exists());
        // The guard and overlay live in app data, outside the code folder.
        assert_eq!(
            std::fs::read_to_string(&spec.layout.guard_hook).unwrap(),
            GUARD_HOOK
        );
        let overlay: Value =
            serde_json::from_str(&std::fs::read_to_string(&spec.layout.code_overlay).unwrap())
                .unwrap();
        assert_eq!(overlay, code_overlay_config(&settings));
        assert!(!spec.layout.guard_hook.starts_with(folder.root()));
        let env = spec.environment();
        let get = |k: &str| {
            env.iter()
                .find(|(n, _)| n == k)
                .map(|(_, v)| v.as_str().to_string())
        };
        assert_eq!(get(CODE_ROOT_ENV), Some(folder.display()));
        assert_eq!(get(EDIT_VARIANT_ENV.0).as_deref(), Some("replace"));
        // Only a Creator session hides git from omp.
        assert_eq!(get("GIT_DIR"), None);
        assert!(spec.describe().contains("code in"));
        assert_provider_overlay_is_last(&spec, &args);
    }

    #[test]
    fn a_creator_session_gives_omp_no_git_repository() {
        let data = tempfile::tempdir().unwrap();
        let code = tempfile::tempdir().unwrap();
        let folder = CodeFolder::open(code.path()).unwrap();
        let launch = LaunchSpec {
            code_no_git: true,
            ..spec(data.path(), Some(folder.clone()))
        };
        let env = launch.environment();
        let get = |k: &str| {
            env.iter()
                .find(|(n, _)| n == k)
                .map(|(_, v)| v.as_str().to_string())
        };
        let git_dir = PathBuf::from(get("GIT_DIR").expect("GIT_DIR"));
        // In Shodh's data, never in the creation folder, and never made.
        assert!(git_dir.starts_with(data.path()));
        assert!(!git_dir.starts_with(folder.root()));
        assert!(!git_dir.exists());
        assert_eq!(get("GIT_CEILING_DIRECTORIES"), Some(folder.display()));
    }

    #[test]
    fn code_sessions_name_their_host_tools_to_omp_and_the_guard() {
        let data = tempfile::tempdir().unwrap();
        let code = tempfile::tempdir().unwrap();
        let host = vec!["enola__explore".to_string(), "load_skill".to_string()];
        let launch = LaunchSpec {
            host_tools: host.clone(),
            ..spec(data.path(), Some(CodeFolder::open(code.path()).unwrap()))
        };
        let (args, _, _) = launch.command_line().unwrap();
        let overlay = launch.layout.host_tools_overlay(&host);
        let flag = format!("--config={}", overlay.display());
        let code_overlay = format!("--config={}", launch.layout.code_overlay.display());
        let at = |flag: &str| args.iter().position(|a| a == flag).unwrap();
        assert!(at(&code_overlay) < at(&flag), "after Code mode's overlay");
        assert_provider_overlay_is_last(&launch, &args);
        let written: Value =
            serde_json::from_str(&std::fs::read_to_string(&overlay).unwrap()).unwrap();
        assert_eq!(written, host_tools_overlay_config(&host));
        let env = launch.environment();
        assert!(env
            .iter()
            .any(|(k, v)| k == HOST_TOOLS_ENV && v.as_str() == "enola__explore,load_skill"));
        // Without host tools there is no overlay; Research sessions never get one.
        let plain = spec(data.path(), Some(CodeFolder::open(code.path()).unwrap()));
        let (args, _, _) = plain.command_line().unwrap();
        assert!(!args.iter().any(|a| a.contains("host-tools-")));
        let research = LaunchSpec {
            host_tools: host,
            ..spec(data.path(), None)
        };
        let (args, _, _) = research.command_line().unwrap();
        assert!(!args.iter().any(|a| a.contains("host-tools-")));
        assert!(!research
            .environment()
            .iter()
            .any(|(k, _)| k == HOST_TOOLS_ENV));
    }

    /// The provider overlay is written and loaded after every other overlay
    /// (lists are replaced, so the last `disabledProviders` is the one used).
    fn assert_provider_overlay_is_last(spec: &LaunchSpec, args: &[String]) {
        let path = spec.layout.provider_overlay("anthropic");
        let configs: Vec<&String> = args.iter().filter(|a| a.starts_with("--config=")).collect();
        assert_eq!(
            configs.last().map(|a| a.as_str()),
            Some(format!("--config={}", path.display()).as_str())
        );
        let written: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(written, provider_overlay_config("anthropic"));
    }

    #[test]
    fn the_endpoints_config_is_written_to_the_agent_folder_and_removed() {
        let data = tempfile::tempdir().unwrap();
        let layout = OmpLayout::new(data.path());
        let path = layout.models_config();
        assert_eq!(path, layout.agent_dir.join("models.yml"));
        layout.write_models_config(None).unwrap();
        assert!(!path.exists());
        let config =
            json!({"providers": {"shodh-custom": {"baseUrl": "http://127.0.0.1:8000/v1"}}});
        layout.write_models_config(Some(&config)).unwrap();
        let written: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(written, config);
        layout.write_models_config(None).unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn only_the_configured_provider_stays_enabled() {
        let overlay = provider_overlay_config("anthropic");
        let disabled: Vec<&str> = overlay["disabledProviders"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        assert!(!disabled.contains(&"anthropic"));
        // Keyless catalogs and local servers observed during discovery.
        for other in [
            "venice",
            "zenmux",
            "kilo",
            "commandcode",
            "charm-hyper",
            "alibaba-coding-plan",
            "ollama",
            "llama.cpp",
            "lm-studio",
            "openrouter",
            "openai",
            "google",
            "xai",
        ] {
            assert!(disabled.contains(&other), "{other} enabled");
        }
        // Code mode's discovery sources share the list.
        for source in DISABLED_DISCOVERY {
            assert!(disabled.contains(&source), "{source} enabled");
        }
        // So are the endpoints Shodh adds, in every session but their own.
        for endpoint in super::super::endpoint::OMP_PROVIDERS {
            assert!(disabled.contains(&endpoint), "{endpoint} enabled");
            assert!(
                !OMP_MODEL_PROVIDERS.contains(&endpoint),
                "never an omp provider id"
            );
        }
        let own: Vec<String> = provider_overlay_config("shodh-sarvam")["disabledProviders"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_string())
            .collect();
        assert!(!own.iter().any(|p| p == "shodh-sarvam"));
        assert!(own.iter().any(|p| p == "shodh-custom"));
        // Only a built-in model's window needs its own compaction limits.
        assert!(provider_overlay_config("shodh-sarvam")["compaction"].is_null());
        assert!(provider_overlay_config("shodh-sarvam")["tools"].is_null());
        let built_in = provider_overlay_config(crate::local_models::OMP_PROVIDER);
        assert_eq!(built_in["tools"]["intentTracing"], json!(false));
        let limit = |name: &str| built_in["compaction"][name].as_u64().unwrap();
        assert!(
            limit("reserveTokens") + limit("keepRecentTokens")
                < u64::from(crate::local_models::catalog::CONTEXT_TOKENS) / 2
        );
        assert_eq!(
            disabled.len(),
            DISABLED_DISCOVERY.len()
                + OMP_MODEL_PROVIDERS.len()
                + super::super::endpoint::OMP_PROVIDERS.len()
                - 1
        );
        // Every provider Shodh maps to omp is one omp knows.
        for provider in [
            "openrouter",
            "anthropic",
            "openai",
            "google",
            "xai",
            "ollama",
        ] {
            assert!(OMP_MODEL_PROVIDERS.contains(&provider), "{provider}");
        }
        let layout = OmpLayout::new(Path::new("/data"));
        assert!(layout
            .provider_overlay("ollama")
            .ends_with("providers-ollama.yml"));
        assert!(layout
            .provider_overlay("../x")
            .ends_with("providers-..x.yml"));
    }

    #[test]
    fn overlay_disables_background_features() {
        let overlay = overlay_config();
        assert_eq!(overlay["providers"]["cacheWarming"], "off");
        assert_eq!(overlay["retry"]["fallbackChains"]["judge"], json!([]));
        assert_eq!(overlay["memory"]["backend"], "off");
        assert_eq!(overlay["skills"]["enabled"], false);
        assert_eq!(overlay["telemetry"]["otlpExportEnabled"], false);
    }

    #[test]
    fn sums_parsing_finds_the_asset() {
        let sums = format!(
            "{}  omp-linux-x64\n{} *omp-windows-x64.exe\n",
            "a".repeat(64),
            OMP_WINDOWS_X64_SHA256
        );
        assert_eq!(hash_from_sums(&sums, "omp-linux-x64"), Some("a".repeat(64)));
        assert_eq!(
            hash_from_sums(&sums, "omp-windows-x64.exe").as_deref(),
            Some(OMP_WINDOWS_X64_SHA256)
        );
        assert_eq!(hash_from_sums(&sums, "omp-darwin-arm64"), None);
        assert_eq!(hash_from_sums("zz  omp-linux-x64", "omp-linux-x64"), None);
    }

    #[tokio::test]
    async fn binary_verification_checks_existence_and_hash() {
        let dir = std::env::temp_dir().join(format!("shodh-omp-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let missing = dir.join("omp.exe");
        assert!(matches!(
            verify_binary(&missing).await,
            Err(HarnessError::BinaryMissing { .. })
        ));
        std::fs::write(&missing, b"not omp").unwrap();
        assert_eq!(
            sha256_file(&missing).await.unwrap(),
            hex::encode(Sha256::digest(b"not omp"))
        );
        if pinned_hash().is_some() {
            assert!(matches!(
                verify_binary(&missing).await,
                Err(HarnessError::HashMismatch { .. })
            ));
        } else {
            std::fs::write(
                recorded_hash_path(&missing),
                format!("{}\n", sha256_file(&missing).await.unwrap()),
            )
            .unwrap();
            assert!(verify_binary(&missing).await.is_ok());
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
