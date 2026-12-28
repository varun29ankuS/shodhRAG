//! Shodh listens: speech to text on this computer, an optional download.
//!
//! The model is Parakeet TDT 0.6B v2 by NVIDIA in 8-bit ONNX files, run by the ONNX Runtime
//! the search models use ([`parakeet`]). It hears a take only once it is whole; [`ending`]
//! tells when the user has stopped talking. Callers see only [`ListeningEngine`], so another
//! engine can take its place. Nothing here uses the network but the pinned download
//! ([`listening_artifacts`]); neither sound nor words are written or logged.

pub mod ending;
pub mod parakeet;

pub use tokio_util::sync::CancellationToken;

use crate::embeddings::model_store::{ModelArtifact, ModelStore};

/// The folder of the model's files, under the model root.
pub const LISTENING_MODEL_DIR: &str = "parakeet-tdt-0.6b-v2-int8";

/// Samples a second of the sound every engine is given: mono, 32-bit float, -1 to 1.
pub const SAMPLE_RATE: usize = 16_000;

/// The longest take. An engine that hears a whole take at once needs more memory and time
/// the longer it is.
pub const LONGEST_TAKE_SECONDS: usize = 60;
pub const LONGEST_TAKE: usize = LONGEST_TAKE_SECONDS * SAMPLE_RATE;

/// Free memory asked for before the model is loaded: what it holds while it hears the longest
/// take, and some to spare for everything else that runs.
pub const FREE_MEMORY_NEEDED: u64 = 2_000_000_000;

/// Whether the model fits in the memory that is free now. A computer that does not say how
/// much is free is taken to have enough.
pub fn fits_in_memory(free: Option<u64>) -> bool {
    free.is_none_or(|free| free >= FREE_MEMORY_NEEDED)
}

/// What came of a take, when nothing went wrong.
#[derive(Clone, PartialEq, Eq)]
pub enum Heard {
    /// The words, trimmed; empty when there were none.
    Words(String),
    /// It was cancelled.
    Stopped,
}

/// Without the words: they are the user's.
impl std::fmt::Debug for Heard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Words(words) => write!(f, "Words({} bytes)", words.len()),
            Self::Stopped => f.write_str("Stopped"),
        }
    }
}

/// Why there are no words. The messages never quote what was heard.
#[derive(Debug, thiserror::Error)]
pub enum ListenError {
    #[error("the listening model's files could not be loaded: {0}")]
    Load(String),
    #[error("what was said could not be made out: {0}")]
    Hear(String),
}

/// Speech to text. One take at a time: a second call waits for the first to end.
pub trait ListeningEngine: Send + Sync {
    /// The words of `sound` (mono at [`SAMPLE_RATE`]). Stops when `cancel` is cancelled, after
    /// the step it is in. Blocking: call from a blocking thread.
    fn hear(&self, sound: &[f32], cancel: &CancellationToken) -> Result<Heard, ListenError>;
}

/// The pinned model: Parakeet TDT 0.6B v2 (CC BY 4.0, `nvidia/parakeet-tdt-0.6b-v2`) as
/// exported to 8-bit ONNX by `istupakov/parakeet-tdt-0.6b-v2-onnx`, about 646 MB. English only.
pub fn listening_artifacts() -> Vec<ModelArtifact> {
    const FROM: &str = "https://huggingface.co/istupakov/parakeet-tdt-0.6b-v2-onnx/resolve/13288b36e8b7a7e90d46f10cae60d9c5ec7b1d45";
    let artifact = |name: &str, file: &str, sha256: &str, size: u64| ModelArtifact {
        name: name.to_string(),
        url: format!("{FROM}/{file}"),
        sha256: sha256.to_string(),
        size,
        relative_path: format!("{LISTENING_MODEL_DIR}/{file}"),
    };
    vec![
        artifact(
            "Listening word pieces",
            parakeet::PIECES_FILE,
            "ec182b70dd42113aff6c5372c75cac58c952443eb22322f57bbd7f53977d497d",
            9_384,
        ),
        artifact(
            "Listening sound features",
            parakeet::FEATURES_FILE,
            "52a876971ab68a567d3654ae5790234601146ca2808381204e00fdc5b99a3c07",
            138_778,
        ),
        artifact(
            "Listening decoder",
            parakeet::DECODER_FILE,
            "097d6c656ab40d266b8030c369a4d836934cb7f3aaea7b8827a37784a1b6ee19",
            9_716_793,
        ),
        artifact(
            "Listening model",
            parakeet::ENCODER_FILE,
            "4aa078000b297e76b2620d1d07becfb1fd612971845fd3e27fcca35e9114d89d",
            636_386_400,
        ),
    ]
}

/// The listening model's files under `root`.
pub fn listening_store(root: impl Into<std::path::PathBuf>) -> ModelStore {
    ModelStore::with_artifacts(root, listening_artifacts())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_model_is_pinned_to_a_commit() {
        assert_eq!(listening_store("x").total_bytes(), 646_251_355);
        for a in listening_artifacts() {
            assert_eq!(a.sha256.len(), 64, "{}", a.name);
            assert!(a
                .sha256
                .chars()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
            let from = a
                .url
                .strip_prefix("https://huggingface.co/istupakov/parakeet-tdt-0.6b-v2-onnx/resolve/")
                .unwrap_or_else(|| panic!("{} is from elsewhere", a.url));
            let (revision, file) = from.split_once('/').unwrap();
            assert_eq!(revision.len(), 40, "a commit, not a branch");
            assert_eq!(a.relative_path, format!("{LISTENING_MODEL_DIR}/{file}"));
        }
    }

    #[test]
    fn it_loads_only_into_memory_that_is_free() {
        assert!(fits_in_memory(Some(FREE_MEMORY_NEEDED)));
        assert!(!fits_in_memory(Some(FREE_MEMORY_NEEDED - 1)));
        assert!(fits_in_memory(None), "a computer that does not say");
    }

    #[test]
    fn what_was_heard_is_not_shown_when_debugging() {
        let shown = format!("{:?}", Heard::Words("my secret".into()));
        assert!(!shown.contains("secret"), "{shown}");
    }
}
