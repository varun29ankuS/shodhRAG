//! Text with positions from an image in memory: a pasted image, or a window's
//! pixels when its accessibility tree carries too little text.
//!
//! PP-OCRv6 reads in the screen OCR child ([`screen_ocr_worker`]), at normal
//! priority so it never waits behind indexing, with the model the indexing
//! child reads with. Without that model, Windows reads with the system OCR;
//! other platforms have no OCR, which is reported as such
//! ([`OcrUnavailable::NoModels`]) rather than as an image without text.
//! The image is never written to disk: the child gets it in its request.
//!
//! [`screen_ocr_worker`]: shodh_rag::processing::ocr::worker::screen_ocr_worker

use std::borrow::Cow;
use std::path::PathBuf;
use std::sync::Arc;

use image::RgbaImage;
use shodh_rag::processing::ocr::raster::MAX_PIXELS;
use shodh_rag::processing::ocr::worker::OcrWorker;
use shodh_rag::processing::ocr::{scale_factors, LineBox};

/// Where the PP-OCRv6 model is installed now (`None`: not installed). Read
/// at each read, so a model installed after start-up is used at once.
pub type ModelDirSource = Arc<dyn Fn() -> Option<PathBuf> + Send + Sync>;

/// Why no line could be read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OcrUnavailable {
    /// No OCR on this machine: the scan reader (PP-OCRv6) is not installed
    /// and there is no system OCR (outside Windows, or Windows without an
    /// OCR language).
    #[error("text reading is not installed")]
    NoModels,
    /// An OCR engine ran and failed.
    #[error("text reading failed: {0}")]
    Failed(String),
}

/// The OCR of screen reads and pasted images (managed state). Cheap to clone:
/// a read runs on a blocking thread with its own copy.
#[derive(Clone)]
pub struct ScreenOcr {
    /// The screen OCR child; `None` when this executable could not be found
    /// to start it.
    worker: Option<Arc<OcrWorker>>,
    model_dir: ModelDirSource,
    /// Whether the system OCR (Windows) reads when PP-OCRv6 cannot.
    system: bool,
}

impl ScreenOcr {
    pub fn new(worker: Option<Arc<OcrWorker>>, model_dir: ModelDirSource) -> Self {
        Self {
            worker,
            model_dir,
            system: cfg!(windows),
        }
    }

    /// As a platform without a system OCR reads (macOS), on any platform.
    #[cfg(test)]
    pub fn without_system_ocr(worker: Option<Arc<OcrWorker>>, model_dir: ModelDirSource) -> Self {
        Self {
            worker,
            model_dir,
            system: false,
        }
    }

    /// The lines on `img`, each with its box in `img`'s pixels. Blocks while
    /// it reads (call from a blocking thread). Transparent pixels are read
    /// as laid on white; an image over [`MAX_PIXELS`] is read scaled down.
    /// Which engine answers: [`choose`].
    pub fn lines(&self, img: &RgbaImage) -> Result<Vec<LineBox>, OcrUnavailable> {
        if img.width() == 0 || img.height() == 0 {
            return Ok(Vec::new());
        }
        let flat = on_white(img);
        let bounded = within(&flat, MAX_PIXELS);
        let ppocr = (self.model_dir)().map(|dir| self.read_ppocr(&bounded, dir));
        let lines = choose(ppocr, self.system, || system_lines(&bounded))?;
        let (sx, sy) = scale_factors(bounded.dimensions(), img.dimensions());
        Ok(lines
            .into_iter()
            .map(|mut line| {
                line.bounds = line.bounds.scaled(sx, sy);
                line
            })
            .collect())
    }

    /// The lines PP-OCRv6 (in the screen OCR child, with the model in `dir`)
    /// reads on `img`, or why it could not.
    fn read_ppocr(&self, img: &RgbaImage, dir: PathBuf) -> Result<Vec<LineBox>, String> {
        let worker = self
            .worker
            .as_ref()
            .ok_or_else(|| "the OCR process could not be started".to_string())?;
        worker.set_model_dir(Some(dir));
        let png = png(img).map_err(|e| format!("encoding the image: {e}"))?;
        worker
            .read_lines(&png)
            .map(|(_, _, lines)| lines)
            .map_err(|e| format!("{e:#}"))
    }
}

/// Which lines a read gives, from what PP-OCRv6 read (`None`: its model is
/// not installed) and, where there is one (`system`), the system OCR, which
/// is asked only when needed:
/// - PP-OCRv6's lines, when it found any or there is no system OCR;
/// - the system OCR's, when PP-OCRv6 found nothing (scripts the small
///   PP-OCRv6 model does not cover, such as Cyrillic, Devanagari or Arabic,
///   which Windows OCR reads with the user's languages) or failed;
/// - PP-OCRv6's failure, when it failed and the system OCR could not run;
/// - [`OcrUnavailable::NoModels`] only when no engine could run at all.
fn choose(
    ppocr: Option<Result<Vec<LineBox>, String>>,
    system: bool,
    system_lines: impl FnOnce() -> Result<Vec<LineBox>, OcrUnavailable>,
) -> Result<Vec<LineBox>, OcrUnavailable> {
    match ppocr {
        Some(Ok(lines)) if !lines.is_empty() || !system => Ok(lines),
        // Found nothing: the system OCR may read the script; its own failure
        // leaves PP-OCRv6's answer (no text).
        Some(Ok(none)) => match system_lines() {
            Ok(lines) => Ok(lines),
            Err(OcrUnavailable::NoModels) => Ok(none),
            Err(OcrUnavailable::Failed(e)) => {
                tracing::warn!(error = %e, "Windows OCR failed after the scan reader found no text");
                Ok(none)
            }
        },
        Some(Err(e)) if system => {
            tracing::warn!(error = %e, "the scan reader failed; reading with Windows OCR");
            match system_lines() {
                Ok(lines) => Ok(lines),
                Err(OcrUnavailable::NoModels) => Err(OcrUnavailable::Failed(e)),
                Err(OcrUnavailable::Failed(windows)) => Err(OcrUnavailable::Failed(format!(
                    "{e}; Windows OCR: {windows}"
                ))),
            }
        }
        Some(Err(e)) => Err(OcrUnavailable::Failed(e)),
        None if system => system_lines(),
        None => Err(OcrUnavailable::NoModels),
    }
}

/// `img` with its transparent pixels laid on white: a pasted image with a
/// transparent background would otherwise read as black around its text.
/// An opaque image (every screen capture) is not copied.
fn on_white(img: &RgbaImage) -> Cow<'_, RgbaImage> {
    if img.pixels().all(|px| px.0[3] == 255) {
        return Cow::Borrowed(img);
    }
    let mut out = img.clone();
    for px in out.pixels_mut() {
        let alpha = u32::from(px.0[3]);
        if alpha < 255 {
            for c in &mut px.0[..3] {
                *c = ((u32::from(*c) * alpha + 255 * (255 - alpha) + 127) / 255) as u8;
            }
            px.0[3] = 255;
        }
    }
    Cow::Owned(out)
}

/// `img` scaled down (keeping its aspect ratio) to at most `max_pixels`, as
/// the OCR reads scans; a smaller image is not copied. Done here, before the
/// image is encoded for the OCR child, so a huge paste is not sent whole.
fn within(img: &RgbaImage, max_pixels: u64) -> Cow<'_, RgbaImage> {
    let pixels = u64::from(img.width()) * u64::from(img.height());
    if pixels <= max_pixels {
        return Cow::Borrowed(img);
    }
    let factor = (max_pixels as f64 / pixels as f64).sqrt();
    let w = ((f64::from(img.width()) * factor) as u32).max(1);
    let h = ((f64::from(img.height()) * factor) as u32).max(1);
    Cow::Owned(image::imageops::resize(
        img,
        w,
        h,
        image::imageops::FilterType::Triangle,
    ))
}

/// `img` (opaque) as an RGB PNG, compressed for speed: it only crosses to
/// the OCR child.
fn png(img: &RgbaImage) -> Result<Vec<u8>, image::ImageError> {
    use image::codecs::png::{CompressionType, FilterType, PngEncoder};
    use image::ImageEncoder as _;
    let rgb: Vec<u8> = img
        .pixels()
        .flat_map(|p| [p.0[0], p.0[1], p.0[2]])
        .collect();
    let mut out = Vec::new();
    PngEncoder::new_with_quality(&mut out, CompressionType::Fast, FilterType::Sub).write_image(
        &rgb,
        img.width(),
        img.height(),
        image::ExtendedColorType::Rgb8,
    )?;
    Ok(out)
}

#[cfg(windows)]
fn system_lines(img: &RgbaImage) -> Result<Vec<LineBox>, OcrUnavailable> {
    use shodh_rag::processing::windows_ocr;
    if !windows_ocr::is_ocr_available() {
        return Err(OcrUnavailable::NoModels);
    }
    windows_ocr::ocr_lines_rgba(img.width(), img.height(), img.as_raw())
        .map_err(|e| OcrUnavailable::Failed(format!("{e:#}")))
}

#[cfg(not(windows))]
fn system_lines(_img: &RgbaImage) -> Result<Vec<LineBox>, OcrUnavailable> {
    Err(OcrUnavailable::NoModels)
}

#[cfg(test)]
mod tests {
    use super::*;
    use shodh_rag::processing::ocr::worker::WorkerCommand;

    fn no_model() -> ModelDirSource {
        Arc::new(|| None)
    }

    #[test]
    fn without_models_or_system_ocr_reading_is_unavailable() {
        let img = RgbaImage::from_pixel(8, 4, image::Rgba([255, 255, 255, 255]));
        let ocr = ScreenOcr::without_system_ocr(None, no_model());
        assert_eq!(ocr.lines(&img), Err(OcrUnavailable::NoModels));
        // An empty image has no lines; no engine is asked.
        assert_eq!(ocr.lines(&RgbaImage::new(0, 0)), Ok(Vec::new()));
    }

    /// With the model installed, a reader that fails is reported as failing,
    /// never as not installed or as an image without text.
    #[test]
    fn a_reader_that_fails_is_reported() {
        let img = RgbaImage::from_pixel(8, 4, image::Rgba([255, 255, 255, 255]));
        let installed: ModelDirSource = Arc::new(|| Some(PathBuf::from("models/pp-ocrv6")));
        let worker = Arc::new(OcrWorker::new(WorkerCommand {
            program: PathBuf::from("this-ocr-worker-does-not-exist"),
            args: Vec::new(),
            env: Vec::new(),
        }));
        let ocr = ScreenOcr::without_system_ocr(Some(worker.clone()), installed.clone());
        match ocr.lines(&img) {
            Err(OcrUnavailable::Failed(e)) => {
                assert!(e.contains("starting the OCR process"), "{e}")
            }
            other => panic!("expected a failure: {other:?}"),
        }
        // The worker reads with the model the indexing child reads with.
        assert_eq!(worker.model_dir(), Some(PathBuf::from("models/pp-ocrv6")));
        assert!(matches!(
            ScreenOcr::without_system_ocr(None, installed).lines(&img),
            Err(OcrUnavailable::Failed(_))
        ));
    }

    #[test]
    fn transparent_pixels_are_read_on_white() {
        let mut img = RgbaImage::new(3, 1);
        img.put_pixel(0, 0, image::Rgba([0, 0, 0, 0]));
        img.put_pixel(1, 0, image::Rgba([0, 0, 0, 255]));
        img.put_pixel(2, 0, image::Rgba([0, 0, 0, 128]));
        let flat = on_white(&img);
        assert_eq!(flat.get_pixel(0, 0).0, [255, 255, 255, 255]);
        assert_eq!(flat.get_pixel(1, 0).0, [0, 0, 0, 255]);
        assert_eq!(flat.get_pixel(2, 0).0, [127, 127, 127, 255]);
        // An opaque image is read as it is, not copied.
        let opaque = RgbaImage::from_pixel(4, 4, image::Rgba([9, 9, 9, 255]));
        assert!(matches!(on_white(&opaque), Cow::Borrowed(_)));
    }

    #[test]
    fn a_huge_image_is_read_scaled_down_and_a_small_one_as_it_is() {
        let big = RgbaImage::new(40, 20);
        let small = within(&big, 200);
        assert_eq!(small.dimensions(), (20, 10));
        assert_eq!(
            scale_factors(small.dimensions(), big.dimensions()),
            (2.0, 2.0)
        );
        assert!(matches!(within(&big, 800), Cow::Borrowed(_)));
    }

    fn line(text: &str) -> LineBox {
        LineBox {
            text: text.to_string(),
            score: 0.9,
            bounds: shodh_rag::processing::ocr::OcrBox {
                x: 1.0,
                y: 2.0,
                width: 3.0,
                height: 4.0,
            },
        }
    }

    /// The system OCR, when asked, answers `answer`; asking it when it must
    /// not be asked fails the test.
    fn system(
        answer: Result<Vec<LineBox>, OcrUnavailable>,
    ) -> impl FnOnce() -> Result<Vec<LineBox>, OcrUnavailable> {
        move || answer
    }

    fn not_asked() -> Result<Vec<LineBox>, OcrUnavailable> {
        panic!("the system OCR was asked")
    }

    #[test]
    fn the_scan_readers_lines_are_used_when_it_finds_text() {
        let read = vec![line("Submit form")];
        assert_eq!(
            choose(Some(Ok(read.clone())), true, not_asked),
            Ok(read.clone())
        );
        assert_eq!(choose(Some(Ok(read.clone())), false, not_asked), Ok(read));
        // Nothing found and no system OCR (a Mac): no text, not unavailable.
        assert_eq!(
            choose(Some(Ok(Vec::new())), false, not_asked),
            Ok(Vec::new())
        );
    }

    /// Scripts the small PP-OCRv6 model does not read (Cyrillic, Devanagari,
    /// Arabic) come back empty from it; Windows OCR reads them, as it did
    /// before PP-OCRv6 read pasted images.
    #[test]
    fn windows_ocr_reads_what_the_scan_reader_found_no_text_in() {
        let cyrillic = vec![line("Привет")];
        assert_eq!(
            choose(Some(Ok(Vec::new())), true, system(Ok(cyrillic.clone()))),
            Ok(cyrillic)
        );
        // Windows OCR without a language, or failing: still no text.
        assert_eq!(
            choose(
                Some(Ok(Vec::new())),
                true,
                system(Err(OcrUnavailable::NoModels))
            ),
            Ok(Vec::new())
        );
        assert_eq!(
            choose(
                Some(Ok(Vec::new())),
                true,
                system(Err(OcrUnavailable::Failed("x".into())))
            ),
            Ok(Vec::new())
        );
    }

    /// A scan reader that failed is never reported as "not installed": the
    /// system OCR reads instead, and when it cannot, the failure is kept.
    #[test]
    fn a_failed_scan_reader_is_reported_as_failed() {
        let read = vec![line("Total 42")];
        assert_eq!(
            choose(Some(Err("crashed".into())), true, system(Ok(read.clone()))),
            Ok(read)
        );
        assert_eq!(
            choose(
                Some(Err("crashed".into())),
                true,
                system(Err(OcrUnavailable::NoModels))
            ),
            Err(OcrUnavailable::Failed("crashed".into()))
        );
        assert_eq!(
            choose(
                Some(Err("crashed".into())),
                true,
                system(Err(OcrUnavailable::Failed("no bitmap".into())))
            ),
            Err(OcrUnavailable::Failed(
                "crashed; Windows OCR: no bitmap".into()
            ))
        );
        assert_eq!(
            choose(Some(Err("crashed".into())), false, not_asked),
            Err(OcrUnavailable::Failed("crashed".into()))
        );
    }

    #[test]
    fn without_the_scan_reader_the_system_ocr_reads_or_nothing_can() {
        let read = vec![line("Total 42")];
        assert_eq!(choose(None, true, system(Ok(read.clone()))), Ok(read));
        assert_eq!(
            choose(None, true, system(Err(OcrUnavailable::NoModels))),
            Err(OcrUnavailable::NoModels)
        );
        assert_eq!(
            choose(None, false, not_asked),
            Err(OcrUnavailable::NoModels)
        );
    }

    #[test]
    fn the_image_crosses_as_an_rgb_png_of_the_same_pixels() {
        let mut img = RgbaImage::from_pixel(5, 3, image::Rgba([250, 240, 230, 255]));
        img.put_pixel(4, 2, image::Rgba([1, 2, 3, 255]));
        let bytes = png(&img).unwrap();
        let back = image::load_from_memory_with_format(&bytes, image::ImageFormat::Png).unwrap();
        assert_eq!(back.color(), image::ColorType::Rgb8);
        let back = back.to_rgba8();
        assert_eq!(back.dimensions(), (5, 3));
        assert_eq!(back.get_pixel(4, 2).0, [1, 2, 3, 255]);
        assert_eq!(back.get_pixel(0, 0).0, [250, 240, 230, 255]);
    }
}
