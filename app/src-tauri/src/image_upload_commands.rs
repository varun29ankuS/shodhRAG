//! Images added to a chat (pasted, dropped or picked) and the text OCR reads
//! from them ([`crate::screen_context::ocr::ScreenOcr`]: PP-OCRv6 in the
//! screen OCR child, else Windows OCR on Windows), in memory: the image is
//! never written to a file.

use serde::{Deserialize, Serialize};
use tauri::State;
use uuid::Uuid;

use crate::screen_context::ocr::{OcrUnavailable, ScreenOcr};

/// Result of image processing
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageProcessResult {
    pub id: String,
    pub extracted_text: String,
    pub file_path: String,
    pub confidence: f32,
    pub word_count: usize,
    pub image_data: String,
    /// No OCR could run (the scan reader is not installed and there is no
    /// system OCR), so the image was not read: not the same as an image
    /// without text.
    pub ocr_unavailable: bool,
}

/// What OCR read from an image.
#[derive(Debug, Clone, PartialEq, Default)]
struct ImageText {
    /// The text in reading order.
    text: String,
    /// The mean confidence of its lines.
    confidence: f32,
    ocr_unavailable: bool,
}

/// The text of the image in `bytes` (any format `image` decodes) read by
/// `ocr`. Blocks while it reads. An image that cannot be decoded or read is
/// logged and reads as without text; one no OCR could read says so.
fn read_image_text(bytes: &[u8], ocr: &ScreenOcr) -> ImageText {
    let img = match image::load_from_memory(bytes) {
        Ok(img) => img.to_rgba8(),
        Err(e) => {
            tracing::warn!("The image could not be decoded for OCR: {}", e);
            return ImageText::default();
        }
    };
    match ocr.lines(&img) {
        Ok(lines) => ImageText {
            text: shodh_rag::processing::ocr::lines_text(&lines),
            confidence: shodh_rag::processing::ocr::mean_score(&lines),
            ocr_unavailable: false,
        },
        Err(OcrUnavailable::NoModels) => ImageText {
            ocr_unavailable: true,
            ..ImageText::default()
        },
        Err(e @ OcrUnavailable::Failed(_)) => {
            tracing::warn!("OCR failed, returning empty text: {}", e);
            ImageText::default()
        }
    }
}

/// [`read_image_text`] on a blocking thread.
async fn run_ocr(bytes: Vec<u8>, ocr: ScreenOcr) -> ImageText {
    match tokio::task::spawn_blocking(move || read_image_text(&bytes, &ocr)).await {
        Ok(text) => text,
        Err(e) => {
            tracing::warn!("The OCR task failed: {}", e);
            ImageText::default()
        }
    }
}

/// The result of an image with `id`, read as `read`.
fn image_result(
    id: String,
    read: ImageText,
    file_path: String,
    image_data: String,
) -> ImageProcessResult {
    let word_count = read.text.split_whitespace().count();
    ImageProcessResult {
        id,
        extracted_text: read.text,
        file_path,
        confidence: read.confidence,
        word_count,
        image_data,
        ocr_unavailable: read.ocr_unavailable,
    }
}

// ─── Commands ───────────────────────────────────────────────────────────────

/// Encode raw RGBA pixels as a `data:image/png;base64,...` URI.
fn rgba_to_png_data_uri(rgba: Vec<u8>, width: u32, height: u32) -> Result<String, String> {
    use base64::Engine as _;

    let image = image::RgbaImage::from_raw(width, height, rgba)
        .ok_or_else(|| format!("Clipboard image data does not match {width}x{height}"))?;
    let mut png = std::io::Cursor::new(Vec::new());
    image
        .write_to(&mut png, image::ImageFormat::Png)
        .map_err(|e| format!("Failed to encode clipboard image: {e}"))?;
    Ok(format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(png.into_inner())
    ))
}

/// The image on the system clipboard as a PNG data URI, or `None` when there
/// is no image to process. Used when a paste into the Ask composer carries
/// neither text nor an image file the webview exposes. Copies from Excel,
/// Word or a browser put a bitmap next to their text, so a clipboard that
/// also holds text is treated as a text paste (the composer applies the
/// same rule) and left to the input.
#[tauri::command]
pub async fn read_clipboard_image(app: tauri::AppHandle) -> Result<Option<String>, String> {
    use tauri_plugin_clipboard_manager::ClipboardExt;

    if app
        .clipboard()
        .read_text()
        .is_ok_and(|text| !text.trim().is_empty())
    {
        return Ok(None);
    }

    let (rgba, width, height) = match app.clipboard().read_image() {
        Ok(image) => (image.rgba().to_vec(), image.width(), image.height()),
        Err(e) => {
            // Also the normal result for a text paste: nothing to process.
            tracing::debug!("No image on the clipboard: {}", e);
            return Ok(None);
        }
    };
    if width == 0 || height == 0 {
        return Ok(None);
    }
    tokio::task::spawn_blocking(move || rgba_to_png_data_uri(rgba, width, height))
        .await
        .map_err(|e| format!("Clipboard image task failed: {e}"))?
        .map(Some)
}

/// [`process_image_from_base64`] with `ocr`.
async fn process_base64(image_data: String, ocr: ScreenOcr) -> Result<ImageProcessResult, String> {
    let image_id = Uuid::new_v4().to_string();

    // Strip data URI prefix
    let raw_b64 = if let Some(idx) = image_data.find(',') {
        &image_data[idx + 1..]
    } else {
        &image_data
    };

    let bytes = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, raw_b64)
        .map_err(|e| format!("Invalid base64: {}", e))?;

    let read = run_ocr(bytes, ocr).await;
    let image_data = if image_data.starts_with("data:image/") {
        image_data
    } else {
        format!("data:image/png;base64,{}", image_data)
    };
    Ok(image_result(image_id, read, String::new(), image_data))
}

/// Process an image from base64 data (paste/screenshot)
#[tauri::command]
pub async fn process_image_from_base64(
    image_data: String,
    ocr: State<'_, ScreenOcr>,
) -> Result<ImageProcessResult, String> {
    process_base64(image_data, ocr.inner().clone()).await
}

/// Process an image from file path (drag-drop)
#[tauri::command]
pub async fn process_image_from_file(
    file_path: String,
    ocr: State<'_, ScreenOcr>,
) -> Result<ImageProcessResult, String> {
    let image_id = Uuid::new_v4().to_string();

    let bytes = std::fs::read(&file_path).map_err(|e| format!("Failed to read file: {}", e))?;

    // Generate base64 data URI for display
    let b64 = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &bytes);
    let read = run_ocr(bytes, ocr.inner().clone()).await;
    let ext = std::path::Path::new(&file_path)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("png")
        .to_lowercase();
    let mime = match ext.as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        _ => "image/png",
    };

    let image_data = format!("data:{};base64,{}", mime, b64);
    Ok(image_result(image_id, read, file_path, image_data))
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine as _;
    use std::sync::Arc;

    #[test]
    fn clipboard_pixels_become_a_png_data_uri() {
        let rgba = vec![255u8, 0, 0, 255, 0, 255, 0, 255];
        let uri = rgba_to_png_data_uri(rgba, 2, 1).unwrap();
        let b64 = uri.strip_prefix("data:image/png;base64,").unwrap();
        let png = base64::engine::general_purpose::STANDARD
            .decode(b64)
            .unwrap();
        let decoded = image::load_from_memory(&png).unwrap().to_rgba8();
        assert_eq!(decoded.dimensions(), (2, 1));
        assert_eq!(decoded.get_pixel(1, 0).0, [0, 255, 0, 255]);
    }

    #[test]
    fn mismatched_dimensions_are_an_error() {
        assert!(rgba_to_png_data_uri(vec![0; 4], 2, 2).is_err());
    }

    /// A Mac without the scan reader (no PP-OCRv6, no system OCR) says the
    /// image was not read, never that it has no text.
    #[tokio::test]
    async fn paste_ocr_reports_unavailable_instead_of_empty_text() {
        let uri = rgba_to_png_data_uri(vec![255; 16 * 8 * 4], 16, 8).unwrap();
        let ocr = ScreenOcr::without_system_ocr(None, Arc::new(|| None));
        let result = process_base64(uri.clone(), ocr).await.unwrap();
        assert!(result.ocr_unavailable);
        assert_eq!(result.extracted_text, "");
        assert_eq!(result.word_count, 0);
        assert_eq!(result.confidence, 0.0);
        assert_eq!(result.image_data, uri);
        let json = serde_json::to_value(&result).unwrap();
        assert_eq!(json["ocrUnavailable"], true);
    }

    /// An image that cannot be decoded reads as without text; OCR could
    /// have run, so it is not reported as unavailable.
    #[test]
    fn an_undecodable_image_reads_as_without_text() {
        let ocr = ScreenOcr::without_system_ocr(None, Arc::new(|| None));
        assert_eq!(read_image_text(b"not an image", &ocr), ImageText::default());
    }

    /// Pasted images are read in memory: this module never writes a file.
    #[test]
    fn no_image_is_written_to_disk() {
        let source = include_str!("image_upload_commands.rs");
        let code = source.split("#[cfg(test)]").next().unwrap();
        for written in ["std::fs::write", "temp_dir", ".save(", "save_with_format"] {
            assert!(
                !code.contains(written),
                "{written} in image_upload_commands.rs"
            );
        }
    }
}
