//! Pinned search models (E5 embeddings + cross-encoder reranker): status,
//! verified download and install.
//!
//! Every artifact is pinned to an exact Hugging Face revision, byte size and
//! SHA-256. Downloads stream into `<file>.part`, resume from an existing
//! `.part` with an HTTP `Range` request, are hashed while they arrive and are
//! moved into place atomically only after the hash matches. A `.part` that
//! fails verification is deleted.
//!
//! Hashing the 555 MB E5 model on every start would cost seconds, so after a
//! successful verification a sidecar `<file>.verified` stamp records the
//! file's size, modification time and the pinned hash. A later status check
//! trusts the file while all three still match; a changed pin, size or mtime
//! forces a full re-hash.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::time::{Duration, UNIX_EPOCH};

use async_trait::async_trait;
use bytes::Bytes;
use futures::{Stream, StreamExt};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;

use super::e5::E5Variant;
use crate::download_retry::{self, Retries, Temporary};

/// Directory (under the model root) holding the E5 embedding model.
pub const E5_DIR: &str = "multilingual-e5-base";
/// Directory (under the model root) holding the cross-encoder reranker.
pub const RERANKER_DIR: &str = "ms-marco-MiniLM-L6-v2";

/// Default inactivity limit for a single read from the network.
pub const DEFAULT_IDLE_TIMEOUT: Duration = Duration::from_secs(60);

const PART_SUFFIX: &str = "part";
const STAMP_SUFFIX: &str = "verified";
const HASH_BUFFER: usize = 1 << 20;

/// One pinned file of the search model set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelArtifact {
    /// Human-readable name, used in progress events and errors.
    pub name: String,
    /// Revision-pinned download URL.
    pub url: String,
    /// Lower-case hex SHA-256 of the file contents.
    pub sha256: String,
    /// Exact size in bytes.
    pub size: u64,
    /// Destination relative to the model root (forward slashes).
    pub relative_path: String,
}

impl ModelArtifact {
    fn new(name: &str, url: &str, sha256: &str, size: u64, relative_path: &str) -> Self {
        Self {
            name: name.to_string(),
            url: url.to_string(),
            sha256: sha256.to_string(),
            size,
            relative_path: relative_path.to_string(),
        }
    }
}

/// The pinned file of one E5 export ([`E5Variant`]).
///
/// fp16 (`model_O4.onnx`, 555 MB) runs on a graphics card or the CPU; int8
/// (`model_qint8_avx512_vnni.onnx`, 279 MB) on the CPU, about 3x faster
/// there. Hashes are SHA-256 of the file contents, measured from these exact
/// revision URLs (they equal Hugging Face's LFS object ids, not the Xet
/// storage ids that appear in CDN redirect URLs).
pub fn e5_model_artifact(variant: E5Variant) -> ModelArtifact {
    match variant {
        E5Variant::Fp16 => ModelArtifact::new(
            "Standard search model",
            "https://huggingface.co/intfloat/multilingual-e5-base/resolve/d128750597153bb5987e10b1c3493a34e5a4502a/onnx/model_O4.onnx",
            "f60256a833caee5c75a3903e589116752ee016ca7bc16f9b96e4db09984c5703",
            554_948_118,
            "multilingual-e5-base/model_O4.onnx",
        ),
        E5Variant::Int8 => ModelArtifact::new(
            "Faster search model",
            "https://huggingface.co/intfloat/multilingual-e5-base/resolve/d128750597153bb5987e10b1c3493a34e5a4502a/onnx/model_qint8_avx512_vnni.onnx",
            "2523551878658b305550d8759443822dbfda9ed9c8012ef2c354ba2c5b9de503",
            278_686_411,
            "multilingual-e5-base/model_qint8_avx512_vnni.onnx",
        ),
    }
}

/// The pinned E5 + reranker artifacts with both E5 exports (≈897 MB): what
/// the evals and model-backed tests install. The app installs only the
/// exports its machine and index need ([`search_model_artifacts_for`]).
pub fn search_model_artifacts() -> Vec<ModelArtifact> {
    search_model_artifacts_for(&E5Variant::ALL)
}

/// The E5 files of `variants` (in [`E5Variant::ALL`] order, each once), the
/// E5 tokenizer and the reranker: ≈342 MB with int8 only, ≈618 MB with fp16
/// only.
pub fn search_model_artifacts_for(variants: &[E5Variant]) -> Vec<ModelArtifact> {
    let mut artifacts: Vec<ModelArtifact> = E5Variant::ALL
        .into_iter()
        .filter(|v| variants.contains(v))
        .map(e5_model_artifact)
        .collect();
    artifacts.extend(shared_search_artifacts());
    artifacts
}

/// The files every set of search models has: the E5 tokenizer (both exports
/// read it) and the reranker.
fn shared_search_artifacts() -> Vec<ModelArtifact> {
    vec![
        ModelArtifact::new(
            "E5 tokenizer",
            "https://huggingface.co/intfloat/multilingual-e5-base/resolve/d128750597153bb5987e10b1c3493a34e5a4502a/onnx/tokenizer.json",
            "62c24cdc13d4c9952d63718d6c9fa4c287974249e16b7ade6d5a85e7bbb75626",
            17_082_660,
            "multilingual-e5-base/tokenizer.json",
        ),
        ModelArtifact::new(
            "Reranker model",
            "https://huggingface.co/cross-encoder/ms-marco-MiniLM-L6-v2/resolve/233902d25c440f23af6f7d6e94d2946bac0bee0a/onnx/model_O4.onnx",
            "b232c2eeedd97a593edc177e3ce4cbd1d6c8f6d8f61a5c201cd0cdeb8134da18",
            45_516_616,
            "ms-marco-MiniLM-L6-v2/model_O4.onnx",
        ),
        ModelArtifact::new(
            "Reranker tokenizer",
            "https://huggingface.co/cross-encoder/ms-marco-MiniLM-L6-v2/resolve/233902d25c440f23af6f7d6e94d2946bac0bee0a/tokenizer.json",
            "d241a60d5e8f04cc1b2b3e9ef7a4921b27bf526d9f6050ab90f9267a1f9e5c66",
            711_396,
            "ms-marco-MiniLM-L6-v2/tokenizer.json",
        ),
    ]
}

/// Directory (under the model root) holding the answer-checking (NLI) model.
pub const ANSWER_CHECK_DIR: &str = "nli-deberta-v3-xsmall";

/// The pinned answer-checking model (≈96 MB): `cross-encoder/nli-deberta-v3-xsmall`,
/// its quantised ONNX export, tokenizer and config (the config carries the
/// label order the loader checks). Optional: without it, answers are checked
/// with the reranker and number checks only.
///
/// The ONNX hash is Hugging Face's LFS object id at this revision; the
/// tokenizer and config are plain git files, hashed after download from the
/// same revision URLs.
pub fn answer_check_artifacts() -> Vec<ModelArtifact> {
    const REVISION: &str = "https://huggingface.co/cross-encoder/nli-deberta-v3-xsmall/resolve/a150876415327c80daeff35ca6f68f5ed8cf5c24";
    vec![
        ModelArtifact::new(
            "Answer checking model",
            &format!("{REVISION}/onnx/model_quint8_avx2.onnx"),
            "21b14751a95520953bfcc607ceeb617de7cbeaeb6d60f4c8966716c743985337",
            87_377_068,
            "nli-deberta-v3-xsmall/model_quint8_avx2.onnx",
        ),
        ModelArtifact::new(
            "Answer checking tokenizer",
            &format!("{REVISION}/tokenizer.json"),
            "5124ef2ead1a10a717703bc436de7f353da76d6340e4587719b42b1693707964",
            8_656_624,
            "nli-deberta-v3-xsmall/tokenizer.json",
        ),
        ModelArtifact::new(
            "Answer checking config",
            &format!("{REVISION}/config.json"),
            "8d9f07bf7ba54a6fc3b1962483056f94c39dcf188db4cf61843e1c88f94b2342",
            1_053,
            "nli-deberta-v3-xsmall/config.json",
        ),
    ]
}

/// Directory (under the model root) holding the table model.
pub const TABLE_MODEL_DIR: &str = "docling-tables";

/// The pinned table model (≈212 MB): docling.rs's ONNX exports of the Heron
/// layout detector (int8; finds table regions on a page) and of TableFormer
/// (fp16-weight encoder, int8 decoder and the bbox head with its external-data
/// sidecar; recovers rows, columns, spans and header cells). Optional: without
/// it tables come from the layout heuristics only.
///
/// The files are the assets of docling.rs's `models-v1` GitHub release. A
/// release tag can be re-pointed, so the SHA-256 (GitHub's published asset
/// digest) and size are what pin them; a replaced asset fails verification.
/// Weights: Heron is Apache-2.0 (`docling-project/docling-layout-heron`),
/// TableFormer is CDLA-Permissive-2.0 / Apache-2.0
/// (`docling-project/docling-models`); the exports and runtime are MIT.
/// `bbox.onnx.data` must sit next to `bbox.onnx` under exactly that name:
/// ONNX Runtime resolves external weights by the name stored in the graph.
pub fn table_model_artifacts() -> Vec<ModelArtifact> {
    const RELEASE: &str =
        "https://github.com/docling-project/docling.rs/releases/download/models-v1";
    vec![
        ModelArtifact::new(
            "Table region detector",
            &format!("{RELEASE}/layout_heron_int8.onnx"),
            "d0eb9da0515a2121a20c3262f49ec4761109da45423b37c14b8b98b9759499b5",
            68_695_321,
            "docling-tables/layout_heron_int8.onnx",
        ),
        ModelArtifact::new(
            "Table structure encoder",
            &format!("{RELEASE}/encoder_fp16.onnx"),
            "d7bc9886f80c40ac5f1286f8de4c03059bd9e8e5d710ac20fefe824c4eeab414",
            54_040_666,
            "docling-tables/encoder_fp16.onnx",
        ),
        ModelArtifact::new(
            "Table structure decoder",
            &format!("{RELEASE}/decoder_int8.onnx"),
            "e51da7605c47a072e47b385bf3052671c5a66f17a0044723a243fc6ec841087e",
            49_877_556,
            "docling-tables/decoder_int8.onnx",
        ),
        ModelArtifact::new(
            "Table cell box head",
            &format!("{RELEASE}/bbox.onnx"),
            "40bd7897bef9b1f152ca8132b07691464db6444df7e3c5cb6f5d7451b8356054",
            52_225,
            "docling-tables/bbox.onnx",
        ),
        ModelArtifact::new(
            "Table cell box weights",
            &format!("{RELEASE}/bbox.onnx.data"),
            "7610e2593bfaecd72a535370f06e8c2468f9bf208bd2abe46cc727dda0a11392",
            39_649_280,
            "docling-tables/bbox.onnx.data",
        ),
    ]
}

/// Directory (under the model root) holding the OCR model.
pub const OCR_MODEL_DIR: &str = "pp-ocrv6";

/// The pinned OCR model (about 31 MB): PaddleOCR's PP-OCRv6 small text
/// detector and small text recogniser (Apache-2.0), the official ONNX exports
/// from Hugging Face, each with its `inference.yml` (the detector's
/// post-processing thresholds; the recogniser's 18,708-character dictionary).
/// Installed with the search models; without it, scans go to the system OCR
/// on Windows and are not read elsewhere.
///
/// The ONNX hashes are Hugging Face's LFS object ids at these revisions; the
/// `inference.yml` files are plain git files, hashed after download from the
/// same revision URLs.
pub fn ocr_model_artifacts() -> Vec<ModelArtifact> {
    const DET: &str =
        "https://huggingface.co/PaddlePaddle/PP-OCRv6_small_det_onnx/resolve/28fe5895c24fd108c19eb3e8479f4ab385fbfc62";
    const REC: &str =
        "https://huggingface.co/PaddlePaddle/PP-OCRv6_small_rec_onnx/resolve/b8f84f0b80c529de40b4fbb3544b84fa7233a513";
    vec![
        ModelArtifact::new(
            "OCR text detector",
            &format!("{DET}/inference.onnx"),
            "d73e0058b7a8086bbd57f3d10b8bcd4ff95363f67e06e2762b5e814fe9c9410e",
            9_880_512,
            "pp-ocrv6/det.onnx",
        ),
        ModelArtifact::new(
            "OCR text detector config",
            &format!("{DET}/inference.yml"),
            "193f435274bf9f0b5f71a929bbfbcf148282df7e633b34e7c373e8f44741b516",
            885,
            "pp-ocrv6/det.yml",
        ),
        ModelArtifact::new(
            "OCR text recogniser",
            &format!("{REC}/inference.onnx"),
            "5435fd747c9e0efe15a96d0b378d5bd157e9492ed8fd80edf08f30d02fa24634",
            21_159_378,
            "pp-ocrv6/rec.onnx",
        ),
        ModelArtifact::new(
            "OCR text recogniser dictionary",
            &format!("{REC}/inference.yml"),
            "ab078671bb49f06228eadccd34f1bb501e157f7a047095ffb943ba81512c77d1",
            150_579,
            "pp-ocrv6/rec.yml",
        ),
    ]
}

/// Errors from checking or installing the search models.
#[derive(Debug, thiserror::Error)]
pub enum ModelStoreError {
    #[error("file system error at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("downloading {artifact} failed: {message}")]
    Download { artifact: String, message: String },
    /// The download could not connect (offline, DNS, a firewall) or got no reply in
    /// time; the interrupted file is kept, so trying again resumes it.
    #[error("couldn't reach Hugging Face to download {artifact}. Check the internet connection and try again")]
    Unreachable { artifact: String },
    #[error("downloading {artifact} stalled: no data for {seconds} s")]
    Stalled { artifact: String, seconds: u64 },
    #[error("{artifact} is {actual} bytes, expected {expected}")]
    SizeMismatch {
        artifact: String,
        expected: u64,
        actual: u64,
    },
    /// The checksums stay in the fields (and the log) for diagnostics; the message says
    /// what the mismatch means.
    #[error("{artifact} doesn't match the official copy (it may be damaged or changed), so Shodh won't use it. Try again to download it again")]
    ChecksumMismatch {
        artifact: String,
        expected: String,
        actual: String,
    },
    #[error("background task failed: {0}")]
    Task(String),
}

/// Why a [`ByteSource`] opened no stream. Made from a text, it is a failure that stays.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceError {
    pub message: String,
    /// The request never got an answer (no connection, or no reply in time), as opposed
    /// to an HTTP error or a refusal.
    pub unreachable: bool,
    /// Trying again may work.
    pub temporary: Option<Temporary>,
}

impl From<String> for SourceError {
    fn from(message: String) -> Self {
        Self {
            message,
            unreachable: false,
            temporary: None,
        }
    }
}

impl From<&str> for SourceError {
    fn from(message: &str) -> Self {
        message.to_string().into()
    }
}

/// Why one try at a file ended before the file was complete.
struct Interrupted {
    error: ModelStoreError,
    temporary: Option<Temporary>,
}

impl From<ModelStoreError> for Interrupted {
    fn from(error: ModelStoreError) -> Self {
        Self {
            error,
            temporary: None,
        }
    }
}

impl Interrupted {
    fn may_pass(error: ModelStoreError) -> Self {
        Self {
            error,
            temporary: Some(Temporary::default()),
        }
    }

    fn by_source(artifact: &str, error: SourceError) -> Self {
        let SourceError {
            message,
            unreachable,
            temporary,
        } = error;
        let artifact = artifact.to_string();
        Self {
            error: if unreachable {
                tracing::warn!(artifact, %message, "a search model download could not connect");
                ModelStoreError::Unreachable { artifact }
            } else {
                ModelStoreError::Download { artifact, message }
            },
            temporary,
        }
    }
}

impl ModelStoreError {
    /// The download could not connect: the user is likely offline.
    pub fn is_unreachable(&self) -> bool {
        matches!(self, Self::Unreachable { .. })
    }

    fn io(path: &Path, source: std::io::Error) -> Self {
        Self::Io {
            path: path.to_path_buf(),
            source,
        }
    }
}

/// A byte stream returned by a [`ByteSource`].
pub type ByteStream = Pin<Box<dyn Stream<Item = Result<Bytes, String>> + Send>>;

/// An opened download.
pub struct OpenedStream {
    /// Offset of the first byte in `stream`. Equals the requested offset when
    /// the source honoured the range, `0` when it sent the whole file.
    pub start: u64,
    pub stream: ByteStream,
}

/// Where artifact bytes come from (HTTP in the app, in-memory in tests).
#[async_trait]
pub trait ByteSource: Send + Sync {
    /// Open `url`, asking for bytes from `offset` onwards.
    async fn open(&self, url: &str, offset: u64) -> Result<OpenedStream, SourceError>;
}

/// Asked before every request of an [`HttpByteSource`]: a reason refuses it.
pub type DownloadGate = Box<dyn Fn() -> Option<String> + Send + Sync>;

/// HTTPS byte source with resume support (`Range` requests).
pub struct HttpByteSource {
    client: reqwest::Client,
    gate: Option<DownloadGate>,
}

impl HttpByteSource {
    pub fn new() -> Result<Self, ModelStoreError> {
        let client = reqwest::Client::builder()
            .https_only(true)
            .connect_timeout(Duration::from_secs(30))
            .user_agent(concat!("shodh/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| ModelStoreError::Download {
                artifact: "search models".to_string(),
                message: e.to_string(),
            })?;
        Ok(Self { client, gate: None })
    }

    /// Ask `gate` before every request; a reason it returns refuses the request
    /// before anything is sent (the app's Local-only mode). Files already on disk
    /// and verified are never requested, so they still install.
    pub fn with_gate(mut self, gate: impl Fn() -> Option<String> + Send + Sync + 'static) -> Self {
        self.gate = Some(Box::new(gate));
        self
    }
}

#[async_trait]
impl ByteSource for HttpByteSource {
    async fn open(&self, url: &str, offset: u64) -> Result<OpenedStream, SourceError> {
        if let Some(reason) = self.gate.as_ref().and_then(|gate| gate()) {
            return Err(reason.into());
        }
        let mut request = self.client.get(url);
        if offset > 0 {
            request = request.header(reqwest::header::RANGE, format!("bytes={offset}-"));
        }
        let response = request.send().await.map_err(|e| SourceError {
            message: e.to_string(),
            unreachable: e.is_connect() || e.is_timeout(),
            temporary: download_retry::of_request(&e),
        })?;
        let status = response.status();
        let start = if status == reqwest::StatusCode::PARTIAL_CONTENT {
            offset
        } else if status.is_success() {
            0
        } else if status == reqwest::StatusCode::RANGE_NOT_SATISFIABLE && offset > 0 {
            // The partial file no longer matches the remote; start over.
            return self.open(url, 0).await;
        } else {
            return Err(SourceError {
                message: format!("HTTP {status}"),
                unreachable: false,
                temporary: download_retry::of_status(status, response.headers()),
            });
        };
        let stream = response
            .bytes_stream()
            .map(|chunk| chunk.map_err(|e| e.to_string()));
        Ok(OpenedStream {
            start,
            stream: Box::pin(stream),
        })
    }
}

/// State of one artifact on disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ArtifactState {
    /// Not on disk.
    Missing,
    /// An interrupted download (`.part`) exists; install resumes it.
    Partial,
    /// On disk with the right size but not hashed yet (quick checks only).
    Unverified,
    /// Hash matches the pin.
    Verified,
    /// Wrong size or hash; install replaces it.
    Corrupt,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactStatus {
    pub name: String,
    pub relative_path: String,
    pub size: u64,
    pub sha256: String,
    pub state: ArtifactState,
    /// Bytes already on disk (final file or `.part`).
    pub present_bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StoreStatus {
    pub artifacts: Vec<ArtifactStatus>,
    pub total_bytes: u64,
    /// Every artifact is verified.
    pub complete: bool,
}

/// Install phase reported through progress callbacks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallPhase {
    Checking,
    Downloading,
    /// The connection failed: it is tried again after a wait.
    Waiting,
    Verifying,
    Verified,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallProgress {
    pub artifact: String,
    pub phase: InstallPhase,
    pub artifact_bytes: u64,
    pub artifact_total: u64,
    pub overall_bytes: u64,
    pub overall_total: u64,
}

/// Progress callback for [`ModelStore::install`].
pub type ProgressFn<'a> = dyn Fn(&InstallProgress) + Send + Sync + 'a;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstalledArtifact {
    pub name: String,
    pub sha256: String,
    /// `false` when an already-verified file was kept.
    pub downloaded: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallReport {
    pub artifacts: Vec<InstalledArtifact>,
}

/// Sidecar record of a successful verification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct VerifiedStamp {
    size: u64,
    mtime_secs: u64,
    mtime_nanos: u32,
    sha256: String,
}

/// Search model files under one root directory.
#[derive(Debug, Clone)]
pub struct ModelStore {
    root: PathBuf,
    artifacts: Vec<ModelArtifact>,
    idle_timeout: Duration,
}

impl ModelStore {
    /// The pinned search models under `root`.
    pub fn search_models(root: impl Into<PathBuf>) -> Self {
        Self::with_artifacts(root, search_model_artifacts())
    }

    /// The pinned OCR model under `root`.
    pub fn ocr_model(root: impl Into<PathBuf>) -> Self {
        Self::with_artifacts(root, ocr_model_artifacts())
    }

    /// The search models (both E5 exports) and the OCR model under `root`:
    /// what the evals install.
    pub fn search_and_ocr_models(root: impl Into<PathBuf>) -> Self {
        Self::search_and_ocr_models_for(root, &E5Variant::ALL)
    }

    /// The search models with the E5 exports `variants`, and the OCR model,
    /// under `root`: what the app's search setup installs.
    pub fn search_and_ocr_models_for(root: impl Into<PathBuf>, variants: &[E5Variant]) -> Self {
        let mut artifacts = search_model_artifacts_for(variants);
        artifacts.extend(ocr_model_artifacts());
        Self::with_artifacts(root, artifacts)
    }

    /// The pinned table model under `root`.
    pub fn table_model(root: impl Into<PathBuf>) -> Self {
        Self::with_artifacts(root, table_model_artifacts())
    }

    /// The pinned answer-checking model under `root`.
    pub fn answer_check_model(root: impl Into<PathBuf>) -> Self {
        Self::with_artifacts(root, answer_check_artifacts())
    }

    pub fn with_artifacts(root: impl Into<PathBuf>, artifacts: Vec<ModelArtifact>) -> Self {
        Self {
            root: root.into(),
            artifacts,
            idle_timeout: DEFAULT_IDLE_TIMEOUT,
        }
    }

    /// Fail a download when no bytes arrive for `timeout`.
    pub fn with_idle_timeout(mut self, timeout: Duration) -> Self {
        self.idle_timeout = timeout;
        self
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn artifacts(&self) -> &[ModelArtifact] {
        &self.artifacts
    }

    pub fn total_bytes(&self) -> u64 {
        self.artifacts.iter().map(|a| a.size).sum()
    }

    fn path_of(&self, artifact: &ModelArtifact) -> PathBuf {
        artifact
            .relative_path
            .split('/')
            .fold(self.root.clone(), |p, part| p.join(part))
    }

    /// Status of every artifact. With `verify`, files without a valid stamp
    /// are hashed (slow for the E5 model; call from a blocking context) and
    /// stamped when they match. Without it, they are reported `Unverified`.
    pub fn status(&self, verify: bool) -> Result<StoreStatus, ModelStoreError> {
        let mut artifacts = Vec::with_capacity(self.artifacts.len());
        for artifact in &self.artifacts {
            let path = self.path_of(artifact);
            let (state, present_bytes) = match check_file(&path, artifact, verify)? {
                FileCheck::Missing => {
                    let part = with_suffix(&path, PART_SUFFIX);
                    match file_len(&part)? {
                        Some(len) if len > 0 => (ArtifactState::Partial, len),
                        _ => (ArtifactState::Missing, 0),
                    }
                }
                FileCheck::Unverified => (ArtifactState::Unverified, artifact.size),
                FileCheck::Verified => (ArtifactState::Verified, artifact.size),
                FileCheck::Corrupt(len) => (ArtifactState::Corrupt, len),
            };
            artifacts.push(ArtifactStatus {
                name: artifact.name.clone(),
                relative_path: artifact.relative_path.clone(),
                size: artifact.size,
                sha256: artifact.sha256.clone(),
                state,
                present_bytes,
            });
        }
        let complete = artifacts.iter().all(|a| a.state == ArtifactState::Verified);
        Ok(StoreStatus {
            artifacts,
            total_bytes: self.total_bytes(),
            complete,
        })
    }

    /// Download and verify every artifact that is not already verified. A failure that may
    /// pass ([`download_retry`]) is tried again from where the file stopped.
    pub async fn install(
        &self,
        source: &dyn ByteSource,
        progress: &ProgressFn<'_>,
    ) -> Result<InstallReport, ModelStoreError> {
        let overall_total = self.total_bytes();
        let mut overall_done: u64 = 0;
        let mut report = Vec::with_capacity(self.artifacts.len());

        for artifact in &self.artifacts {
            let path = self.path_of(artifact);
            let emit = |phase: InstallPhase, artifact_bytes: u64, overall_bytes: u64| {
                progress(&InstallProgress {
                    artifact: artifact.name.clone(),
                    phase,
                    artifact_bytes,
                    artifact_total: artifact.size,
                    overall_bytes,
                    overall_total,
                });
            };
            emit(InstallPhase::Checking, 0, overall_done);

            let check = {
                let path = path.clone();
                let artifact = artifact.clone();
                tokio::task::spawn_blocking(move || check_file(&path, &artifact, true))
                    .await
                    .map_err(|e| ModelStoreError::Task(e.to_string()))??
            };
            match check {
                FileCheck::Verified => {
                    overall_done += artifact.size;
                    emit(InstallPhase::Verified, artifact.size, overall_done);
                    report.push(InstalledArtifact {
                        name: artifact.name.clone(),
                        sha256: artifact.sha256.clone(),
                        downloaded: false,
                    });
                    continue;
                }
                FileCheck::Corrupt(_) | FileCheck::Unverified => {
                    tracing::warn!(
                        path = %path.display(),
                        "search model file failed verification; downloading it again"
                    );
                    remove_if_exists(&path)?;
                    remove_if_exists(&with_suffix(&path, STAMP_SUFFIX))?;
                }
                FileCheck::Missing => {}
            }

            self.download(artifact, &path, source, &|phase, bytes| {
                emit(phase, bytes, overall_done + bytes)
            })
            .await?;
            emit(
                InstallPhase::Verifying,
                artifact.size,
                overall_done + artifact.size,
            );
            write_stamp(&path, artifact)?;
            overall_done += artifact.size;
            emit(InstallPhase::Verified, artifact.size, overall_done);
            report.push(InstalledArtifact {
                name: artifact.name.clone(),
                sha256: artifact.sha256.clone(),
                downloaded: true,
            });
        }
        Ok(InstallReport { artifacts: report })
    }

    /// Stream one artifact into `<path>.part`, verify it and move it to `path`.
    async fn download(
        &self,
        artifact: &ModelArtifact,
        path: &Path,
        source: &dyn ByteSource,
        report: &(dyn Fn(InstallPhase, u64) + Send + Sync),
    ) -> Result<(), ModelStoreError> {
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| ModelStoreError::io(parent, e))?;
        }
        let part = with_suffix(path, PART_SUFFIX);

        // Resume: hash the bytes already on disk so the final digest covers
        // the whole file.
        let (hasher, offset) = {
            let part = part.clone();
            let size = artifact.size;
            tokio::task::spawn_blocking(move || resume_state(&part, size))
                .await
                .map_err(|e| ModelStoreError::Task(e.to_string()))??
        };
        let mut arrived = Arrived { hasher, offset };
        let mut retries = Retries::new(offset);
        while arrived.offset < artifact.size {
            let Err(interrupted) = self
                .receive(artifact, &part, source, &mut arrived, report)
                .await
            else {
                break;
            };
            let Interrupted { error, temporary } = interrupted;
            let Some(wait) = temporary.and_then(|t| retries.wait(t, arrived.offset)) else {
                return Err(error);
            };
            tracing::warn!(
                artifact = %artifact.name,
                %error,
                seconds = wait.as_secs(),
                "a model download was interrupted; it goes on after a wait"
            );
            report(InstallPhase::Waiting, arrived.offset);
            tokio::time::sleep(wait).await;
        }

        let actual = hex::encode(arrived.hasher.finalize());
        if !actual.eq_ignore_ascii_case(&artifact.sha256) {
            remove_if_exists(&part)?;
            tracing::warn!(artifact = %artifact.name, expected = %artifact.sha256, %actual, "a search model file failed its checksum");
            return Err(ModelStoreError::ChecksumMismatch {
                artifact: artifact.name.clone(),
                expected: artifact.sha256.clone(),
                actual,
            });
        }
        tokio::fs::rename(&part, path)
            .await
            .map_err(|e| ModelStoreError::io(path, e))?;
        Ok(())
    }

    /// One try: ask `source` for what is missing of `part` and append it. `Ok` once the
    /// file is complete. Whatever ends it, `part` holds exactly what `arrived` says, so
    /// the next try (or the next install) goes on from there.
    async fn receive(
        &self,
        artifact: &ModelArtifact,
        part: &Path,
        source: &dyn ByteSource,
        arrived: &mut Arrived,
        report: &(dyn Fn(InstallPhase, u64) + Send + Sync),
    ) -> Result<(), Interrupted> {
        let io = |e| Interrupted::from(ModelStoreError::io(part, e));
        let stalled = |_| {
            Interrupted::may_pass(ModelStoreError::Stalled {
                artifact: artifact.name.clone(),
                seconds: self.idle_timeout.as_secs(),
            })
        };
        let opened = tokio::time::timeout(
            self.idle_timeout,
            source.open(&artifact.url, arrived.offset),
        )
        .await
        .map_err(stalled)?
        .map_err(|e| Interrupted::by_source(&artifact.name, e))?;
        let mut file = if opened.start == arrived.offset && arrived.offset > 0 {
            tokio::fs::OpenOptions::new()
                .append(true)
                .open(part)
                .await
                .map_err(io)?
        } else {
            // Fresh download, or the source ignored the range request.
            let file = tokio::fs::File::create(part).await.map_err(io)?;
            *arrived = Arrived {
                hasher: Sha256::new(),
                offset: 0,
            };
            file
        };
        report(InstallPhase::Downloading, arrived.offset);

        let mut stream = opened.stream;
        let mut last_reported = arrived.offset;
        let ended = loop {
            let chunk = match tokio::time::timeout(self.idle_timeout, stream.next()).await {
                Err(elapsed) => break Err(stalled(elapsed)),
                Ok(None) => break Ok(()),
                Ok(Some(Err(message))) => {
                    break Err(Interrupted::may_pass(ModelStoreError::Download {
                        artifact: artifact.name.clone(),
                        message,
                    }))
                }
                Ok(Some(Ok(chunk))) => chunk,
            };
            let offset = arrived.offset + chunk.len() as u64;
            if offset > artifact.size {
                drop(file);
                remove_if_exists(part)?;
                return Err(ModelStoreError::SizeMismatch {
                    artifact: artifact.name.clone(),
                    expected: artifact.size,
                    actual: offset,
                }
                .into());
            }
            file.write_all(&chunk).await.map_err(io)?;
            arrived.hasher.update(&chunk);
            arrived.offset = offset;
            if offset - last_reported >= HASH_BUFFER as u64 || offset == artifact.size {
                last_reported = offset;
                report(InstallPhase::Downloading, offset);
            }
        };
        file.flush().await.map_err(io)?;
        file.sync_all().await.map_err(io)?;
        ended?;
        if arrived.offset < artifact.size {
            return Err(Interrupted::may_pass(ModelStoreError::Download {
                artifact: artifact.name.clone(),
                message: format!(
                    "connection closed after {} of {} bytes; retry to resume",
                    arrived.offset, artifact.size
                ),
            }));
        }
        Ok(())
    }
}

/// What is on disk of a file being downloaded.
struct Arrived {
    /// Of every byte so far.
    hasher: Sha256,
    offset: u64,
}

/// Whether the file at `path` is `artifact`: by its stamp, or else by hashing
/// it (and stamping it when it matches).
pub fn is_installed(path: &Path, artifact: &ModelArtifact) -> bool {
    matches!(check_file(path, artifact, true), Ok(FileCheck::Verified))
}

enum FileCheck {
    Missing,
    Unverified,
    Verified,
    /// Wrong size or hash; carries the size on disk.
    Corrupt(u64),
}

fn check_file(
    path: &Path,
    artifact: &ModelArtifact,
    verify: bool,
) -> Result<FileCheck, ModelStoreError> {
    let meta = match std::fs::metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(FileCheck::Missing),
        Err(e) => return Err(ModelStoreError::io(path, e)),
    };
    if meta.len() != artifact.size {
        return Ok(FileCheck::Corrupt(meta.len()));
    }
    let current = stamp_for(&meta, artifact).map_err(|e| ModelStoreError::io(path, e))?;
    if read_stamp(path).as_ref() == Some(&current) {
        return Ok(FileCheck::Verified);
    }
    if !verify {
        return Ok(FileCheck::Unverified);
    }
    let actual = hash_file(path)?;
    if actual.eq_ignore_ascii_case(&artifact.sha256) {
        write_stamp(path, artifact)?;
        Ok(FileCheck::Verified)
    } else {
        remove_if_exists(&with_suffix(path, STAMP_SUFFIX))?;
        Ok(FileCheck::Corrupt(meta.len()))
    }
}

/// Hasher and offset for resuming `part`. A `.part` larger than the pinned
/// size cannot be a prefix of the file and is deleted.
fn resume_state(part: &Path, size: u64) -> Result<(Sha256, u64), ModelStoreError> {
    let mut hasher = Sha256::new();
    let len = match file_len(part)? {
        Some(len) => len,
        None => return Ok((hasher, 0)),
    };
    if len > size {
        remove_if_exists(part)?;
        return Ok((hasher, 0));
    }
    let mut file = std::fs::File::open(part).map_err(|e| ModelStoreError::io(part, e))?;
    let mut buf = vec![0u8; HASH_BUFFER];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| ModelStoreError::io(part, e))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok((hasher, len))
}

fn hash_file(path: &Path) -> Result<String, ModelStoreError> {
    let mut file = std::fs::File::open(path).map_err(|e| ModelStoreError::io(path, e))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; HASH_BUFFER];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| ModelStoreError::io(path, e))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

fn stamp_for(meta: &std::fs::Metadata, artifact: &ModelArtifact) -> std::io::Result<VerifiedStamp> {
    let mtime = meta
        .modified()?
        .duration_since(UNIX_EPOCH)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    Ok(VerifiedStamp {
        size: meta.len(),
        mtime_secs: mtime.as_secs(),
        mtime_nanos: mtime.subsec_nanos(),
        sha256: artifact.sha256.to_ascii_lowercase(),
    })
}

fn read_stamp(path: &Path) -> Option<VerifiedStamp> {
    let raw = std::fs::read(with_suffix(path, STAMP_SUFFIX)).ok()?;
    serde_json::from_slice(&raw).ok()
}

/// Record that `path` matched its pin, atomically.
fn write_stamp(path: &Path, artifact: &ModelArtifact) -> Result<(), ModelStoreError> {
    let meta = std::fs::metadata(path).map_err(|e| ModelStoreError::io(path, e))?;
    let stamp = stamp_for(&meta, artifact).map_err(|e| ModelStoreError::io(path, e))?;
    let stamp_path = with_suffix(path, STAMP_SUFFIX);
    let tmp = with_suffix(&stamp_path, PART_SUFFIX);
    let body = serde_json::to_vec(&stamp).map_err(|e| {
        ModelStoreError::io(
            &stamp_path,
            std::io::Error::new(std::io::ErrorKind::InvalidData, e),
        )
    })?;
    {
        let mut file = std::fs::File::create(&tmp).map_err(|e| ModelStoreError::io(&tmp, e))?;
        file.write_all(&body)
            .map_err(|e| ModelStoreError::io(&tmp, e))?;
        file.sync_all().map_err(|e| ModelStoreError::io(&tmp, e))?;
    }
    std::fs::rename(&tmp, &stamp_path).map_err(|e| ModelStoreError::io(&stamp_path, e))
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(".");
    name.push(suffix);
    PathBuf::from(name)
}

fn file_len(path: &Path) -> Result<Option<u64>, ModelStoreError> {
    match std::fs::metadata(path) {
        Ok(meta) => Ok(Some(meta.len())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(ModelStoreError::io(path, e)),
    }
}

fn remove_if_exists(path: &Path) -> Result<(), ModelStoreError> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(ModelStoreError::io(path, e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    /// In-memory byte source. `honour_range` = false simulates a server that
    /// ignores `Range`; `cut_at` ends the stream early (dropped connection).
    struct MemorySource {
        files: HashMap<String, Vec<u8>>,
        honour_range: bool,
        cut_at: Option<usize>,
        chunk: usize,
        opens: AtomicUsize,
        offsets: Mutex<Vec<u64>>,
    }

    impl MemorySource {
        fn new(files: &[(&str, &[u8])]) -> Self {
            Self {
                files: files
                    .iter()
                    .map(|(u, b)| (u.to_string(), b.to_vec()))
                    .collect(),
                honour_range: true,
                cut_at: None,
                chunk: 7,
                opens: AtomicUsize::new(0),
                offsets: Mutex::new(Vec::new()),
            }
        }
    }

    #[async_trait]
    impl ByteSource for MemorySource {
        async fn open(&self, url: &str, offset: u64) -> Result<OpenedStream, SourceError> {
            self.opens.fetch_add(1, Ordering::SeqCst);
            self.offsets.lock().unwrap().push(offset);
            let body = self.files.get(url).ok_or("404")?.clone();
            let start = if self.honour_range {
                offset as usize
            } else {
                0
            };
            let end = self.cut_at.unwrap_or(body.len()).min(body.len());
            let slice = if start < end {
                body[start..end].to_vec()
            } else {
                Vec::new()
            };
            let chunks: Vec<Result<Bytes, String>> = slice
                .chunks(self.chunk)
                .map(|c| Ok(Bytes::copy_from_slice(c)))
                .collect();
            Ok(OpenedStream {
                start: start as u64,
                stream: Box::pin(futures::stream::iter(chunks)),
            })
        }
    }

    fn sha(bytes: &[u8]) -> String {
        hex::encode(Sha256::digest(bytes))
    }

    fn artifact(name: &str, body: &[u8]) -> ModelArtifact {
        ModelArtifact::new(
            name,
            &format!("mem://{name}"),
            &sha(body),
            body.len() as u64,
            &format!("dir/{name}.bin"),
        )
    }

    fn no_progress() -> impl Fn(&InstallProgress) + Send + Sync {
        |_| {}
    }

    const BODY_A: &[u8] = b"the quick brown fox jumps over the lazy dog, repeatedly and verifiably";
    const BODY_B: &[u8] = b"tokenizer contents";

    #[test]
    fn pinned_artifacts_are_well_formed() {
        let artifacts = search_model_artifacts();
        assert_eq!(artifacts.len(), 5);
        let int8 = search_model_artifacts_for(&[E5Variant::Int8]);
        assert_eq!(
            int8.iter()
                .map(|a| a.relative_path.as_str())
                .collect::<Vec<_>>(),
            [
                "multilingual-e5-base/model_qint8_avx512_vnni.onnx",
                "multilingual-e5-base/tokenizer.json",
                "ms-marco-MiniLM-L6-v2/model_O4.onnx",
                "ms-marco-MiniLM-L6-v2/tokenizer.json",
            ]
        );
        assert_eq!(int8.iter().map(|a| a.size).sum::<u64>(), 341_997_083);
        let fp16 = search_model_artifacts_for(&[E5Variant::Fp16]);
        assert_eq!(fp16.iter().map(|a| a.size).sum::<u64>(), 618_258_790);
        assert_eq!(
            search_model_artifacts_for(&[E5Variant::Int8, E5Variant::Fp16, E5Variant::Int8]),
            artifacts,
            "each export once, in a fixed order"
        );
        for variant in E5Variant::ALL {
            assert_eq!(
                e5_model_artifact(variant).relative_path,
                format!("{}/{}", super::super::e5::E5_DIR, variant.file_name()),
                "installed where the loader looks"
            );
        }
        let answer_check = answer_check_artifacts();
        assert_eq!(answer_check.len(), 3);
        assert!(answer_check
            .iter()
            .all(|a| a.relative_path.starts_with(&format!("{ANSWER_CHECK_DIR}/"))));
        assert_eq!(
            ModelStore::answer_check_model("x").total_bytes(),
            96_034_745
        );
        let ocr = ocr_model_artifacts();
        let ocr_files: Vec<String> = [
            crate::processing::ocr::DET_MODEL_FILE,
            crate::processing::ocr::DET_CONFIG_FILE,
            crate::processing::ocr::REC_MODEL_FILE,
            crate::processing::ocr::REC_CONFIG_FILE,
        ]
        .iter()
        .map(|f| format!("{OCR_MODEL_DIR}/{f}"))
        .collect();
        assert_eq!(
            ocr.iter()
                .map(|a| a.relative_path.clone())
                .collect::<Vec<_>>(),
            ocr_files,
            "the OCR loader reads exactly the installed files"
        );
        assert_eq!(ModelStore::ocr_model("x").total_bytes(), 31_191_354);
        assert_eq!(
            ModelStore::search_and_ocr_models("x").total_bytes(),
            896_945_201 + 31_191_354
        );
        assert_eq!(
            ModelStore::search_and_ocr_models_for("x", &[E5Variant::Int8]).total_bytes(),
            341_997_083 + 31_191_354
        );
        for a in artifacts.iter().chain(&answer_check).chain(&ocr) {
            assert_eq!(a.sha256.len(), 64, "{}", a.name);
            assert!(a
                .sha256
                .chars()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
            assert!(a.url.starts_with("https://huggingface.co/"));
            // Revision-pinned: a 40-hex commit id follows /resolve/.
            let rev = a
                .url
                .split("/resolve/")
                .nth(1)
                .unwrap()
                .split('/')
                .next()
                .unwrap();
            assert_eq!(rev.len(), 40, "{}", a.url);
            assert!(a.size > 0);
        }
        let store = ModelStore::search_models("x");
        assert_eq!(store.total_bytes(), 896_945_201);
    }

    #[test]
    fn table_model_artifacts_are_pinned_release_assets() {
        let artifacts = table_model_artifacts();
        assert_eq!(artifacts.len(), 5);
        assert_eq!(ModelStore::table_model("x").total_bytes(), 212_315_048);
        for a in &artifacts {
            assert_eq!(a.sha256.len(), 64, "{}", a.name);
            assert!(a
                .sha256
                .chars()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
            assert!(a.url.starts_with(
                "https://github.com/docling-project/docling.rs/releases/download/models-v1/"
            ));
            assert!(a.relative_path.starts_with(&format!("{TABLE_MODEL_DIR}/")));
            // The published file name is kept: ONNX Runtime finds `bbox.onnx.data`
            // by the name stored in `bbox.onnx`.
            assert_eq!(
                a.url.rsplit('/').next(),
                a.relative_path.rsplit('/').next(),
                "{}",
                a.name
            );
            assert!(a.size > 0);
        }
    }

    #[tokio::test]
    async fn install_downloads_verifies_and_reports_status() {
        let tmp = tempfile::tempdir().unwrap();
        let a = artifact("a", BODY_A);
        let b = artifact("b", BODY_B);
        let store = ModelStore::with_artifacts(tmp.path(), vec![a.clone(), b.clone()]);

        let before = store.status(true).unwrap();
        assert!(!before.complete);
        assert!(before
            .artifacts
            .iter()
            .all(|s| s.state == ArtifactState::Missing));

        let source = MemorySource::new(&[("mem://a", BODY_A), ("mem://b", BODY_B)]);
        let events = Arc::new(Mutex::new(Vec::new()));
        let sink = events.clone();
        let report = store
            .install(&source, &move |p: &InstallProgress| {
                sink.lock().unwrap().push(p.clone())
            })
            .await
            .unwrap();
        assert!(report.artifacts.iter().all(|a| a.downloaded));
        assert_eq!(
            std::fs::read(tmp.path().join("dir").join("a.bin")).unwrap(),
            BODY_A
        );
        assert!(!tmp.path().join("dir").join("a.bin.part").exists());
        assert!(tmp.path().join("dir").join("a.bin.verified").exists());

        let events = events.lock().unwrap();
        let last = events.last().unwrap();
        assert_eq!(last.phase, InstallPhase::Verified);
        assert_eq!(last.overall_bytes, last.overall_total);
        assert_eq!(last.overall_total, (BODY_A.len() + BODY_B.len()) as u64);

        let after = store.status(false).unwrap();
        assert!(after.complete);

        // A second install keeps verified files and downloads nothing.
        let again = MemorySource::new(&[("mem://a", BODY_A), ("mem://b", BODY_B)]);
        let report = store.install(&again, &no_progress()).await.unwrap();
        assert!(report.artifacts.iter().all(|a| !a.downloaded));
        assert_eq!(again.opens.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn checksum_mismatch_is_an_error_and_removes_the_part_file() {
        let tmp = tempfile::tempdir().unwrap();
        let mut a = artifact("a", BODY_A);
        a.sha256 = sha(b"something else entirely");
        let store = ModelStore::with_artifacts(tmp.path(), vec![a]);
        let source = MemorySource::new(&[("mem://a", BODY_A)]);

        let err = store.install(&source, &no_progress()).await.unwrap_err();
        assert!(
            matches!(err, ModelStoreError::ChecksumMismatch { ref actual, .. } if *actual == sha(BODY_A)),
            "{err}"
        );
        let dir = tmp.path().join("dir");
        assert!(!dir.join("a.bin.part").exists());
        assert!(!dir.join("a.bin").exists());
        assert!(!dir.join("a.bin.verified").exists());
    }

    #[tokio::test]
    async fn oversized_stream_is_rejected() {
        let tmp = tempfile::tempdir().unwrap();
        let mut a = artifact("a", BODY_A);
        a.size = 10;
        let store = ModelStore::with_artifacts(tmp.path(), vec![a]);
        let source = MemorySource::new(&[("mem://a", BODY_A)]);
        let err = store.install(&source, &no_progress()).await.unwrap_err();
        assert!(matches!(err, ModelStoreError::SizeMismatch { .. }), "{err}");
        assert!(!tmp.path().join("dir").join("a.bin.part").exists());
    }

    #[tokio::test(start_paused = true)]
    async fn interrupted_download_resumes_with_a_range_request() {
        let tmp = tempfile::tempdir().unwrap();
        let a = artifact("a", BODY_A);
        let store = ModelStore::with_artifacts(tmp.path(), vec![a]);

        let mut first = MemorySource::new(&[("mem://a", BODY_A)]);
        first.cut_at = Some(30);
        let err = store.install(&first, &no_progress()).await.unwrap_err();
        assert!(matches!(err, ModelStoreError::Download { .. }), "{err}");
        let part = tmp.path().join("dir").join("a.bin.part");
        assert_eq!(std::fs::metadata(&part).unwrap().len(), 30);
        let status = store.status(true).unwrap();
        assert_eq!(status.artifacts[0].state, ArtifactState::Partial);
        assert_eq!(status.artifacts[0].present_bytes, 30);

        let second = MemorySource::new(&[("mem://a", BODY_A)]);
        store.install(&second, &no_progress()).await.unwrap();
        assert_eq!(*second.offsets.lock().unwrap(), vec![30]);
        assert_eq!(
            std::fs::read(tmp.path().join("dir").join("a.bin")).unwrap(),
            BODY_A
        );
    }

    #[tokio::test]
    async fn source_ignoring_range_restarts_from_zero() {
        let tmp = tempfile::tempdir().unwrap();
        let a = artifact("a", BODY_A);
        let store = ModelStore::with_artifacts(tmp.path(), vec![a]);
        let dir = tmp.path().join("dir");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.bin.part"), &BODY_A[..20]).unwrap();

        let mut source = MemorySource::new(&[("mem://a", BODY_A)]);
        source.honour_range = false;
        store.install(&source, &no_progress()).await.unwrap();
        assert_eq!(std::fs::read(dir.join("a.bin")).unwrap(), BODY_A);
    }

    #[tokio::test]
    async fn corrupt_part_prefix_fails_checksum_and_is_discarded() {
        let tmp = tempfile::tempdir().unwrap();
        let a = artifact("a", BODY_A);
        let store = ModelStore::with_artifacts(tmp.path(), vec![a]);
        let dir = tmp.path().join("dir");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.bin.part"), b"XXXXXXXXXX").unwrap();

        let source = MemorySource::new(&[("mem://a", BODY_A)]);
        let err = store.install(&source, &no_progress()).await.unwrap_err();
        assert!(
            matches!(err, ModelStoreError::ChecksumMismatch { .. }),
            "{err}"
        );
        assert!(!dir.join("a.bin.part").exists());
        // The retry starts clean and succeeds.
        store.install(&source, &no_progress()).await.unwrap();
        assert_eq!(std::fs::read(dir.join("a.bin")).unwrap(), BODY_A);
    }

    #[tokio::test]
    async fn verified_stamp_is_reused_without_rehashing() {
        let tmp = tempfile::tempdir().unwrap();
        let a = artifact("a", BODY_A);
        let store = ModelStore::with_artifacts(tmp.path(), vec![a]);
        let source = MemorySource::new(&[("mem://a", BODY_A)]);
        store.install(&source, &no_progress()).await.unwrap();

        // Same length, different bytes, original mtime restored: only a
        // re-hash could notice, so a Verified result proves the stamp was used.
        let path = tmp.path().join("dir").join("a.bin");
        let mtime = std::fs::metadata(&path).unwrap().modified().unwrap();
        let tampered = vec![b'z'; BODY_A.len()];
        std::fs::write(&path, &tampered).unwrap();
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(mtime)
            .unwrap();
        let status = store.status(true).unwrap();
        assert_eq!(status.artifacts[0].state, ArtifactState::Verified);

        // A changed mtime invalidates the stamp; the hash then catches it.
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(mtime + Duration::from_secs(5))
            .unwrap();
        let quick = store.status(false).unwrap();
        assert_eq!(quick.artifacts[0].state, ArtifactState::Unverified);
        let full = store.status(true).unwrap();
        assert_eq!(full.artifacts[0].state, ArtifactState::Corrupt);
        assert!(!tmp.path().join("dir").join("a.bin.verified").exists());
    }

    #[test]
    fn stamp_from_a_different_pin_is_ignored() {
        let tmp = tempfile::tempdir().unwrap();
        let a = artifact("a", BODY_A);
        let dir = tmp.path().join("dir");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.bin");
        std::fs::write(&path, BODY_A).unwrap();
        let mut old_pin = a.clone();
        old_pin.sha256 = sha(b"old release");
        write_stamp(&path, &old_pin).unwrap();

        let store = ModelStore::with_artifacts(tmp.path(), vec![a]);
        let quick = store.status(false).unwrap();
        assert_eq!(quick.artifacts[0].state, ArtifactState::Unverified);
        let full = store.status(true).unwrap();
        assert_eq!(full.artifacts[0].state, ArtifactState::Verified);
    }

    #[tokio::test]
    async fn wrong_size_file_is_reported_corrupt_and_replaced() {
        let tmp = tempfile::tempdir().unwrap();
        let a = artifact("a", BODY_A);
        let dir = tmp.path().join("dir");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.bin"), b"short").unwrap();
        let store = ModelStore::with_artifacts(tmp.path(), vec![a]);
        assert_eq!(
            store.status(false).unwrap().artifacts[0].state,
            ArtifactState::Corrupt
        );
        let source = MemorySource::new(&[("mem://a", BODY_A)]);
        store.install(&source, &no_progress()).await.unwrap();
        assert_eq!(std::fs::read(dir.join("a.bin")).unwrap(), BODY_A);
    }

    #[tokio::test(start_paused = true)]
    async fn a_download_that_cannot_connect_is_reported_as_unreachable() {
        struct Offline;
        #[async_trait]
        impl ByteSource for Offline {
            async fn open(&self, _url: &str, _offset: u64) -> Result<OpenedStream, SourceError> {
                Err(SourceError {
                    message: "error sending request".to_string(),
                    unreachable: true,
                    temporary: Some(Temporary::default()),
                })
            }
        }
        let tmp = tempfile::tempdir().unwrap();
        let store = ModelStore::with_artifacts(tmp.path(), vec![artifact("a", BODY_A)]);
        let err = store.install(&Offline, &no_progress()).await.unwrap_err();
        assert!(err.is_unreachable(), "{err}");
        let message = err.to_string();
        assert!(message.contains("couldn't reach Hugging Face"), "{message}");

        // Any other failure (an HTTP status) stays a download failure.
        let err = store
            .install(&MemorySource::new(&[]), &no_progress())
            .await
            .unwrap_err();
        assert!(matches!(err, ModelStoreError::Download { .. }), "{err}");
        assert!(!err.is_unreachable());
    }

    /// A gated source refuses before any request (the app's Local-only mode), and
    /// the refusal reaches the person as the reason the download failed. Files
    /// already verified are never requested, so they still install.
    #[tokio::test]
    async fn a_gated_source_refuses_before_sending_anything() {
        const REASON: &str = "Local-only mode is on";
        let gated = HttpByteSource::new()
            .unwrap()
            .with_gate(|| Some(REASON.into()));
        let refused = gated.open("https://huggingface.co/x", 0).await.err();
        assert_eq!(refused, Some(REASON.into()), "it is not tried again");

        let tmp = tempfile::tempdir().unwrap();
        let store = ModelStore::with_artifacts(tmp.path(), vec![artifact("a", BODY_A)]);
        let err = store.install(&gated, &no_progress()).await.unwrap_err();
        assert!(err.to_string().contains(REASON), "{err}");
        assert!(!err.is_unreachable());

        store
            .install(&MemorySource::new(&[("mem://a", BODY_A)]), &no_progress())
            .await
            .unwrap();
        store.install(&gated, &no_progress()).await.unwrap();

        let open = HttpByteSource::new().unwrap().with_gate(|| None);
        assert!(open.gate.as_ref().is_some_and(|gate| gate().is_none()));
    }

    #[test]
    fn a_checksum_mismatch_says_what_it_means_without_the_hashes() {
        let err = ModelStoreError::ChecksumMismatch {
            artifact: "model.onnx".to_string(),
            expected: "a".repeat(64),
            actual: "b".repeat(64),
        };
        let message = err.to_string();
        assert!(
            message.contains("doesn't match the official copy"),
            "{message}"
        );
        assert!(
            !message.contains(&"a".repeat(64)) && !message.contains("sha256"),
            "{message}"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn stalled_stream_times_out() {
        struct Stalling;
        #[async_trait]
        impl ByteSource for Stalling {
            async fn open(&self, _url: &str, _offset: u64) -> Result<OpenedStream, SourceError> {
                Ok(OpenedStream {
                    start: 0,
                    stream: Box::pin(futures::stream::pending()),
                })
            }
        }
        let tmp = tempfile::tempdir().unwrap();
        let store = ModelStore::with_artifacts(tmp.path(), vec![artifact("a", BODY_A)])
            .with_idle_timeout(Duration::from_millis(50));
        let err = store.install(&Stalling, &no_progress()).await.unwrap_err();
        assert!(matches!(err, ModelStoreError::Stalled { .. }), "{err}");
    }

    /// What a [`Flaky`] source does with one request.
    enum Try {
        Fails(SourceError),
        /// Sends up to this byte, then the connection breaks.
        Breaks(usize),
        /// Sends up to this byte, then ends as if that were all.
        Ends(usize),
        /// Sends up to this byte, then nothing.
        Hangs(usize),
        /// Never answers the request.
        Silent,
        Whole,
    }

    /// Answers each request for [`BODY_A`] as listed, and notes when it came and from
    /// which byte.
    struct Flaky {
        tries: Mutex<std::collections::VecDeque<Try>>,
        asked: Mutex<Vec<(u64, u64)>>,
        since: tokio::time::Instant,
    }

    impl Flaky {
        fn new(tries: impl IntoIterator<Item = Try>) -> Self {
            Self {
                tries: Mutex::new(tries.into_iter().collect()),
                asked: Mutex::default(),
                since: tokio::time::Instant::now(),
            }
        }

        /// The second each request came, and its first byte.
        fn asked(&self) -> Vec<(u64, u64)> {
            self.asked.lock().unwrap().clone()
        }
    }

    #[async_trait]
    impl ByteSource for Flaky {
        async fn open(&self, _url: &str, offset: u64) -> Result<OpenedStream, SourceError> {
            let second = self.since.elapsed().as_secs();
            self.asked.lock().unwrap().push((second, offset));
            let next = self.tries.lock().unwrap().pop_front();
            let sent = |end: usize| {
                let part = Bytes::copy_from_slice(&BODY_A[offset as usize..end]);
                futures::stream::iter([Ok(part)])
            };
            let stream: ByteStream = match next.expect("a try more than listed") {
                Try::Fails(error) => return Err(error),
                Try::Silent => std::future::pending().await,
                Try::Breaks(end) => Box::pin(
                    sent(end).chain(futures::stream::iter([Err("connection reset".to_string())])),
                ),
                Try::Ends(end) => Box::pin(sent(end)),
                Try::Hangs(end) => Box::pin(sent(end).chain(futures::stream::pending())),
                Try::Whole => Box::pin(sent(BODY_A.len())),
            };
            Ok(OpenedStream {
                start: offset,
                stream,
            })
        }
    }

    fn http(status: &str, after: Option<u64>) -> Try {
        Try::Fails(SourceError {
            message: format!("HTTP {status}"),
            unreachable: false,
            temporary: Some(Temporary {
                after: after.map(Duration::from_secs),
            }),
        })
    }

    /// Every failure that passes, one after another: the file goes on from where it was,
    /// after growing waits, and is whole.
    #[tokio::test(start_paused = true)]
    async fn a_download_goes_on_by_itself_after_failures_that_pass() {
        let tmp = tempfile::tempdir().unwrap();
        let store = ModelStore::with_artifacts(tmp.path(), vec![artifact("a", BODY_A)])
            .with_idle_timeout(Duration::from_secs(10));
        let source = Flaky::new([
            Try::Breaks(20),
            Try::Ends(25),
            http("503", None),
            Try::Hangs(40),
            Try::Whole,
        ]);
        let events = Mutex::new(Vec::new());
        store
            .install(&source, &|p| {
                let mut events = events.lock().unwrap();
                let event = (p.phase, p.overall_bytes);
                if events.last() != Some(&event) {
                    events.push(event);
                }
            })
            .await
            .unwrap();
        assert_eq!(
            source.asked(),
            [(0, 0), (2, 20), (7, 25), (22, 25), (62, 40)],
            "waits of 2, 5 and 15 s, then 10 s of silence and 30 s"
        );
        assert_eq!(
            std::fs::read(tmp.path().join("dir").join("a.bin")).unwrap(),
            BODY_A
        );
        use InstallPhase::{Checking, Downloading, Verified, Verifying, Waiting};
        let whole = BODY_A.len() as u64;
        assert_eq!(
            *events.lock().unwrap(),
            [
                (Checking, 0),
                (Downloading, 0),
                (Waiting, 20),
                (Downloading, 20),
                (Waiting, 25),
                (Downloading, 25),
                (Waiting, 40),
                (Downloading, 40),
                (Downloading, whole),
                (Verifying, whole),
                (Verified, whole),
            ]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_download_gives_up_after_a_few_tries_and_keeps_its_part() {
        let tmp = tempfile::tempdir().unwrap();
        let store = ModelStore::with_artifacts(tmp.path(), vec![artifact("a", BODY_A)]);
        let failing = std::iter::repeat_with(|| http("504 Gateway Timeout", None)).take(4);
        let source = Flaky::new(std::iter::once(Try::Breaks(20)).chain(failing));
        let err = store.install(&source, &no_progress()).await.unwrap_err();
        assert!(err.to_string().contains("504 Gateway Timeout"), "{err}");
        assert_eq!(source.asked().len(), 5);
        let part = tmp.path().join("dir").join("a.bin.part");
        assert_eq!(std::fs::read(part).unwrap(), &BODY_A[..20]);

        // A server that never answers is given up on as well.
        let source = Flaky::new(std::iter::repeat_with(|| Try::Silent).take(5));
        let err = store.install(&source, &no_progress()).await.unwrap_err();
        assert!(matches!(err, ModelStoreError::Stalled { .. }), "{err}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_server_that_asks_for_a_wait_is_given_it() {
        let tmp = tempfile::tempdir().unwrap();
        let store = ModelStore::with_artifacts(tmp.path(), vec![artifact("a", BODY_A)]);
        let source = Flaky::new([http("429", Some(45)), http("429", Some(3600))]);
        let err = store.install(&source, &no_progress()).await.unwrap_err();
        assert!(err.to_string().contains("HTTP 429"), "{err}");
        assert_eq!(source.asked(), [(0, 0), (45, 0)], "an hour is not waited");
    }

    /// A missing file, a refusal, a wrong checksum and a full or unwritable disk stay as
    /// they are: one request, and the reason at once.
    #[tokio::test(start_paused = true)]
    async fn failures_that_stay_are_not_tried_again() {
        for reason in ["HTTP 404 Not Found", "Local-only mode is on"] {
            let tmp = tempfile::tempdir().unwrap();
            let store = ModelStore::with_artifacts(tmp.path(), vec![artifact("a", BODY_A)]);
            let source = Flaky::new([Try::Fails(reason.into())]);
            let err = store.install(&source, &no_progress()).await.unwrap_err();
            assert!(err.to_string().contains(reason), "{err}");
            assert_eq!(source.asked().len(), 1);
        }

        let tmp = tempfile::tempdir().unwrap();
        let mut other = artifact("a", BODY_A);
        other.sha256 = sha(b"another file");
        let store = ModelStore::with_artifacts(tmp.path(), vec![other]);
        let source = Flaky::new([Try::Whole]);
        let err = store.install(&source, &no_progress()).await.unwrap_err();
        assert!(
            matches!(err, ModelStoreError::ChecksumMismatch { .. }),
            "{err}"
        );
        assert_eq!(source.asked().len(), 1);

        // The part can't be written: its name is taken by a folder made meanwhile.
        struct Taken(PathBuf, AtomicUsize);
        #[async_trait]
        impl ByteSource for Taken {
            async fn open(&self, _url: &str, _offset: u64) -> Result<OpenedStream, SourceError> {
                self.1.fetch_add(1, Ordering::SeqCst);
                std::fs::create_dir_all(&self.0).unwrap();
                Ok(OpenedStream {
                    start: 0,
                    stream: Box::pin(futures::stream::empty()),
                })
            }
        }
        let tmp = tempfile::tempdir().unwrap();
        let store = ModelStore::with_artifacts(tmp.path(), vec![artifact("a", BODY_A)]);
        let taken = Taken(
            tmp.path().join("dir").join("a.bin.part"),
            AtomicUsize::new(0),
        );
        let err = store.install(&taken, &no_progress()).await.unwrap_err();
        assert!(matches!(err, ModelStoreError::Io { .. }), "{err}");
        assert_eq!(taken.1.load(Ordering::SeqCst), 1);
    }
}
