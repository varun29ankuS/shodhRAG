//! OCR for scanned PDFs and images with PaddleOCR's PP-OCRv6 models (Apache-2.0),
//! run with ONNX Runtime on every platform.
//!
//! A page is rendered ([`raster`]), text lines are detected with the DB
//! detector ([`det`]), each line is cut out straightened ([`geometry`]) and
//! recognised with the CTC recogniser ([`rec`]), and the lines are put in
//! reading order ([`order`]). Pre- and post-processing follow the models'
//! `inference.yml`; the deviations are documented where they are made.
//!
//! The models are pinned in [`crate::embeddings::model_store::ocr_model_artifacts`],
//! installed with the search models, loaded on the first scanned page and
//! dropped when idle ([`SharedOcrModel`]). Without them, Windows falls back to
//! the system OCR ([`super::windows_ocr`]) and other platforms have no OCR
//! ([`ScanReaderMissing`]).
//!
//! OCR runs behind the user's work: half the logical cores, at below-normal
//! priority ([`priority`]). The app runs it in a child process ([`worker`]).
//! Reads the user waits for (a window on screen, a pasted image) run in a
//! child of their own at normal priority ([`worker::screen_ocr_worker`]) and
//! return each line with its box ([`PpOcr::read_lines`]).

pub mod cache;
pub mod det;
pub mod gate;
pub mod geometry;
pub mod order;
pub mod priority;
pub mod raster;
pub mod rec;
pub mod worker;

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::{anyhow, bail, Context, Result};
use image::RgbImage;
use ort::session::builder::GraphOptimizationLevel;
use ort::session::Session;
use ort::value::Value;
use serde::{Deserialize, Serialize};

use crate::embeddings::model_store::OCR_MODEL_DIR;
use det::{DetBox, DetParams};
use geometry::Quad;
pub use priority::OcrPriority;
use rec::{Charset, Recognized};

/// Id of the model set, recorded in the metadata of documents it read.
pub const OCR_MODEL_ID: &str = "pp-ocrv6-small";

/// Files of the model set, relative to the model directory.
pub const DET_MODEL_FILE: &str = "det.onnx";
pub const DET_CONFIG_FILE: &str = "det.yml";
pub const REC_MODEL_FILE: &str = "rec.onnx";
pub const REC_CONFIG_FILE: &str = "rec.yml";

/// Most pixels the detector reads at once (see [`det::bands`]): a Letter page
/// at 300 dpi is detected in bands of 2550 x 768. Chosen by measurement on the
/// scanned evaluation set (`shodh-eval ocr`).
pub const DET_BAND_PIXELS: u32 = 2_000_000;

/// Lines recognised with a lower mean character probability are dropped
/// (PaddleOCR's `drop_score`): specks and smudges read as stray glyphs.
pub const MIN_LINE_SCORE: f32 = 0.5;

/// Most crops recognised in one batch (PaddleOCR's `rec_batch_num`).
const REC_BATCH: usize = 6;
/// Most padded input width per recognition batch, in pixels: the output is
/// `batch x width/8 x classes` floats, about 30 MB at this budget with the
/// 18,710-class dictionary.
const REC_WIDTH_BUDGET: u32 = 3200;

/// A scan was not read because the scan reader (this OCR model) is not
/// installed and no other engine could read it. The indexer reports such
/// files so they are read once it is installed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("this file is a scan, and the scan reader (31 MB) that reads scans is not installed")]
pub struct ScanReaderMissing;

/// The installed OCR model, shared by the parsers. Loaded on first use and
/// dropped when idle.
pub type SharedOcrModel = std::sync::Arc<crate::lazy_model::LazyModel<PpOcr>>;

/// A handle for an OCR model that is not installed yet.
pub fn shared_ocr_model() -> SharedOcrModel {
    std::sync::Arc::new(crate::lazy_model::LazyModel::new("OCR model"))
}

/// The model directory under a model root.
pub fn model_dir(root: &Path) -> PathBuf {
    root.join(OCR_MODEL_DIR)
}

/// Whether every file of the model set is in `dir`.
pub fn is_installed(dir: &Path) -> bool {
    [
        DET_MODEL_FILE,
        DET_CONFIG_FILE,
        REC_MODEL_FILE,
        REC_CONFIG_FILE,
    ]
    .iter()
    .all(|f| dir.join(f).is_file())
}

/// One recognised line: its box in page pixels, text and confidence.
#[derive(Debug, Clone, PartialEq)]
pub struct OcrLine {
    pub quad: Quad,
    pub text: String,
    pub score: f32,
}

/// What OCR read on one page image.
#[derive(Debug, Clone, PartialEq)]
pub struct OcrPage {
    pub width: u32,
    pub height: u32,
    pub lines: Vec<OcrLine>,
}

impl OcrPage {
    /// Blocks of lines in reading order (see [`order`]).
    pub fn blocks(&self) -> Vec<Vec<String>> {
        let lines: Vec<(Quad, &str)> = self
            .lines
            .iter()
            .map(|l| (l.quad, l.text.as_str()))
            .collect();
        order::reading_order(&lines)
    }

    /// The page's text in reading order: blocks separated by blank lines.
    pub fn text(&self) -> String {
        order::page_text(&self.blocks())
    }

    /// Each line with its axis-aligned box, kept inside the page, sorted by
    /// top edge and then left edge. That is not reading order (columns,
    /// tables and lines of a row sharing no top edge are not grouped): read
    /// text in order with [`lines_text`] or [`order::reading_order`].
    pub fn line_boxes(&self) -> Vec<LineBox> {
        let (w, h) = (self.width as f32, self.height as f32);
        let mut lines: Vec<LineBox> = self
            .lines
            .iter()
            .map(|line| {
                let (left, top, right, bottom) = line.quad.bounds();
                let (left, right) = (left.clamp(0.0, w), right.clamp(0.0, w));
                let (top, bottom) = (top.clamp(0.0, h), bottom.clamp(0.0, h));
                LineBox {
                    text: line.text.clone(),
                    score: line.score,
                    bounds: OcrBox {
                        x: left,
                        y: top,
                        width: right - left,
                        height: bottom - top,
                    },
                }
            })
            .collect();
        lines.sort_by(|a, b| {
            a.bounds
                .y
                .total_cmp(&b.bounds.y)
                .then(a.bounds.x.total_cmp(&b.bounds.x))
        });
        lines
    }
}

/// A box on an image, in its pixels: left, top, width and height.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct OcrBox {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl OcrBox {
    /// The same box on the image scaled by `sx` across and `sy` down.
    pub fn scaled(self, sx: f32, sy: f32) -> Self {
        Self {
            x: self.x * sx,
            y: self.y * sy,
            width: self.width * sx,
            height: self.height * sy,
        }
    }
}

/// The factors that take a box on an image of `from` pixels (width, height)
/// to the same box on that image at `to` pixels: `(sx, sy)`.
pub fn scale_factors(from: (u32, u32), to: (u32, u32)) -> (f32, f32) {
    (
        to.0 as f32 / from.0.max(1) as f32,
        to.1 as f32 / from.1.max(1) as f32,
    )
}

/// One line OCR read on an image: its text, its confidence (0 to 1) and its
/// box in the image's pixels.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LineBox {
    pub text: String,
    pub score: f32,
    pub bounds: OcrBox,
}

/// The text of `lines` in reading order ([`order`]): blocks separated by
/// blank lines, the lines of a block by newlines, a table row as one line.
pub fn lines_text(lines: &[LineBox]) -> String {
    let quads: Vec<(Quad, &str)> = lines
        .iter()
        .map(|line| {
            let b = line.bounds;
            let (l, t, r, bt) = (b.x, b.y, b.x + b.width, b.y + b.height);
            (
                Quad([
                    geometry::Point::new(l, t),
                    geometry::Point::new(r, t),
                    geometry::Point::new(r, bt),
                    geometry::Point::new(l, bt),
                ]),
                line.text.as_str(),
            )
        })
        .collect();
    order::page_text(&order::reading_order(&quads))
}

/// The mean confidence of `lines` (0 when there are none).
pub fn mean_score(lines: &[LineBox]) -> f32 {
    if lines.is_empty() {
        return 0.0;
    }
    lines.iter().map(|l| l.score).sum::<f32>() / lines.len() as f32
}

/// `PostProcess` values of a detector's `inference.yml` (`thresh`,
/// `box_thresh`, `unclip_ratio`, `max_candidates`), as `key: number` lines
/// indented under `PostProcess:`.
fn det_params(yml: &str, band_pixels: u32) -> Result<DetParams> {
    let mut in_post = false;
    let mut values = std::collections::HashMap::new();
    for line in yml.lines() {
        if !line.starts_with(' ') {
            in_post = line.trim_end() == "PostProcess:";
            continue;
        }
        if !in_post {
            continue;
        }
        if let Some((key, value)) = line.trim().split_once(':') {
            values.insert(key.trim().to_string(), value.trim().to_string());
        }
    }
    let number = |key: &str| -> Result<f32> {
        values
            .get(key)
            .with_context(|| format!("det.yml has no PostProcess.{key}"))?
            .parse::<f32>()
            .with_context(|| format!("det.yml PostProcess.{key} is not a number"))
    };
    if values.get("name").map(String::as_str) != Some("DBPostProcess") {
        bail!("det.yml does not describe a DB detector");
    }
    Ok(DetParams {
        thresh: number("thresh")?,
        box_thresh: number("box_thresh")?,
        unclip_ratio: number("unclip_ratio")?,
        max_candidates: number("max_candidates")? as usize,
        band_pixels,
    })
}

/// How the model set runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OcrSettings {
    /// Most pixels the detector reads at once (see [`DET_BAND_PIXELS`]).
    pub det_band_pixels: u32,
    /// Intra-op threads of each session, the calling thread included.
    pub threads: usize,
    /// Whose work the sessions read for: [`OcrPriority::Background`] runs
    /// their threads below normal ([`priority::BackgroundThreads`]).
    pub priority: OcrPriority,
}

impl Default for OcrSettings {
    fn default() -> Self {
        Self {
            det_band_pixels: DET_BAND_PIXELS,
            threads: priority::ocr_threads(),
            priority: OcrPriority::Background,
        }
    }
}

/// An ONNX session on `threads` intra-op threads. At
/// [`OcrPriority::Background`] the threads ONNX Runtime starts run below
/// normal priority ([`priority::BackgroundThreads`]). They sleep between
/// operators instead of spinning, so a page being read does not keep idle
/// cores busy.
fn session(bytes: &[u8], threads: usize, level: OcrPriority) -> Result<Session> {
    let builder = Session::builder()
        .map_err(|e| anyhow!("ONNX session builder: {e:?}"))?
        .with_optimization_level(GraphOptimizationLevel::Level3)
        .map_err(|e| anyhow!("ONNX optimization level: {e:?}"))?
        .with_intra_threads(threads)
        .map_err(|e| anyhow!("ONNX intra threads: {e:?}"))?
        .with_inter_threads(1)
        .map_err(|e| anyhow!("ONNX inter threads: {e:?}"))?
        .with_intra_op_spinning(false)
        .map_err(|e| anyhow!("ONNX intra-op spinning: {e:?}"))?;
    let builder = match level {
        OcrPriority::Background => builder
            .with_thread_manager(priority::BackgroundThreads)
            .map_err(|e| anyhow!("ONNX thread manager: {e:?}"))?,
        OcrPriority::Normal => builder,
    };
    builder
        // No arena and no memory pattern (as for the embedder): activations
        // are freed after each page instead of staying resident at the size
        // of the largest page seen.
        .with_execution_providers([ort::ep::CPU::default().with_arena_allocator(false).build()])
        .map_err(|e| anyhow!("ONNX CPU execution provider: {e:?}"))?
        .with_memory_pattern(false)
        .map_err(|e| anyhow!("ONNX memory pattern: {e:?}"))?
        .commit_from_memory(bytes)
        .map_err(|e| anyhow!("loading the ONNX model: {e:?}"))
}

/// The loaded detector and recogniser. Inference takes `&mut` on a session,
/// so each sits behind a mutex; pages are read one at a time.
pub struct PpOcr {
    det: Mutex<Session>,
    rec: Mutex<Session>,
    charset: Charset,
    params: DetParams,
    dir: PathBuf,
}

impl std::fmt::Debug for PpOcr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PpOcr")
            .field("dir", &self.dir)
            .field("params", &self.params)
            .finish_non_exhaustive()
    }
}

impl PpOcr {
    /// Loads the model set from `dir` (the `pp-ocrv6` directory of the model
    /// root) with the default settings.
    pub fn load(dir: &Path) -> Result<Self> {
        Self::load_with(dir, OcrSettings::default())
    }

    /// Loads the model set from `dir` with `settings`.
    pub fn load_with(dir: &Path, settings: OcrSettings) -> Result<Self> {
        if !is_installed(dir) {
            bail!("the OCR model is not installed in {}", dir.display());
        }
        let read = |file: &str| {
            std::fs::read(dir.join(file))
                .with_context(|| format!("reading {}", dir.join(file).display()))
        };
        let text = |file: &str| -> Result<String> {
            String::from_utf8(read(file)?).with_context(|| format!("{file} is not UTF-8"))
        };
        let params = det_params(&text(DET_CONFIG_FILE)?, settings.det_band_pixels)?;
        let charset = Charset::from_inference_yml(&text(REC_CONFIG_FILE)?)?;
        let threads = settings.threads.max(1);
        let det = session(&read(DET_MODEL_FILE)?, threads, settings.priority)
            .context("loading the OCR detector")?;
        let rec = session(&read(REC_MODEL_FILE)?, threads, settings.priority)
            .context("loading the OCR recogniser")?;
        Ok(Self {
            det: Mutex::new(det),
            rec: Mutex::new(rec),
            charset,
            params,
            dir: dir.to_path_buf(),
        })
    }

    /// Text line boxes on `img`, in page pixels: the page detected band by
    /// band (see [`det::bands`]), at most [`det::MAX_WIDTH`] wide.
    pub fn detect(&self, img: &RgbImage) -> Result<Vec<DetBox>> {
        let scaled;
        let (page, scale) = if img.width() > det::MAX_WIDTH {
            let s = det::MAX_WIDTH as f32 / img.width() as f32;
            let h = ((img.height() as f32 * s).round() as u32).max(1);
            scaled = image::imageops::resize(
                img,
                det::MAX_WIDTH,
                h,
                image::imageops::FilterType::Triangle,
            );
            (&scaled, s)
        } else {
            (img, 1.0)
        };
        let mut boxes = Vec::new();
        for band in det::bands(page.width(), page.height(), self.params.band_pixels) {
            let view =
                image::imageops::crop_imm(page, 0, band.top, page.width(), band.height).to_image();
            for b in self.detect_band(&view)? {
                let quad = Quad(
                    b.quad
                        .0
                        .map(|p| geometry::Point::new(p.x, p.y + band.top as f32)),
                );
                if band.owns(quad.center().y) {
                    boxes.push(DetBox {
                        quad: quad.scaled(1.0 / scale, 1.0 / scale),
                        score: b.score,
                    });
                }
            }
        }
        Ok(boxes)
    }

    /// Text line boxes on one band, in band pixels.
    fn detect_band(&self, band: &RgbImage) -> Result<Vec<DetBox>> {
        let (data, w, h) = det::prepare(band);
        let input = Value::from_array((vec![1usize, 3, h as usize, w as usize], data))
            .map_err(|e| anyhow!("detector input: {e:?}"))?;
        let mut session = self.det.lock().unwrap_or_else(|e| e.into_inner());
        let outputs = session
            .run(ort::inputs!["x" => input])
            .map_err(|e| anyhow!("text detection failed: {e:?}"))?;
        let (shape, prob) = outputs[0]
            .try_extract_tensor::<f32>()
            .map_err(|e| anyhow!("detector output: {e:?}"))?;
        if shape.len() != 4 || shape[2] as u32 != h || shape[3] as u32 != w {
            bail!("detector output has shape {shape:?} for a {w} x {h} input");
        }
        Ok(det::postprocess(
            prob,
            w as usize,
            h as usize,
            band.dimensions(),
            &self.params,
        ))
    }

    /// Recognises `crops` (straightened lines), in order.
    pub fn recognize(&self, crops: &[RgbImage]) -> Result<Vec<Recognized>> {
        let widths: Vec<u32> = crops.iter().map(rec::scaled_width).collect();
        let mut out: Vec<Option<Recognized>> = vec![None; crops.len()];
        let mut session = self.rec.lock().unwrap_or_else(|e| e.into_inner());
        for batch in rec::batches(&widths, REC_BATCH, REC_WIDTH_BUDGET) {
            let refs: Vec<&RgbImage> = batch.iter().map(|&i| &crops[i]).collect();
            let (data, width) = rec::batch_input(&refs);
            let input = Value::from_array((
                vec![refs.len(), 3, rec::REC_HEIGHT as usize, width as usize],
                data,
            ))
            .map_err(|e| anyhow!("recogniser input: {e:?}"))?;
            let outputs = session
                .run(ort::inputs!["x" => input])
                .map_err(|e| anyhow!("text recognition failed: {e:?}"))?;
            let (shape, probs) = outputs[0]
                .try_extract_tensor::<f32>()
                .map_err(|e| anyhow!("recogniser output: {e:?}"))?;
            if shape.len() != 3 || shape[0] as usize != refs.len() {
                bail!(
                    "recogniser output has shape {shape:?} for {} lines",
                    refs.len()
                );
            }
            if shape[2] as usize != self.charset.len() {
                bail!(
                    "the recogniser has {} classes but its dictionary gives {}",
                    shape[2],
                    self.charset.len()
                );
            }
            let steps = shape[1] as usize;
            let per_line = steps * self.charset.len();
            for (k, &i) in batch.iter().enumerate() {
                let line = &probs[k * per_line..(k + 1) * per_line];
                out[i] = Some(rec::ctc_decode(line, steps, &self.charset));
            }
        }
        Ok(out.into_iter().flatten().collect())
    }

    /// Reads one page image: detection, crops, recognition; lines below
    /// [`MIN_LINE_SCORE`] or without text are dropped.
    pub fn read_page(&self, img: &RgbImage) -> Result<OcrPage> {
        let boxes = self.detect(img)?;
        let (quads, crops): (Vec<Quad>, Vec<RgbImage>) = boxes
            .iter()
            .filter_map(|b| geometry::crop_quad(img, &b.quad).map(|c| (b.quad, c)))
            .unzip();
        let texts = self.recognize(&crops)?;
        let lines = quads
            .into_iter()
            .zip(texts)
            .filter(|(_, r)| r.score >= MIN_LINE_SCORE && !r.text.trim().is_empty())
            .map(|(quad, r)| OcrLine {
                quad,
                text: r.text.trim().to_string(),
                score: r.score,
            })
            .collect();
        Ok(OcrPage {
            width: img.width(),
            height: img.height(),
            lines,
        })
    }

    /// Reads `img` ([`Self::read_page`]): each line with its box in the
    /// image's pixels, sorted by top edge then left edge, not in reading
    /// order ([`OcrPage::line_boxes`]).
    pub fn read_lines(&self, img: &RgbImage) -> Result<Vec<LineBox>> {
        Ok(self.read_page(img)?.line_boxes())
    }
}

/// What OCR read from each page of a file, in order, and the pages it could
/// not read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OcrPages {
    /// The text of every page, in order: empty for a blank page and for one
    /// that could not be read.
    pub texts: Vec<String>,
    /// The pages (1-based) that could not be rendered or read.
    pub failed: Vec<usize>,
    /// Why the first of them could not be read.
    pub first_error: Option<String>,
}

/// Reads `count` pages of the file at `path` with `read_page` (given the
/// 0-based page), in order; `on_page(page, pages)` is called before each
/// page (1-based). A page that cannot be read is logged, reads as empty and
/// is listed in [`OcrPages::failed`]; the other pages are kept.
pub fn read_each_page(
    count: usize,
    path: &Path,
    on_page: &dyn Fn(usize, usize),
    mut read_page: impl FnMut(usize) -> Result<String>,
) -> std::result::Result<OcrPages, gate::OcrInterrupted> {
    let mut read = OcrPages {
        texts: Vec::with_capacity(count),
        ..OcrPages::default()
    };
    for index in 0..count {
        // Paused: held here; cancelled: the rest is not read.
        gate::before_page()?;
        on_page(index + 1, count);
        match read_page(index) {
            Ok(text) => read.texts.push(text),
            Err(e) => {
                tracing::warn!(
                    page = index + 1,
                    error = %format!("{e:#}"),
                    "OCR skipped a page: {}",
                    crate::log_safe::file(&path)
                );
                read.texts.push(String::new());
                read.failed.push(index + 1);
                if read.first_error.is_none() {
                    read.first_error = Some(format!("{e:#}"));
                }
            }
        }
    }
    Ok(read)
}

/// Each page of the PDF in `bytes` rendered at `dpi` and read by `model`,
/// in order ([`read_each_page`]: a page that cannot be rendered or read
/// reads as empty and is listed as failed).
pub fn read_pdf(
    model: &PpOcr,
    bytes: &[u8],
    dpi: u32,
    path: &Path,
    on_page: &dyn Fn(usize, usize),
) -> Result<OcrPages> {
    let pages = raster::PdfPages::open(bytes)?;
    Ok(read_each_page(pages.count(), path, on_page, |index| {
        pages
            .render(index, dpi)
            .and_then(|img| model.read_page(&img))
            .map(|page| page.text())
    })?)
}

/// The image file at `path` read by `model`.
pub fn read_image(model: &PpOcr, path: &Path) -> Result<String> {
    let img = raster::load_image(path)?;
    Ok(model.read_page(&img)?.text())
}

/// The screen fixture: two lines of text drawn at known places, for the line
/// box tests here, in the OCR child and in Windows OCR.
#[cfg(test)]
pub(crate) mod screen_fixture {
    use super::OcrBox;
    use image::RgbImage;

    /// Each line of the fixture and the rows it was drawn in.
    pub const LINES: [(&str, u32, u32); 2] =
        [("Submit form", 0, 100), ("Reviewer 2 comments", 100, 200)];

    /// `tests/fixtures/ocr/screen_lines.png`: 600 x 200 pixels, black Arial
    /// at 28 px on white, "Submit form" drawn at (40, 40) and "Reviewer 2
    /// comments" at (40, 120).
    pub fn png() -> Vec<u8> {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/ocr/screen_lines.png");
        std::fs::read(&path).unwrap_or_else(|e| panic!("reading {}: {e}", path.display()))
    }

    pub fn image() -> RgbImage {
        image::load_from_memory(&png())
            .expect("the screen fixture is a PNG")
            .to_rgb8()
    }

    /// The box of the ink (pixels darker than mid-grey) in rows `top..bottom`.
    pub fn ink(img: &RgbImage, top: u32, bottom: u32) -> OcrBox {
        let (mut left, mut right, mut first, mut last) = (u32::MAX, 0, u32::MAX, 0);
        for y in top..bottom.min(img.height()) {
            for x in 0..img.width() {
                if img.get_pixel(x, y).0.iter().all(|&c| c < 128) {
                    left = left.min(x);
                    right = right.max(x);
                    first = first.min(y);
                    last = last.max(y);
                }
            }
        }
        assert!(left <= right, "no ink in rows {top}..{bottom}");
        OcrBox {
            x: left as f32,
            y: first as f32,
            width: (right + 1 - left) as f32,
            height: (last + 1 - first) as f32,
        }
    }

    /// Whether each side of `found` is within `tolerance` pixels of the same
    /// side of `expected`.
    pub fn near(found: OcrBox, expected: OcrBox, tolerance: f32) -> bool {
        let sides = |b: OcrBox| [b.x, b.y, b.x + b.width, b.y + b.height];
        sides(found)
            .iter()
            .zip(sides(expected))
            .all(|(f, e)| (f - e).abs() <= tolerance)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_screen_fixture_has_its_lines_where_they_were_drawn() {
        let img = screen_fixture::image();
        assert_eq!(img.dimensions(), (600, 200));
        // Measured when the fixture was drawn.
        let expected = [
            OcrBox {
                x: 46.0,
                y: 46.0,
                width: 149.0,
                height: 20.0,
            },
            OcrBox {
                x: 47.0,
                y: 126.0,
                width: 271.0,
                height: 20.0,
            },
        ];
        for ((_, top, bottom), expected) in screen_fixture::LINES.iter().zip(expected) {
            assert_eq!(screen_fixture::ink(&img, *top, *bottom), expected);
        }
    }

    /// A line box from its edges.
    fn line(text: &str, left: f32, top: f32, right: f32, bottom: f32) -> LineBox {
        LineBox {
            text: text.to_string(),
            score: 0.9,
            bounds: OcrBox {
                x: left,
                y: top,
                width: right - left,
                height: bottom - top,
            },
        }
    }

    #[test]
    fn line_boxes_stay_on_the_page_and_go_top_to_bottom() {
        let quad = |l: f32, t: f32, r: f32, b: f32| {
            Quad([
                geometry::Point::new(l, t),
                geometry::Point::new(r, t),
                geometry::Point::new(r, b),
                geometry::Point::new(l, b),
            ])
        };
        let page = OcrPage {
            width: 200,
            height: 100,
            lines: vec![
                OcrLine {
                    quad: quad(10.0, 60.0, 90.0, 80.0),
                    text: "second".to_string(),
                    score: 0.8,
                },
                // Unclipped past the page's edges.
                OcrLine {
                    quad: quad(-3.0, -2.0, 205.0, 18.0),
                    text: "first".to_string(),
                    score: 0.7,
                },
            ],
        };
        assert_eq!(
            page.line_boxes(),
            vec![
                LineBox {
                    text: "first".to_string(),
                    score: 0.7,
                    bounds: OcrBox {
                        x: 0.0,
                        y: 0.0,
                        width: 200.0,
                        height: 18.0,
                    },
                },
                LineBox {
                    text: "second".to_string(),
                    score: 0.8,
                    bounds: OcrBox {
                        x: 10.0,
                        y: 60.0,
                        width: 80.0,
                        height: 20.0,
                    },
                },
            ]
        );
    }

    /// Lines in any order read as the page does: a row left to right, blocks
    /// apart by a blank line.
    #[test]
    fn boxes_scale_across_and_down_separately() {
        let b = OcrBox {
            x: 10.0,
            y: 20.0,
            width: 30.0,
            height: 40.0,
        };
        assert_eq!(
            b.scaled(2.0, 0.5),
            OcrBox {
                x: 20.0,
                y: 10.0,
                width: 60.0,
                height: 20.0,
            }
        );
        // A 1000 x 300 image read at 500 x 100: its boxes go back by 2 and 3.
        assert_eq!(scale_factors((500, 100), (1000, 300)), (2.0, 3.0));
        assert_eq!(scale_factors((640, 480), (640, 480)), (1.0, 1.0));
    }

    /// The code that reads images from memory (the OCR child's request
    /// handling, Windows OCR) writes no file: no screenshot or pasted image
    /// reaches the disk.
    #[test]
    fn in_memory_ocr_writes_no_file() {
        for (name, source) in [
            ("worker.rs", include_str!("worker.rs")),
            ("windows_ocr.rs", include_str!("../windows_ocr.rs")),
        ] {
            // The file's own code: everything before its top-level tests.
            let code = source.split("\nmod tests {").next().unwrap_or(source);
            assert!(code.len() < source.len(), "{name} has no tests module");
            for written in [
                "fs::write",
                "File::create",
                "OpenOptions",
                "temp_dir",
                ".save(",
                "save_with_format",
                "CreateFileAsync",
            ] {
                assert!(!code.contains(written), "{written} in {name}");
            }
        }
    }

    #[test]
    fn lines_read_as_text_in_reading_order() {
        let lines = [
            line("comments", 160.0, 126.0, 300.0, 146.0),
            line("form", 140.0, 46.0, 200.0, 66.0),
            line("Reviewer 2", 40.0, 126.0, 150.0, 146.0),
            line("Submit", 40.0, 46.0, 130.0, 66.0),
        ];
        assert_eq!(lines_text(&lines), "Submit form\n\nReviewer 2 comments");
        assert_eq!(lines_text(&[]), "");
        assert!((mean_score(&lines) - 0.9).abs() < 1e-6);
        assert_eq!(mean_score(&[]), 0.0);
    }

    /// PP-OCRv6 at normal priority reads each line of a screen with a box
    /// around its ink.
    #[test]
    #[cfg_attr(
        not(shodh_test_models),
        ignore = "requires SHODH_TEST_MODELS containing pp-ocrv6/"
    )]
    fn read_lines_returns_each_line_with_its_box() {
        let root = std::env::var_os("SHODH_TEST_MODELS").expect("SHODH_TEST_MODELS");
        let ocr = PpOcr::load_with(
            &model_dir(Path::new(&root)),
            OcrSettings {
                priority: OcrPriority::Normal,
                ..OcrSettings::default()
            },
        )
        .unwrap();
        let img = screen_fixture::image();
        let lines = ocr.read_lines(&img).unwrap();
        for (text, top, bottom) in screen_fixture::LINES {
            let found = lines
                .iter()
                .find(|l| l.text.contains(text))
                .unwrap_or_else(|| panic!("{text:?} not read: {lines:?}"));
            let ink = screen_fixture::ink(&img, top, bottom);
            assert!(
                screen_fixture::near(found.bounds, ink, 6.0),
                "{text:?}: box {:?}, ink {ink:?}",
                found.bounds
            );
            assert!(found.score >= MIN_LINE_SCORE, "{found:?}");
        }
    }

    const DET_YML: &str = "Global:\n  model_name: PP-OCRv6_small_det\nPostProcess:\n  box_thresh: 0.45\n  max_candidates: 3000\n  name: DBPostProcess\n  thresh: 0.2\n  unclip_ratio: 1.4\nPreProcess:\n  transform_ops:\n  - DecodeImage:\n      channel_first: false\n";

    #[test]
    fn detector_settings_come_from_its_inference_yml() {
        let p = det_params(DET_YML, 1600).unwrap();
        assert_eq!(
            p,
            DetParams {
                thresh: 0.2,
                box_thresh: 0.45,
                unclip_ratio: 1.4,
                max_candidates: 3000,
                band_pixels: 1600,
            }
        );
        assert!(det_params("PostProcess:\n  name: CTCLabelDecode\n", 1600).is_err());
        assert!(det_params("PostProcess:\n  name: DBPostProcess\n  thresh: x\n", 1600).is_err());
    }

    #[test]
    fn a_page_that_cannot_be_read_is_empty_and_the_others_are_kept() {
        let seen = std::cell::RefCell::new(Vec::new());
        let read = read_each_page(
            10,
            Path::new("scan.pdf"),
            &|page, pages| seen.borrow_mut().push((page, pages)),
            |index| match index + 1 {
                4 | 9 => bail!("page {} could not be rendered", index + 1),
                page => Ok(format!("text of page {page}")),
            },
        )
        .expect("no gate");
        assert_eq!(read.failed, [4, 9]);
        assert_eq!(
            read.first_error.as_deref(),
            Some("page 4 could not be rendered")
        );
        assert_eq!(read.texts.len(), 10);
        assert_eq!(read.texts[0], "text of page 1");
        assert_eq!(read.texts[3], "");
        assert_eq!(read.texts[8], "");
        assert_eq!(read.texts[9], "text of page 10");
        assert_eq!(
            seen.into_inner(),
            (1..=10).map(|p| (p, 10)).collect::<Vec<_>>()
        );
    }

    #[test]
    fn a_missing_file_means_not_installed() {
        let dir = tempfile::tempdir().unwrap();
        for f in [DET_MODEL_FILE, DET_CONFIG_FILE, REC_MODEL_FILE] {
            std::fs::write(dir.path().join(f), b"x").unwrap();
        }
        assert!(!is_installed(dir.path()));
        assert!(PpOcr::load(dir.path()).is_err());
        std::fs::write(dir.path().join(REC_CONFIG_FILE), b"x").unwrap();
        assert!(is_installed(dir.path()));
    }
}
