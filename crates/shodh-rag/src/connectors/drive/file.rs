//! Which files of Drive the Library can read, and as what.

use std::path::Path;

use super::api::Item;
use crate::indexing::{is_supported_file_type, secret_file_reason};
use crate::processing::limits;

const DOCX: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";
const XLSX: &str = "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet";
const PPTX: &str = "application/vnd.openxmlformats-officedocument.presentationml.presentation";

/// The longest name a file has while it is read, without its extension.
const NAME: usize = 80;

/// How a file is fetched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Way {
    Download,
    /// A document of Google's own, which is no file until it is exported.
    Export(&'static str),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub way: Way,
    /// Lowercase, without the dot.
    pub extension: String,
}

/// The type of a file whose name does not tell.
fn extension_of(mime: &str) -> Option<&'static str> {
    Some(match mime {
        "application/pdf" => "pdf",
        DOCX => "docx",
        XLSX => "xlsx",
        PPTX => "pptx",
        "application/msword" => "doc",
        "application/vnd.ms-excel" => "xls",
        "application/vnd.ms-powerpoint" => "ppt",
        "application/vnd.oasis.opendocument.text" => "odt",
        "application/vnd.oasis.opendocument.spreadsheet" => "ods",
        "application/vnd.oasis.opendocument.presentation" => "odp",
        "application/rtf" | "text/rtf" => "rtf",
        "application/epub+zip" => "epub",
        "application/json" => "json",
        "message/rfc822" => "eml",
        "text/plain" => "txt",
        "text/markdown" => "md",
        "text/html" => "html",
        "text/csv" => "csv",
        "text/tab-separated-values" => "tsv",
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/webp" => "webp",
        "image/tiff" => "tiff",
        "image/bmp" => "bmp",
        "image/gif" => "gif",
        _ => return None,
    })
}

fn named_extension(name: &str) -> Option<String> {
    let extension = Path::new(name).extension()?.to_str()?.to_ascii_lowercase();
    is_supported_file_type(&extension).then_some(extension)
}

/// How to fetch a file called `name` of the type `mime`, or why Shodh does not read it.
pub fn way(name: &str, mime: &str) -> Result<Plan, String> {
    let export = |mime, extension: &str| {
        Ok(Plan {
            way: Way::Export(mime),
            extension: extension.to_string(),
        })
    };
    match mime {
        // Word, Excel and PowerPoint hold all of it: every tab, sheet and slide.
        "application/vnd.google-apps.document" => export(DOCX, "docx"),
        "application/vnd.google-apps.spreadsheet" => export(XLSX, "xlsx"),
        "application/vnd.google-apps.presentation" => export(PPTX, "pptx"),
        mime if mime.starts_with("application/vnd.google-apps.") => {
            Err("Google has no text of this to give".to_string())
        }
        mime => named_extension(name)
            .or_else(|| extension_of(mime).map(str::to_string))
            .map(|extension| Plan {
                way: Way::Download,
                extension,
            })
            .ok_or_else(|| "Shodh does not read this type of file".to_string()),
    }
}

/// How to fetch `item`, or why it is left out.
pub fn plan(item: &Item) -> Result<Plan, String> {
    if let Some(reason) = secret_file_reason(Path::new(&item.name)) {
        return Err(format!("Kept back: {reason}"));
    }
    let plan = way(&item.name, &item.mime_type)?;
    if !item.may_download() {
        return Err("Its owner does not allow downloads".to_string());
    }
    if plan.way == Way::Download {
        let size = item.size();
        if size == Some(0) {
            return Err("The file is empty".to_string());
        }
        limits::check_file_size(&plan.extension, size.unwrap_or_default())
            .map_err(|e| e.to_string())?;
    }
    Ok(plan)
}

/// What the document is called: its name in Drive, without the type of file.
pub fn title(name: &str) -> &str {
    match named_extension(name) {
        Some(extension) => name[..name.len() - extension.len()].trim_end_matches('.'),
        None => name,
    }
}

/// Whether `name` is a device on Windows, whatever follows its dot.
fn is_device(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    let port = || {
        let number = name
            .strip_prefix("com")
            .or_else(|| name.strip_prefix("lpt"))?;
        let mut number = number.chars();
        Some(number.next()?.is_numeric() && number.next().is_none())
    };
    matches!(name.as_str(), "con" | "prn" | "aux" | "nul") || port() == Some(true)
}

/// A name the copy can have on any system, from what someone called the file in Drive.
pub fn safe_name(name: &str, extension: &str) -> String {
    let kept: String = title(name)
        .chars()
        .map(|c| match c {
            c if c.is_alphanumeric() => c,
            ' ' | '-' | '_' | ',' | '(' | ')' => c,
            _ => '_',
        })
        .take(NAME)
        .collect();
    let kept = kept.trim();
    match kept {
        "" => format!("document.{extension}"),
        kept if is_device(kept) => format!("{kept}_.{extension}"),
        kept => format!("{kept}.{extension}"),
    }
}
