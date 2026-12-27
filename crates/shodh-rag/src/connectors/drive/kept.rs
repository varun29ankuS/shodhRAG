//! What the last look at Drive found: enough to see what changed, to go on where a sync
//! stopped, and to say what is missing. Which documents are this connector's is not kept
//! here but read from the index, where it cannot be out of step.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::Path;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::api::Choice;

/// How a file stands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "is")]
pub enum FileState {
    /// In the Library.
    Read,
    /// Not one Shodh reads.
    Skipped { reason: String },
    /// It could not be read as it is now.
    Failed { reason: String },
    /// To be read: the sync has not come to it, or was stopped before.
    Waiting,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeptFile {
    pub name: String,
    pub mime: String,
    /// `Item::stamp` of what was read or failed.
    pub stamp: String,
    /// The page that opens it, checked to be Google's.
    pub link: String,
    pub parents: Vec<String>,
    pub state: FileState,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Kept {
    /// What `files` is a complete list of; none before the first.
    pub choice: Option<Choice>,
    /// When it was listed whole.
    pub listed: Option<DateTime<Utc>>,
    /// When the Library was last found in line with it.
    pub updated: Option<DateTime<Utc>>,
    /// Where the next look at each log of changes begins: the person's own under an empty
    /// name, and each shared drive's.
    pub tokens: BTreeMap<String, String>,
    pub files: BTreeMap<String, KeptFile>,
    pub folders: BTreeSet<String>,
    /// Chosen places that are not in Drive any more.
    pub gone: Vec<String>,
}

/// How many of each there are, for the person to see.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Counts {
    pub files: usize,
    pub read: usize,
    pub skipped: usize,
    pub failed: usize,
    pub waiting: usize,
}

impl Kept {
    /// What `path` holds. A file that cannot be read is a first look: everything is listed
    /// again before anything is taken out.
    pub fn load(path: &Path) -> Self {
        let Ok(text) = std::fs::read(path) else {
            return Self::default();
        };
        serde_json::from_slice(&text).unwrap_or_else(|error| {
            tracing::warn!(target: "shodh::drive", %error, "what was kept of Drive could not be read; looking again");
            Self::default()
        })
    }

    /// Replaces the file whole, so a crash leaves the old one or the new one.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        let new = path.with_extension("new");
        std::fs::write(&new, serde_json::to_vec(self)?)?;
        std::fs::rename(&new, path)
    }

    pub fn counts(&self) -> Counts {
        let mut counts = Counts::default();
        for file in self.files.values() {
            counts.files += 1;
            *match file.state {
                FileState::Read => &mut counts.read,
                FileState::Skipped { .. } => &mut counts.skipped,
                FileState::Failed { .. } => &mut counts.failed,
                FileState::Waiting => &mut counts.waiting,
            } += 1;
        }
        counts
    }
}
