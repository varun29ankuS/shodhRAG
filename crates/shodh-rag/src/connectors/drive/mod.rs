//! The Google Drive connector: the files a person chose in their Google Drive, read-only.
//! The Drive API is only ever sent GET requests, with the scope [`oauth::SCOPE`], which
//! cannot change anything.
//!
//! - [`token`]: Google's tokens, which never show themselves.
//! - [`oauth`]: signing in with the person's own browser. The only port Shodh opens for it
//!   is on this computer (127.0.0.1), for as long as the sign-in takes.
//! - [`api`]: the requests: paging, a refused token, Google's limits, downloads.
//! - [`file`]: which files the Library can read, and as what.
//! - [`kept`]: what the last look at Drive found, in one file in the app's folder.
//! - [`sync`]: bringing the Library in line with Drive. A file is downloaded, read and
//!   deleted; only what this connector put in the index is ever taken out.
//!
//! Everything in Drive is outside text (shared files are other people's words): it is
//! fenced before a model sees it ([`fenced`], `connectors::outside`).
#![cfg_attr(clippy, deny(warnings))]

pub mod api;
pub mod file;
pub mod kept;
pub mod oauth;
pub mod sync;
#[cfg(any(test, feature = "test-fixtures"))]
pub mod testing;
pub mod token;

#[cfg(test)]
mod tests;

/// The Library source (`space_id`) of everything this connector indexes.
pub const SPACE: &str = "google-drive";
/// What every document's source begins with; the file's id in Drive follows.
pub const SOURCE_PREFIX: &str = "gdrive://file/";

/// The identity of the Drive file `id` in the index.
pub fn source_of(id: &str) -> String {
    format!("{SOURCE_PREFIX}{id}")
}

/// The Drive file a source of the index names.
pub fn file_of(source: &str) -> Option<&str> {
    source
        .strip_prefix(SOURCE_PREFIX)
        .filter(|id| is_file_id(id))
}

/// Whether the document `source` came from Drive.
pub fn holds(source: &str) -> bool {
    source.starts_with(SOURCE_PREFIX)
}

/// `text` for a model, made of passages of `sources`: fenced when any of them is from Drive.
pub fn fenced<'a>(mut sources: impl Iterator<Item = &'a str>, text: String) -> String {
    if sources.any(holds) {
        super::outside::fenced("Google Drive", &text)
    } else {
        text
    }
}

/// Whether `id` can be an id of Drive's. Ids go into queries and addresses.
pub fn is_file_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 256
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// `link` when it opens a page of Google's, over https and as nobody in particular.
pub fn google_link(link: &str) -> Option<String> {
    let url = url::Url::parse(link).ok()?;
    let host = url.host_str()?;
    let google = host == "google.com" || host.ends_with(".google.com");
    let plain = url.username().is_empty() && url.password().is_none() && url.port().is_none();
    (url.scheme() == "https" && google && plain).then(|| url.to_string())
}

/// The page of the Drive file `id`, for a file Drive gave no (good) link for.
pub fn link_of(id: &str, given: Option<&str>) -> String {
    given
        .and_then(google_link)
        .unwrap_or_else(|| format!("https://drive.google.com/open?id={id}"))
}
