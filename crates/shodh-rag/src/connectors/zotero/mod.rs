//! The Zotero connector: the papers a person keeps in the Zotero app on this computer.
//! Read-only: the only requests ever made are GETs to Zotero's own local API, which
//! Zotero 7 and later offer once the person allows it. Zotero's database is never opened.
//!
//! - [`api`]: the requests, and what a closed, old or silent Zotero looks like.
//! - [`paper`]: what the API answers, as papers with their files, notes and highlights.
//! - [`record`]: a paper as text for the Library, beside its PDF.
//! - [`kept`]: what the last look at Zotero found, in one file in the app's folder.
//! - [`sync`]: bringing the Library in line with Zotero. PDFs are read where they are;
//!   nothing is copied, and only what this connector put in the index is ever taken out.
//!
//! Everything Zotero says is outside text (abstracts, notes and group libraries are other
//! people's words): the app fences it before a model sees it.

pub mod api;
pub mod kept;
pub mod paper;
pub mod record;
pub mod sync;
#[cfg(any(test, feature = "test-fixtures"))]
pub mod testing;

#[cfg(test)]
mod tests;

/// The Library source (`space_id`) of everything this connector indexes.
pub const SPACE: &str = "zotero";
/// What every record's source begins with: the address that opens the item in Zotero.
pub const LINK_PREFIX: &str = "zotero://select/";
