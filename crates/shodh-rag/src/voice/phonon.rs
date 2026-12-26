//! Phonon 31M English (Gradium), run by `ptts` on the processor.

use std::path::Path;
use std::sync::Mutex;

use ptts::flow_lm::{NormalRng, Rng};
use ptts::preprocess::Lang;
use ptts::synth::{DeviceKind, Quant, SpeechOptions, Synth, SynthBuilder};
use tokio_util::sync::CancellationToken;

use super::threads::{on_every_thread, run_below_normal, start_pool};
use super::{SpeechEngine, Spoken, Voice, VoiceError, SAMPLE_RATE};

pub const CONFIG_FILE: &str = "config.json";
pub const TOKENIZER_FILE: &str = "tokenizer.json";
pub const WEIGHTS_FILE: &str = "model.q8.gguf";

/// How much the voice varies, and from where: `ptts`'s own temperature, and one seed, so a
/// sentence sounds the same each time.
const TEMPERATURE: f32 = 0.3;
const SEED: u64 = 4_242_424_242_424_242;

/// How the weights are held while computing. The file is the same (8-bit).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Weights {
    /// As in the file.
    EightBit,
    /// Expanded when loaded: about 125 MB instead of 65.
    Full,
}

impl Weights {
    /// The fast way for this build. `xn` picks its 8-bit kernels when it is compiled: they are
    /// there on ARM, and on x86-64 only in a build that needs AVX, which Shodh's does not. Its
    /// 32-bit products find AVX2 and FMA when they run.
    pub const fn for_this_build() -> Self {
        if cfg!(any(target_feature = "neon", target_feature = "avx")) {
            Self::EightBit
        } else {
            Self::Full
        }
    }
}

pub struct Phonon {
    synth: Synth,
    /// One text at a time.
    turn: Mutex<()>,
}

impl Phonon {
    /// Loads the model and both voices from `dir`, whose files were verified. Blocking.
    /// `threads` counts only for the first engine of the process ([`super::voice_threads`]).
    pub fn load(dir: &Path, threads: usize, weights: Weights) -> Result<Self, VoiceError> {
        let failed = |e: ptts::Error| VoiceError::Load(e.to_string());
        start_pool(threads);
        let config = ptts::checkpoint::read_config(dir.join(CONFIG_FILE)).map_err(failed)?;
        let mut builder = SynthBuilder::new(config, dir.join(WEIGHTS_FILE), Lang::En)
            .tokenizer(Box::new(WordPieces::open(&dir.join(TOKENIZER_FILE))?))
            .device(DeviceKind::Cpu)
            .quant(match weights {
                Weights::EightBit => Quant::Q80,
                Weights::Full => Quant::F32,
            })
            .voice(Voice::default().name());
        for voice in Voice::ALL {
            builder = builder.add_voice(voice.name(), dir.join(voice.file()));
        }
        let synth = builder.build().map_err(failed)?;
        let rate = synth.sample_rate();
        if rate != SAMPLE_RATE {
            return Err(VoiceError::Load(format!(
                "it makes {rate} samples a second, not {SAMPLE_RATE}"
            )));
        }
        Ok(Self {
            synth,
            turn: Mutex::new(()),
        })
    }
}

impl SpeechEngine for Phonon {
    fn speak(
        &self,
        text: &str,
        voice: Voice,
        cancel: &CancellationToken,
        hear: &mut dyn FnMut(Vec<f32>) -> bool,
    ) -> Result<Spoken, VoiceError> {
        let _turn = self.turn.lock().unwrap_or_else(|e| e.into_inner());
        if cancel.is_cancelled() {
            return Ok(Spoken::Stopped);
        }
        let failed = |e: ptts::Error| VoiceError::Speak(kind_of(&e));
        let noise = NormalRng::new(TEMPERATURE, SEED).map_err(|_| VoiceError::Speak("noise"))?;
        let options = SpeechOptions::default().voice(voice.name());
        // Dropping the stream stops its threads after their current step and waits for them.
        let stream = self
            .synth
            .stream_with_rng(text, &options, Box::new(BehindOthers::new(noise)))
            .map_err(failed)?;
        for piece in stream {
            if cancel.is_cancelled() {
                return Ok(Spoken::Stopped);
            }
            let sound = piece.map_err(failed)?;
            if !sound.is_empty() && !hear(sound) {
                return Ok(Spoken::Stopped);
            }
        }
        Ok(Spoken::All)
    }
}

impl Drop for Phonon {
    /// The pool's threads outlive the engine and keep copies of its weights: they let go.
    fn drop(&mut self) {
        on_every_thread(xn_gemm::packed_cache::clear);
    }
}

/// What went wrong, without the message: `ptts`'s may quote what it was given.
fn kind_of(error: &ptts::Error) -> &'static str {
    match error {
        ptts::Error::UnknownVoice { .. } => "unknown voice",
        ptts::Error::SeqBudgetExceeded { .. } | ptts::Error::VoicePromptTooLong { .. } => {
            "too long"
        }
        ptts::Error::InvalidArgument(_) => "nothing to say",
        ptts::Error::Io(_) | ptts::Error::NotFound(_) => "a file is missing",
        ptts::Error::Busy(_) => "busy",
        _ => "computing failed",
    }
}

/// The model's noise. `ptts` starts the thread that computes a sentence itself; that thread
/// draws from this and nothing else does, so its first draw puts it behind the user's work.
struct BehindOthers {
    noise: NormalRng,
    behind: bool,
}

impl BehindOthers {
    fn new(noise: NormalRng) -> Self {
        Self {
            noise,
            behind: false,
        }
    }
}

impl Rng for BehindOthers {
    fn sample(&mut self) -> f32 {
        if !self.behind {
            self.behind = true;
            run_below_normal();
        }
        self.noise.sample()
    }
}

/// The model's `tokenizer.json`, read by the tokenizer library the search models use.
struct WordPieces(tokenizers::Tokenizer);

impl WordPieces {
    fn open(path: &Path) -> Result<Self, VoiceError> {
        tokenizers::Tokenizer::from_file(path)
            .map(Self)
            .map_err(|e| VoiceError::Load(e.to_string()))
    }
}

impl ptts::Tokenizer for WordPieces {
    fn encode(&self, text: &str) -> xn::Result<Vec<u32>> {
        let encoded = self.0.encode(text, false).map_err(xn::Error::wrap)?;
        Ok(encoded.get_ids().to_vec())
    }

    fn decode(&self, tokens: &[u32]) -> xn::Result<String> {
        self.0.decode(tokens, true).map_err(xn::Error::wrap)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_without_the_files_does_not_load() {
        let dir = tempfile::tempdir().unwrap();
        let loaded = Phonon::load(dir.path(), 1, Weights::Full);
        assert!(matches!(loaded, Err(VoiceError::Load(_))));
    }

    #[test]
    fn an_error_while_speaking_does_not_quote_the_text() {
        let error = ptts::Error::InvalidArgument("my secret".to_string());
        let shown = VoiceError::Speak(kind_of(&error)).to_string();
        assert!(!shown.contains("secret"), "{shown}");
    }

    /// Needs the voice's files: set `SHODH_VOICE_ROOT` to the model folder that holds
    /// `phonon-31m-en`. Prints nothing but what it measured.
    #[test]
    #[ignore = "needs the downloaded voice (SHODH_VOICE_ROOT)"]
    fn both_voices_speak_and_stop_when_told() {
        let root = std::env::var("SHODH_VOICE_ROOT").expect("SHODH_VOICE_ROOT");
        let dir = Path::new(&root).join(super::super::VOICE_MODEL_DIR);
        let engine = Phonon::load(
            &dir,
            super::super::voice_threads(),
            Weights::for_this_build(),
        )
        .unwrap();
        for voice in Voice::ALL {
            let mut samples = Vec::new();
            let spoken = engine
                .speak(
                    "The rent is 2 lakh 45 thousand rupees a month.",
                    voice,
                    &CancellationToken::new(),
                    &mut |sound| {
                        samples.extend(sound);
                        true
                    },
                )
                .unwrap();
            assert_eq!(spoken, Spoken::All);
            let seconds = samples.len() as f32 / SAMPLE_RATE as f32;
            assert!((1.5..12.0).contains(&seconds), "{voice:?}: {seconds} s");
            let loudest = samples.iter().fold(0.0_f32, |m, s| m.max(s.abs()));
            assert!(loudest > 0.02, "{voice:?} is silent: {loudest}");
        }
        let cancel = CancellationToken::new();
        let mut pieces = 0;
        let spoken = engine
            .speak(
                "One sentence. And another one that is not heard.",
                Voice::Priya,
                &cancel,
                &mut |_| {
                    pieces += 1;
                    cancel.cancel();
                    true
                },
            )
            .unwrap();
        assert_eq!((spoken, pieces), (Spoken::Stopped, 1));
    }
}
