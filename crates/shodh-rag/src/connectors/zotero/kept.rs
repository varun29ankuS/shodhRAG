//! What the last look at Zotero found: enough to see what changed, to say what is missing,
//! and to give the citation graph Zotero's own data. Which documents are this connector's
//! is not kept here but read from the index, where it cannot be out of step.

use std::collections::{BTreeMap, HashMap};
use std::io;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::api::{Key, Library};
use super::paper::{Paper, Part};
use crate::folder_sync::FileStamp;
use crate::research::citations::identity::KnownPaper;
use crate::research::citations::reference::AuthorName;

/// How a PDF of a paper stands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "is")]
pub enum FileState {
    /// Read where it is, by this connector.
    Read,
    /// The Library has it already, from a folder or for another paper.
    InLibrary {
        source: String,
    },
    /// Zotero has the entry and not the file.
    NotDownloaded,
    /// A linked file that is not where it was.
    Moved,
    Failed {
        reason: String,
    },
    /// To be read: the sync has not come to it, or was stopped before.
    Waiting,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeptFile {
    pub key: Key,
    pub name: String,
    pub linked: bool,
    pub path: Option<PathBuf>,
    /// The file as it was when it was read or failed.
    pub stamp: Option<FileStamp>,
    pub state: FileState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeptPaper {
    /// [`Paper::fingerprint`] of the record the Library holds; empty until it does.
    pub fingerprint: String,
    pub title: String,
    pub authors: Vec<AuthorName>,
    pub year: Option<i32>,
    pub doi: Option<String>,
    pub arxiv: Option<String>,
    pub citation_key: Option<String>,
    pub citable: bool,
    /// It has a record in the Library: more is known of it than its file.
    pub record: bool,
    pub files: Vec<KeptFile>,
}

impl KeptPaper {
    pub(super) fn new(paper: &Paper) -> Self {
        let words = !paper.notes.is_empty() || !paper.highlights.is_empty();
        Self {
            fingerprint: paper.fingerprint(),
            record: paper.citable || words || !paper.tags.is_empty(),
            title: paper.title.clone(),
            authors: paper.authors.clone(),
            year: paper.year,
            doi: paper.doi.clone(),
            arxiv: paper.arxiv.clone(),
            citation_key: paper.citation_key.clone(),
            citable: paper.citable,
            files: Vec::new(),
        }
    }

    /// Whether a PDF indexed as `self` would be indexed the same as `other`.
    pub(super) fn cited_like(&self, other: &Self) -> bool {
        self.title == other.title
            && self.authors == other.authors
            && self.year == other.year
            && self.doi == other.doi
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeptLibrary {
    /// The part of the library this is.
    pub part: Part,
    /// The version Zotero gave when all of it was in the Library.
    pub version: Option<u64>,
    pub papers: BTreeMap<Key, KeptPaper>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Kept {
    /// Which Zotero this came from, when it says.
    pub server: Option<String>,
    /// When everything here was last found in line with Zotero.
    pub updated: Option<DateTime<Utc>>,
    pub libraries: BTreeMap<Library, KeptLibrary>,
}

/// How many of each there are, for the person to see.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Counts {
    pub papers: usize,
    /// PDFs this connector reads.
    pub read: usize,
    pub in_library: usize,
    pub not_downloaded: usize,
    pub moved: usize,
    pub failed: usize,
    pub waiting: usize,
}

impl Kept {
    /// What `file` holds. A file that cannot be read is a first look: everything is
    /// compared again, and nothing is taken out for being unknown.
    pub fn load(file: &Path) -> Self {
        let Ok(text) = std::fs::read(file) else {
            return Self::default();
        };
        serde_json::from_slice(&text).unwrap_or_else(|error| {
            tracing::warn!(target: "shodh::zotero", %error, "what was kept of Zotero could not be read; looking again");
            Self::default()
        })
    }

    /// Replaces the file whole, so a crash leaves the old one or the new one.
    pub fn save(&self, file: &Path) -> io::Result<()> {
        if let Some(folder) = file.parent() {
            std::fs::create_dir_all(folder)?;
        }
        let new = file.with_extension("new");
        std::fs::write(&new, serde_json::to_vec(self)?)?;
        std::fs::rename(&new, file)
    }

    pub fn papers(&self) -> impl Iterator<Item = (Library, &Key, &KeptPaper)> {
        self.libraries
            .iter()
            .flat_map(|(library, kept)| kept.papers.iter().map(|(key, p)| (*library, key, p)))
    }

    pub fn counts(&self) -> Counts {
        let mut counts = Counts::default();
        for (_, _, paper) in self.papers() {
            counts.papers += 1;
            for file in &paper.files {
                *match file.state {
                    FileState::Read => &mut counts.read,
                    FileState::InLibrary { .. } => &mut counts.in_library,
                    FileState::NotDownloaded => &mut counts.not_downloaded,
                    FileState::Moved => &mut counts.moved,
                    FileState::Failed { .. } => &mut counts.failed,
                    FileState::Waiting => &mut counts.waiting,
                } += 1;
            }
        }
        counts
    }

    /// What Zotero knows about the PDFs in the Library, by their identity in the index:
    /// the first PDF of each paper, whoever indexed it.
    pub fn known_papers(&self) -> HashMap<String, KnownPaper> {
        self.papers()
            .filter(|(_, _, paper)| paper.citable)
            .filter_map(|(_, _, paper)| {
                let file = paper.files.first()?;
                let source = match &file.state {
                    FileState::InLibrary { source } => source.clone(),
                    _ => super::sync::source_of(file.path.as_deref()?),
                };
                let known = KnownPaper {
                    title: paper.title.clone(),
                    authors: paper.authors.clone(),
                    year: paper.year,
                    doi: paper.doi.clone(),
                    arxiv_id: paper.arxiv.clone(),
                };
                Some((source, known))
            })
            .collect()
    }
}
