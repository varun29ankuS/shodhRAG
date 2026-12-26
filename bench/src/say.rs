//! Throwaway: what each voice sounds like, as 16-bit WAV files.
use shodh_rag::voice::phonon::{Phonon, Weights};
use shodh_rag::voice::{voice_threads, SpeechEngine, Voice, SAMPLE_RATE, VOICE_MODEL_DIR};
const TEXT: [&str; 4] = [
    "Good morning. You have 4 meetings today, and one of them may be a message in formal clothes.",
    "The rent is 2 lakh 45 thousand rupees a month, due on the fifth.",
    "I found three new papers on nearest neighbour search. The second one is worth reading first.",
    "The email to Asha is ready. Read it, and press Send when you are happy with it.",
];
fn main() {
    let root = std::env::args().nth(1).expect("model folder");
    let dir = std::path::Path::new(&root).join(VOICE_MODEL_DIR);
    let engine = Phonon::load(&dir, voice_threads(), Weights::for_this_build()).expect("load");
    for voice in Voice::ALL {
        let mut pcm: Vec<u8> = Vec::new();
        for text in TEXT {
            engine.speak(text, voice, &Default::default(), &mut |sound| {
                for s in sound { pcm.extend(((s.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes()); }
                true
            }).expect("speak");
            pcm.extend(std::iter::repeat(0u8).take(SAMPLE_RATE as usize / 2 * 2 / 2));
        }
        let rate = SAMPLE_RATE as u32;
        let mut wav = Vec::new();
        wav.extend(b"RIFF"); wav.extend((36 + pcm.len() as u32).to_le_bytes()); wav.extend(b"WAVEfmt ");
        wav.extend(16u32.to_le_bytes()); wav.extend(1u16.to_le_bytes()); wav.extend(1u16.to_le_bytes());
        wav.extend(rate.to_le_bytes()); wav.extend((rate * 2).to_le_bytes());
        wav.extend(2u16.to_le_bytes()); wav.extend(16u16.to_le_bytes());
        wav.extend(b"data"); wav.extend((pcm.len() as u32).to_le_bytes()); wav.extend(pcm);
        std::fs::write(format!("{}.wav", voice.name()), wav).expect("write");
    }
}
