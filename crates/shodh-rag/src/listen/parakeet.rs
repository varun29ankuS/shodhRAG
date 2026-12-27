//! Parakeet TDT 0.6B v2 (NVIDIA), run by ONNX Runtime on the processor.
//!
//! Three graphs: the sound's features, the encoder (one row of numbers for every 80 ms), and
//! the decoder, which is asked again and again for the next word piece and how far to move on.
//! The most likely piece is taken each time.

use std::path::Path;
use std::sync::Mutex;

use ort::session::builder::GraphOptimizationLevel;
use ort::session::{Session, SessionInputValue, SessionOutputs};
use ort::value::{DynValue, PrimitiveTensorElementType, Tensor, TensorRef};
use tokio_util::sync::CancellationToken;

use super::{Heard, ListenError, ListeningEngine, LONGEST_TAKE};

pub const PIECES_FILE: &str = "vocab.txt";
pub const FEATURES_FILE: &str = "nemo128.onnx";
pub const ENCODER_FILE: &str = "encoder-model.int8.onnx";
pub const DECODER_FILE: &str = "decoder_joint-model.int8.onnx";

/// Numbers in one row of the encoder's output.
const ROW: usize = 1_024;
/// The shape of each of the decoder's two memories.
const MEMORY: [usize; 3] = [2, 1, 640];
/// Word pieces taken from one row before moving on, against a loop without end.
const MOST_IN_ONE_ROW: usize = 10;
/// The piece that says "nothing here, move on"; the last of the list.
const BLANK: &str = "<blk>";
/// Begins a word in the list of pieces.
const WORD_START: char = '\u{2581}';

/// Threads for listening: as many as the voice takes. At the user's own priority, unlike the
/// voice's: they are waiting for their words.
pub fn listening_threads() -> usize {
    crate::voice::voice_threads()
}

pub struct Parakeet {
    /// One take at a time.
    graphs: Mutex<Graphs>,
    pieces: Vec<String>,
}

struct Graphs {
    features: Session,
    encoder: Session,
    decoder: Session,
}

impl Parakeet {
    /// Loads the model from `dir`, whose files were verified. Blocking.
    pub fn load(dir: &Path, threads: usize) -> Result<Self, ListenError> {
        let list = std::fs::read_to_string(dir.join(PIECES_FILE))
            .map_err(|e| ListenError::Load(format!("{PIECES_FILE}: {e}")))?;
        let open = |file: &str| {
            session(&dir.join(file), threads).map_err(|e| ListenError::Load(format!("{file}: {e}")))
        };
        Ok(Self {
            pieces: pieces(&list)?,
            graphs: Mutex::new(Graphs {
                features: open(FEATURES_FILE)?,
                encoder: open(ENCODER_FILE)?,
                decoder: open(DECODER_FILE)?,
            }),
        })
    }
}

impl ListeningEngine for Parakeet {
    fn hear(&self, sound: &[f32], cancel: &CancellationToken) -> Result<Heard, ListenError> {
        if sound.len() > LONGEST_TAKE {
            return Err(ListenError::Hear("it is too long".to_string()));
        }
        if sound.is_empty() {
            return Ok(Heard::Words(String::new()));
        }
        let mut graphs = self.graphs.lock().unwrap_or_else(|e| e.into_inner());
        let failed = |e: ort::Error| ListenError::Hear(e.to_string());
        let Some(rows) = graphs.encode(sound, cancel).map_err(failed)? else {
            return Ok(Heard::Stopped);
        };
        let blank = self.pieces.len() - 1;
        let mut decoder = Decoder {
            session: &mut graphs.decoder,
            blank,
            memory: [
                blank_memory().map_err(failed)?,
                blank_memory().map_err(failed)?,
            ],
        };
        let taken = most_likely_pieces(rows.count, blank, cancel, |row, last| {
            decoder.next(&rows.row(row), last)
        });
        Ok(match taken.map_err(failed)? {
            Some(taken) => Heard::Words(words(&self.pieces, &taken)),
            None => Heard::Stopped,
        })
    }
}

/// The encoder's output: one row for each 80 ms of sound.
struct Rows {
    /// One line for each of the [`ROW`] numbers, one column for each row, padding included.
    numbers: Vec<f32>,
    columns: usize,
    count: usize,
}

impl Rows {
    fn row(&self, row: usize) -> Vec<f32> {
        (0..ROW)
            .map(|line| self.numbers[line * self.columns + row])
            .collect()
    }
}

impl Graphs {
    /// `None` when it was cancelled.
    fn encode(&mut self, sound: &[f32], cancel: &CancellationToken) -> ort::Result<Option<Rows>> {
        if cancel.is_cancelled() {
            return Ok(None);
        }
        let length = [sound.len() as i64];
        let mut features = self.features.run(vec![
            ("waveforms", view(&[1, sound.len()], sound)?),
            ("waveforms_lens", view(&[1], &length)?),
        ])?;
        let signal = take(&mut features, "features")?;
        let length = take(&mut features, "features_lens")?;
        if cancel.is_cancelled() {
            return Ok(None);
        }
        let encoded = self
            .encoder
            .run(vec![("audio_signal", &signal), ("length", &length)])?;
        let numbers = get(&encoded, "outputs")?.try_extract_tensor::<f32>()?.1;
        let count = get(&encoded, "encoded_lengths")?
            .try_extract_tensor::<i64>()?
            .1
            .first()
            .and_then(|count| usize::try_from(*count).ok())
            .unwrap_or(0);
        let columns = numbers.len() / ROW;
        if count > columns {
            return Err(ort::Error::new(format!("{count} rows of {columns}")));
        }
        Ok(Some(Rows {
            numbers: numbers.to_vec(),
            columns,
            count,
        }))
    }
}

struct Decoder<'s> {
    session: &'s mut Session,
    blank: usize,
    /// What it remembers of the pieces taken so far.
    memory: [DynValue; 2],
}

fn blank_memory() -> ort::Result<DynValue> {
    let zeros = vec![0.0_f32; MEMORY.iter().product()];
    Ok(Tensor::from_array((MEMORY, zeros))?.into_dyn())
}

impl Decoder<'_> {
    /// The next piece at `row` after the piece `last`, and how many rows to move on by.
    fn next(&mut self, row: &[f32], last: usize) -> ort::Result<(usize, usize)> {
        let last = [last as i32];
        let one = [1_i32];
        let mut outputs = self.session.run(vec![
            ("encoder_outputs", view(&[1, ROW, 1], row)?),
            ("targets", view(&[1, 1], &last)?),
            ("target_length", view(&[1], &one)?),
            ("input_states_1", (&self.memory[0]).into()),
            ("input_states_2", (&self.memory[1]).into()),
        ])?;
        let scores = get(&outputs, "outputs")?.try_extract_tensor::<f32>()?.1;
        let Some((pieces, moves)) = scores
            .split_at_checked(self.blank + 1)
            .filter(|(_, moves)| !moves.is_empty())
        else {
            return Err(ort::Error::new(format!("{} scores", scores.len())));
        };
        let next = (most_likely(pieces), most_likely(moves));
        // A blank changes nothing it remembers.
        if next.0 != self.blank {
            self.memory = [
                take(&mut outputs, "output_states_1")?,
                take(&mut outputs, "output_states_2")?,
            ];
        }
        Ok(next)
    }
}

/// Asks `next` (the row, the last piece) for one piece after another until all `rows` are
/// passed. At most [`MOST_IN_ONE_ROW`] pieces come from a row, so it always ends. `None` when
/// it was cancelled.
fn most_likely_pieces<E>(
    rows: usize,
    blank: usize,
    cancel: &CancellationToken,
    mut next: impl FnMut(usize, usize) -> Result<(usize, usize), E>,
) -> Result<Option<Vec<usize>>, E> {
    let mut taken: Vec<usize> = Vec::new();
    let (mut row, mut here) = (0, 0);
    while row < rows {
        if cancel.is_cancelled() {
            return Ok(None);
        }
        let (piece, on) = next(row, taken.last().copied().unwrap_or(blank))?;
        if piece != blank {
            taken.push(piece);
            here += 1;
        }
        if on > 0 {
            row += on;
            here = 0;
        } else if piece == blank || here >= MOST_IN_ONE_ROW {
            row += 1;
            here = 0;
        }
    }
    Ok(Some(taken))
}

fn most_likely(scores: &[f32]) -> usize {
    scores
        .iter()
        .enumerate()
        .fold(0, |best, (i, s)| if *s > scores[best] { i } else { best })
}

/// The list of pieces: one on each line, with its number after it, the blank last.
fn pieces(list: &str) -> Result<Vec<String>, ListenError> {
    let wrong = |line: usize| ListenError::Load(format!("{PIECES_FILE}: line {}", line + 1));
    let mut pieces = Vec::new();
    for (n, line) in list.lines().enumerate() {
        let (piece, number) = line.rsplit_once(' ').ok_or_else(|| wrong(n))?;
        if number.parse() != Ok(n) {
            return Err(wrong(n));
        }
        pieces.push(piece.to_string());
    }
    if pieces.last().map(String::as_str) != Some(BLANK) {
        return Err(ListenError::Load(format!("{PIECES_FILE}: no {BLANK}")));
    }
    Ok(pieces)
}

fn words(pieces: &[String], taken: &[usize]) -> String {
    let text: String = taken.iter().map(|&piece| pieces[piece].as_str()).collect();
    text.replace(WORD_START, " ").trim().to_string()
}

fn session(path: &Path, threads: usize) -> Result<Session, String> {
    Session::builder()
        .map_err(|e| e.to_string())?
        // Level 2, as its accuracy was measured.
        .with_optimization_level(GraphOptimizationLevel::Level2)
        .map_err(|e| e.to_string())?
        .with_intra_threads(threads)
        .map_err(|e| e.to_string())?
        .with_inter_threads(1)
        .map_err(|e| e.to_string())?
        // Neither an arena nor a memory pattern: with them a long take's buffers would stay
        // in memory until the model is unloaded.
        .with_execution_providers([ort::ep::CPU::default().with_arena_allocator(false).build()])
        .map_err(|e| e.to_string())?
        .with_memory_pattern(false)
        .map_err(|e| e.to_string())?
        .commit_from_file(path)
        .map_err(|e| e.to_string())
}

fn view<'v, T>(shape: &[usize], numbers: &'v [T]) -> ort::Result<SessionInputValue<'v>>
where
    T: PrimitiveTensorElementType + std::fmt::Debug + Clone + 'static,
{
    Ok(TensorRef::from_array_view((shape.to_vec(), numbers))?.into())
}

fn missing(name: &str) -> ort::Error {
    ort::Error::new(format!("the model gave no {name}"))
}

fn get<'o>(outputs: &'o SessionOutputs, name: &str) -> ort::Result<&'o DynValue> {
    outputs.get(name).ok_or_else(|| missing(name))
}

fn take(outputs: &mut SessionOutputs, name: &str) -> ort::Result<DynValue> {
    outputs.remove(name).ok_or_else(|| missing(name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::convert::Infallible;

    const NOTHING: usize = 9;

    /// Decodes with `script`: for each question asked, the piece and the move it answers.
    fn decode(rows: usize, script: &[(usize, usize)]) -> (Vec<usize>, Vec<(usize, usize)>) {
        let mut asked = Vec::new();
        let taken = most_likely_pieces(rows, NOTHING, &CancellationToken::new(), |row, last| {
            asked.push((row, last));
            Ok::<_, Infallible>(script[asked.len() - 1])
        });
        (taken.unwrap().unwrap(), asked)
    }

    #[test]
    fn pieces_follow_the_moves_and_the_last_piece_is_remembered_over_blanks() {
        let (taken, asked) = decode(6, &[(1, 0), (2, 2), (NOTHING, 0), (NOTHING, 2), (3, 1)]);
        assert_eq!(taken, [1, 2, 3]);
        // (row, last piece): stays for a move of 0, unless the piece was the blank.
        assert_eq!(asked, [(0, NOTHING), (0, 1), (2, 2), (3, 2), (5, 2)]);
    }

    #[test]
    fn a_model_that_never_moves_on_still_ends() {
        let mut asked = 0;
        let taken = most_likely_pieces(3, NOTHING, &CancellationToken::new(), |_, _| {
            asked += 1;
            Ok::<_, Infallible>((1, 0))
        });
        assert_eq!(taken.unwrap().unwrap().len(), 3 * MOST_IN_ONE_ROW);
        assert_eq!(asked, 3 * MOST_IN_ONE_ROW);
    }

    #[test]
    fn cancelling_stops_at_the_next_step() {
        let cancel = CancellationToken::new();
        let mut asked = 0;
        let taken = most_likely_pieces(100, NOTHING, &cancel, |_, _| {
            asked += 1;
            if asked == 4 {
                cancel.cancel();
            }
            Ok::<_, Infallible>((1, 1))
        });
        assert_eq!((taken.unwrap(), asked), (None, 4));
    }

    #[test]
    fn a_failure_ends_the_take() {
        let taken = most_likely_pieces(9, NOTHING, &CancellationToken::new(), |row, _| {
            if row < 2 {
                Ok((1, 1))
            } else {
                Err("broken")
            }
        });
        assert_eq!(taken, Err("broken"));
    }

    #[test]
    fn pieces_become_words() {
        let list = pieces("\u{2581}the 0\n\u{2581}ren 1\nt 2\n. 3\n<blk> 4\n").unwrap();
        assert_eq!(words(&list, &[0, 1, 2, 3]), "the rent.");
        assert_eq!(words(&list, &[]), "");
    }

    #[test]
    fn a_damaged_list_of_pieces_is_refused() {
        for list in ["", "a 0\nb 1\n", "a 0\n<blk> 2\n", "a\n<blk> 1\n"] {
            assert!(matches!(pieces(list), Err(ListenError::Load(_))), "{list}");
        }
    }

    #[test]
    fn the_first_of_equals_is_the_most_likely() {
        assert_eq!(most_likely(&[0.1, 0.7, 0.7, -1.0]), 1);
    }

    #[test]
    fn a_folder_without_the_files_does_not_load() {
        let dir = tempfile::tempdir().unwrap();
        let loaded = Parakeet::load(dir.path(), 1);
        assert!(matches!(loaded, Err(ListenError::Load(_))));
    }
}
