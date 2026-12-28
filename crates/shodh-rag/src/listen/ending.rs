//! When the user has stopped talking, from the loudness of the sound alone.
//!
//! Sound is cut into frames of 20 ms. The room's own noise is the quietest moment of the last
//! seconds, so it follows a fan that starts and needs no silence first: the gaps between
//! words show it, also when the user was talking before the first sample. A frame well above
//! it is loud; enough loud frames are speech, and a long enough pause after them is its end.
//! A steady noise, however loud, has no moment well above its own quietest and is not speech.

use std::collections::VecDeque;
use std::time::Duration;

use super::SAMPLE_RATE;

/// 20 ms.
const FRAME: usize = SAMPLE_RATE / 50;
const FRAME_MS: u128 = 20;
/// The seconds looked back on: longer than any pause that ends a take, and long enough to
/// hold a gap between two words.
const LOOK_BACK: usize = 150;
/// How far above the room's noise a frame is loud, in decibels.
const ABOVE_NOISE: f32 = 10.0;
/// Below this, in decibels under the loudest possible, all is silence: a microphone that
/// gives nothing at all would make every whisper of its own loud.
const SILENCE: f32 = -60.0;
/// Loud frames in a row that count: a click or a tap is shorter.
const SOUND_FRAMES: usize = 3;
/// Loud frames that count, in the look-back, that make it speech.
const SPEECH_FRAMES: usize = 8;

/// The pause that ends a take.
pub const END_PAUSE: Duration = Duration::from_millis(1_000);

/// Follows one take, from its first sample.
#[derive(Debug, Clone)]
pub struct EndOfSpeech {
    /// Frames of the pause that ends it.
    pause: usize,
    /// Samples of a frame that is not whole yet.
    rest: Vec<f32>,
    /// Loudness of the last frames, in decibels.
    levels: VecDeque<f32>,
    spoken: bool,
    ended: bool,
}

impl Default for EndOfSpeech {
    fn default() -> Self {
        Self::after(END_PAUSE)
    }
}

impl EndOfSpeech {
    /// Speech ends with a pause of `pause` (at most two seconds).
    pub fn after(pause: Duration) -> Self {
        Self {
            pause: ((pause.as_millis() / FRAME_MS) as usize).clamp(1, 100),
            rest: Vec::with_capacity(FRAME),
            levels: VecDeque::with_capacity(LOOK_BACK),
            spoken: false,
            ended: false,
        }
    }

    /// Something was said so far.
    pub fn spoken(&self) -> bool {
        self.spoken
    }

    /// Something was said, and the user has stopped. Stays so.
    pub fn ended(&self) -> bool {
        self.ended
    }

    /// The next sound of the take, in pieces of any length.
    pub fn feed(&mut self, sound: &[f32]) {
        for sample in sound {
            self.rest.push(*sample);
            if self.rest.len() == FRAME {
                let level = decibels(&self.rest);
                self.rest.clear();
                self.frame(level);
            }
        }
    }

    fn frame(&mut self, level: f32) {
        if self.levels.len() == LOOK_BACK {
            self.levels.pop_front();
        }
        self.levels.push_back(level);
        let noise = self.levels.iter().copied().fold(0.0, f32::min);

        // Back from now: the frames since the last loud ones, and how many were loud.
        let (mut quiet, mut loud, mut run) = (self.levels.len(), 0, 0);
        for (back, level) in self.levels.iter().rev().enumerate() {
            if *level <= noise + ABOVE_NOISE {
                run = 0;
                continue;
            }
            run += 1;
            if run == SOUND_FRAMES {
                quiet = quiet.min(back + 1 - SOUND_FRAMES);
                loud += SOUND_FRAMES;
            } else if run > SOUND_FRAMES {
                loud += 1;
            }
        }
        self.spoken = self.spoken || loud >= SPEECH_FRAMES;
        self.ended = self.ended || (self.spoken && quiet >= self.pause);
    }
}

/// The frame's loudness, without a microphone's constant offset.
fn decibels(frame: &[f32]) -> f32 {
    let count = frame.len() as f32;
    let middle = frame.iter().sum::<f32>() / count;
    let power = frame.iter().map(|s| (s - middle).powi(2)).sum::<f32>() / count;
    // `max` also takes the place of a number that is none.
    (10.0 * power.log10()).max(SILENCE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::{Rng, SeedableRng};

    /// Sound made of `(seconds, loudness of a voice, loudness of the room)`. The voice is a
    /// hum that swells and fades five times a second, as syllables do, down to the room.
    fn sound(parts: &[(f32, f32, f32)]) -> Vec<f32> {
        let mut noise = rand::rngs::StdRng::seed_from_u64(7);
        let mut out = Vec::new();
        for &(seconds, voice, room) in parts {
            for _ in 0..(seconds * SAMPLE_RATE as f32) as usize {
                let t = out.len() as f32 / SAMPLE_RATE as f32;
                let swell = (std::f32::consts::PI * 5.0 * t).sin().powi(2);
                let hum = (std::f32::consts::TAU * 140.0 * t).sin();
                out.push(voice * swell * hum + room * noise.gen_range(-1.0..1.0));
            }
        }
        out
    }

    /// Whether something was said, and the second the take ended.
    fn follow(sound: &[f32]) -> (bool, Option<f32>) {
        let mut ending = EndOfSpeech::default();
        for (n, piece) in sound.chunks(FRAME).enumerate() {
            ending.feed(piece);
            if ending.ended() {
                let end = (n + 1) as f32 * FRAME as f32 / SAMPLE_RATE as f32;
                return (ending.spoken(), Some(end));
            }
        }
        (ending.spoken(), None)
    }

    fn ends_at(sound: &[f32], expected: f32) {
        let (spoken, end) = follow(sound);
        assert!(spoken);
        let end = end.expect("it ends");
        assert!((end - expected).abs() < 0.2, "{end} s, not {expected} s");
    }

    #[test]
    fn it_ends_a_pause_after_the_last_word() {
        ends_at(
            &sound(&[(0.5, 0.0, 0.002), (2.0, 0.3, 0.002), (3.0, 0.0, 0.002)]),
            3.5,
        );
    }

    #[test]
    fn talking_from_the_first_sample_is_heard() {
        ends_at(&sound(&[(1.0, 0.3, 0.002), (2.0, 0.0, 0.002)]), 2.0);
    }

    #[test]
    fn one_short_word_is_enough() {
        ends_at(&sound(&[(0.4, 0.3, 0.002), (2.0, 0.0, 0.002)]), 1.4);
    }

    #[test]
    fn short_pauses_do_not_end_it() {
        let sentence = [(1.5, 0.3, 0.002), (0.7, 0.0, 0.002)].repeat(8);
        let (spoken, end) = follow(&sound(&sentence));
        assert!(spoken);
        assert_eq!(end, None);
    }

    #[test]
    fn a_long_sentence_without_a_pause_does_not_end() {
        assert_eq!(follow(&sound(&[(20.0, 0.3, 0.002)])), (true, None));
    }

    #[test]
    fn a_quiet_voice_and_a_noisy_room_both_work() {
        ends_at(&sound(&[(2.0, 0.02, 0.001), (2.0, 0.0, 0.001)]), 3.0);
        ends_at(&sound(&[(2.0, 0.4, 0.05), (2.0, 0.0, 0.05)]), 3.0);
    }

    #[test]
    fn silence_and_steady_noise_are_not_speech() {
        assert_eq!(follow(&vec![0.0; 10 * SAMPLE_RATE]), (false, None));
        for room in [0.001, 0.05, 0.5] {
            let steady = sound(&[(10.0, 0.0, room)]);
            assert_eq!(follow(&steady), (false, None), "{room}");
        }
    }

    #[test]
    fn a_fan_that_starts_while_talking_only_delays_the_end() {
        let (spoken, end) = follow(&sound(&[
            (2.0, 0.3, 0.002),
            (1.0, 0.3, 0.05),
            (5.0, 0.0, 0.05),
        ]));
        assert!(spoken);
        let end = end.expect("it ends");
        assert!((3.0..6.3).contains(&end), "{end} s");
    }

    #[test]
    fn a_click_is_not_speech_and_does_not_lengthen_a_pause() {
        let mut quiet = sound(&[(3.0, 0.0, 0.002)]);
        quiet[SAMPLE_RATE..SAMPLE_RATE + 400].fill(0.8);
        assert_eq!(follow(&quiet), (false, None));

        let mut said = sound(&[(2.0, 0.3, 0.002), (2.0, 0.0, 0.002)]);
        let click = 5 * SAMPLE_RATE / 2;
        for (n, sample) in said[click..click + 400].iter_mut().enumerate() {
            *sample = if n % 2 == 0 { 0.8 } else { -0.8 };
        }
        ends_at(&said, 3.0);
    }

    #[test]
    fn the_size_of_the_pieces_makes_no_difference() {
        let sound = sound(&[(1.0, 0.3, 0.002), (0.99, 0.0, 0.002)]);
        let state = |size: usize| {
            let mut ending = EndOfSpeech::default();
            for piece in sound.chunks(size) {
                ending.feed(piece);
            }
            (ending.spoken(), ending.ended(), ending.levels, ending.rest)
        };
        let whole = state(sound.len());
        for size in [1, 77, FRAME, 1_600] {
            assert_eq!(state(size), whole, "{size}");
        }
    }

    #[test]
    fn numbers_that_are_none_are_silence() {
        assert_eq!(decibels(&[f32::NAN; FRAME]), SILENCE);
        assert_eq!(decibels(&[0.4; FRAME]), SILENCE, "a constant offset");
    }
}
