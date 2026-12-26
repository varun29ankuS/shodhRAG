//! Shodh's voice: text to speech on this computer, an optional download.
//!
//! The model is Phonon 31M English by Gradium with two of its voices, run by the `ptts`
//! crate in plain Rust ([`phonon`]). Callers see only [`SpeechEngine`], so another engine
//! can take its place. Nothing here uses the network but the pinned download
//! ([`voice_artifacts`]), and no spoken text is logged.

pub mod phonon;
mod threads;

use serde::{Deserialize, Serialize};
pub use tokio_util::sync::CancellationToken;

use crate::embeddings::model_store::{ModelArtifact, ModelStore};

pub use threads::voice_threads;

/// The folder of the voice's files, under the model root.
pub const VOICE_MODEL_DIR: &str = "phonon-31m-en";

/// Samples a second of every engine's sound: mono, 32-bit float.
pub const SAMPLE_RATE: u32 = 24_000;

/// The longest text spoken in one go, in characters. The page sends a sentence at a time.
pub const MAX_SPEECH_CHARS: usize = 2_000;

/// Who speaks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Voice {
    #[default]
    Priya,
    Aditya,
}

impl Voice {
    pub const ALL: [Self; 2] = [Self::Priya, Self::Aditya];

    /// The name the engine knows the voice by.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Priya => "priya",
            Self::Aditya => "aditya",
        }
    }

    /// Its file in [`VOICE_MODEL_DIR`].
    pub const fn file(self) -> &'static str {
        match self {
            Self::Priya => "voices/jFWJL3QSYTW93PXP.safetensors",
            Self::Aditya => "voices/jVVCNYgum8HHwQ3e.safetensors",
        }
    }
}

/// How a call to [`SpeechEngine::speak`] ended, when nothing went wrong.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Spoken {
    /// Every sound was handed over.
    All,
    /// It was cancelled, or its listener went away.
    Stopped,
}

/// Why there is no sound. The messages never quote the text.
#[derive(Debug, thiserror::Error)]
pub enum VoiceError {
    #[error("the voice's files could not be loaded: {0}")]
    Load(String),
    #[error("the voice could not speak ({0})")]
    Speak(&'static str),
}

/// Text to speech. One text at a time: a second call waits for the first to end.
pub trait SpeechEngine: Send + Sync {
    /// Speaks `text`, handing each piece of sound (mono at [`SAMPLE_RATE`]) to `hear` as soon
    /// as it is made. Stops when `cancel` is cancelled or `hear` returns false, after the
    /// step it is in. Blocking: call from a blocking thread.
    fn speak(
        &self,
        text: &str,
        voice: Voice,
        cancel: &CancellationToken,
        hear: &mut dyn FnMut(Vec<f32>) -> bool,
    ) -> Result<Spoken, VoiceError>;
}

/// The pinned voice: Phonon 31M English (Apache-2.0, `gradium/phonon-31m-en`) and two voices
/// (Apache-2.0, `gradium/phonon-voices`), about 65 MB. The other Phonon models are for
/// non-commercial use only and must not be added here.
pub fn voice_artifacts() -> Vec<ModelArtifact> {
    const MODEL: &str = "https://huggingface.co/gradium/phonon-31m-en/resolve/a924866d9e6e2ad91fc3c797d3ef28587f021026";
    const VOICES: &str = "https://huggingface.co/gradium/phonon-voices/resolve/6eb682034a8b7ddf8b0cc14664975b93f1bcb403";
    let artifact = |name: &str, base: &str, file: &str, sha256: &str, size: u64| ModelArtifact {
        name: name.to_string(),
        url: format!("{base}/{file}"),
        sha256: sha256.to_string(),
        size,
        relative_path: format!("{VOICE_MODEL_DIR}/{file}"),
    };
    vec![
        artifact(
            "Voice settings",
            MODEL,
            phonon::CONFIG_FILE,
            "b5d0f88353638370d94035b7d73d7d6577c0554d78f8d7ecfd40490aae39ae85",
            4_634,
        ),
        artifact(
            "Voice tokenizer",
            MODEL,
            phonon::TOKENIZER_FILE,
            "691a00068fa7b989f2f3e5ae5daa2d1a5bb319f2d5360deafcfb19a8bb6e7936",
            277_967,
        ),
        artifact(
            "Priya",
            VOICES,
            Voice::Priya.file(),
            "c2716c4eaafb40cb4746e655d9ca1b685314741920f78d708688a6a6e3e3ae89",
            256_136,
        ),
        artifact(
            "Aditya",
            VOICES,
            Voice::Aditya.file(),
            "6991094afbad4fbbe82237bbc348546add4808f6c5293163a9beab1754d8d910",
            256_136,
        ),
        artifact(
            "Voice model",
            MODEL,
            phonon::WEIGHTS_FILE,
            "a7d9aad2cd6dc66473f24a08bc6d2939030ef4d751ef82349361fbef3272dbae",
            64_512_352,
        ),
    ]
}

/// The voice's files under `root`.
pub fn voice_store(root: impl Into<std::path::PathBuf>) -> ModelStore {
    ModelStore::with_artifacts(root, voice_artifacts())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_voice_is_pinned_to_commits_and_only_the_free_model() {
        let artifacts = voice_artifacts();
        assert_eq!(voice_store("x").total_bytes(), 65_307_225);
        for a in &artifacts {
            assert_eq!(a.sha256.len(), 64, "{}", a.name);
            assert!(a
                .sha256
                .chars()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
            let from = a
                .url
                .strip_prefix("https://huggingface.co/gradium/phonon-31m-en/resolve/")
                .or_else(|| {
                    a.url
                        .strip_prefix("https://huggingface.co/gradium/phonon-voices/resolve/")
                })
                .unwrap_or_else(|| panic!("{} is from elsewhere", a.url));
            let (revision, file) = from.split_once('/').unwrap();
            assert_eq!(revision.len(), 40, "a commit, not a branch");
            assert_eq!(a.relative_path, format!("{VOICE_MODEL_DIR}/{file}"));
        }
        for voice in Voice::ALL {
            let path = format!("{VOICE_MODEL_DIR}/{}", voice.file());
            assert!(artifacts.iter().any(|a| a.relative_path == path));
        }
    }

    #[test]
    fn priya_speaks_unless_another_voice_is_chosen() {
        assert_eq!(Voice::default(), Voice::Priya);
        assert_eq!(serde_json::to_value(Voice::Aditya).unwrap(), "aditya");
    }
}
