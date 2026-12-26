//! How soon the voice starts and how fast it speaks, for one fixed text, with 2 and 4
//! threads and both ways of holding the weights. Run it on a computer that is doing nothing
//! else, in a release build:
//!
//! ```text
//! cargo run --release -p shodh-rag --example voice_speed -- <model folder>
//! ```
//!
//! The model folder holds `phonon-31m-en` (Settings → General → Voice downloads it to the
//! app's model folder). The voice's threads are made once in a process, so each measurement
//! runs in a process of its own. Nothing is played, saved or sent.

use std::path::Path;
use std::process::{Command, ExitCode};
use std::time::Instant;

use shodh_rag::voice::phonon::{Phonon, Weights};
use shodh_rag::voice::{SpeechEngine, Voice, SAMPLE_RATE, VOICE_MODEL_DIR};
use tokio_util::sync::CancellationToken;

/// A short first sentence, as answers have, then ones with numbers and names.
const TEXT: [&str; 3] = [
    "The rent is 2 lakh 45 thousand rupees a month.",
    "It is due on the fifth, and the landlord allows seven days before a late fee of 2 percent.",
    "The lease ends in March, so ask for the renewal terms before the end of January.",
];
/// Times the text is spoken: the first is reported on its own, as it readies the voice.
const ROUNDS: usize = 4;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [root] => measure_all(root),
        [root, threads, weights] => {
            let threads = threads.parse().unwrap_or(2);
            let weights = if weights == "8-bit" {
                Weights::EightBit
            } else {
                Weights::Full
            };
            match measure(Path::new(root), threads, weights) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("{e}");
                    ExitCode::FAILURE
                }
            }
        }
        _ => {
            eprintln!("usage: voice_speed <folder that holds {VOICE_MODEL_DIR}>");
            ExitCode::FAILURE
        }
    }
}

fn measure_all(root: &str) -> ExitCode {
    println!(
        "this build uses {:?} weights; it was compiled {} AVX",
        Weights::for_this_build(),
        if cfg!(target_feature = "avx") {
            "with"
        } else {
            "without"
        }
    );
    let me = match std::env::current_exe() {
        Ok(me) => me,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    for weights in ["full", "8-bit"] {
        for threads in ["2", "4"] {
            match Command::new(&me).args([root, threads, weights]).status() {
                Ok(status) if status.success() => {}
                Ok(status) => {
                    eprintln!("{threads} threads, {weights}: {status}");
                    return ExitCode::FAILURE;
                }
                Err(e) => {
                    eprintln!("{e}");
                    return ExitCode::FAILURE;
                }
            }
        }
    }
    ExitCode::SUCCESS
}

fn measure(
    root: &Path,
    threads: usize,
    weights: Weights,
) -> Result<(), Box<dyn std::error::Error>> {
    let loading = Instant::now();
    let engine = Phonon::load(&root.join(VOICE_MODEL_DIR), threads, weights)?;
    let load_s = loading.elapsed().as_secs_f64();
    let mut first_sounds = Vec::new();
    let (mut spoken_s, mut took_s) = (0.0, 0.0);
    let mut readying_s = 0.0;
    for round in 0..ROUNDS {
        for sentence in TEXT {
            let asked = Instant::now();
            let mut first = None;
            let mut samples = 0_usize;
            engine.speak(
                sentence,
                Voice::Priya,
                &CancellationToken::new(),
                &mut |sound| {
                    first.get_or_insert_with(|| asked.elapsed().as_secs_f64());
                    samples += sound.len();
                    true
                },
            )?;
            let first = first.ok_or("no sound")?;
            if round == 0 {
                if readying_s == 0.0 {
                    readying_s = first;
                }
                continue;
            }
            first_sounds.push(first);
            took_s += asked.elapsed().as_secs_f64();
            spoken_s += samples as f64 / f64::from(SAMPLE_RATE);
        }
    }
    first_sounds.sort_by(f64::total_cmp);
    println!(
        "{threads} threads, {weights:?}: load {load_s:.2} s, very first sound {readying_s:.2} s, \
         then {:.2} s (median) to {:.2} s (slowest), {:.2} times real time",
        first_sounds[first_sounds.len() / 2],
        first_sounds[first_sounds.len() - 1],
        spoken_s / took_s,
    );
    Ok(())
}
