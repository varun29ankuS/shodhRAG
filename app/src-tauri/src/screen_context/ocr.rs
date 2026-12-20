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

use std::path::PathBuf;
use std::sync::Arc;

use image::RgbaImage;
use shodh_rag::processing::ocr::worker::OcrWorker;
use shodh_rag::processing::ocr::LineBox;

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
    /// as laid on white. PP-OCRv6 reads when it is installed; else, or when
    /// it fails, Windows reads with the system OCR; else no OCR could run.
    pub fn lines(&self, img: &RgbaImage) -> Result<Vec<LineBox>, OcrUnavailable> {
        if img.width() == 0 || img.height() == 0 {
            return Ok(Vec::new());
        }
        let img = on_white(img);
        let mut failure = None;
        if let Some(dir) = (self.model_dir)() {
            match &self.worker {
                Some(worker) => {
                    worker.set_model_dir(Some(dir));
                    let read = png(&img)
                        .map_err(|e| anyhow::anyhow!("encoding the image: {e}"))
                        .and_then(|png| worker.read_lines(&png));
                    match read {
                        Ok((_, _, lines)) => return Ok(lines),
                        Err(e) => failure = Some(format!("{e:#}")),
                    }
                }
                None => failure = Some("the OCR process could not be started".to_string()),
            }
        }
        if self.system {
            if let Some(error) = &failure {
                tracing::warn!(error = %error, "the scan reader failed; reading with Windows OCR");
            }
            return system_lines(&img);
        }
        Err(failure.map_or(OcrUnavailable::NoModels, OcrUnavailable::Failed))
    }
}

/// `img` with its transparent pixels laid on white: a pasted image with a
/// transparent background would otherwise read as black around its text.
fn on_white(img: &RgbaImage) -> RgbaImage {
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
    out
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
