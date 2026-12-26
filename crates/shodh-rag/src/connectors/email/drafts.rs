//! The drafts Shodh keeps, in one file in its data folder. Only drafts written here are in
//! it, never a message of the mailbox. A draft goes when it is sent or the person deletes it.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use shodh_mail::address::Person;

/// The most drafts kept.
pub const MAX_DRAFTS: usize = 100;

/// A Library file a draft attaches. Its content is read when the message is built, and must
/// still be what it was when the person named it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftFile {
    pub name: String,
    pub path: PathBuf,
    pub sha256: String,
    pub size: u64,
}

/// One draft.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Draft {
    pub id: String,
    /// Goes up with every change: what was approved is this revision and no other.
    pub revision: u64,
    pub updated_at: DateTime<Utc>,
    #[serde(default)]
    pub to: Vec<Person>,
    #[serde(default)]
    pub cc: Vec<Person>,
    #[serde(default)]
    pub bcc: Vec<Person>,
    #[serde(default)]
    pub subject: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub in_reply_to: Option<String>,
    #[serde(default)]
    pub references: Vec<String>,
    /// Who wrote the message it answers.
    #[serde(default)]
    pub answers: Option<Person>,
    /// Addresses the person typed themselves or that were in the message it answers; the
    /// prompt marks every other recipient as new.
    #[serde(default)]
    pub known: Vec<String>,
    #[serde(default)]
    pub files: Vec<DraftFile>,
    /// It was handed to the server and no answer was seen (the connection broke, the app
    /// closed), so it may have arrived. Written before the first byte goes out.
    #[serde(default)]
    pub maybe_sent: bool,
}

impl Draft {
    /// An empty draft with an id of its own.
    pub fn new() -> Self {
        let id = uuid::Uuid::new_v4().simple().to_string();
        Self {
            id: format!("draft-{}", &id[..12]),
            revision: 0,
            updated_at: Utc::now(),
            to: Vec::new(),
            cc: Vec::new(),
            bcc: Vec::new(),
            subject: String::new(),
            text: String::new(),
            in_reply_to: None,
            references: Vec::new(),
            answers: None,
            known: Vec::new(),
            files: Vec::new(),
            maybe_sent: false,
        }
    }
}

impl Default for Draft {
    fn default() -> Self {
        Self::new()
    }
}

/// Why a draft could not be used.
#[derive(Debug, thiserror::Error)]
pub enum DraftError {
    #[error("There is no such draft. It may have been sent or deleted.")]
    Gone,
    #[error("The draft changed after it was shown, so it was not used.")]
    Changed,
    #[error("The draft is being sent.")]
    Sending,
    #[error("100 drafts are kept already. Delete some under Connectors first.")]
    Full,
    #[error("The drafts could not be read or saved ({0}).")]
    Io(#[from] io::Error),
}

#[derive(Default)]
struct State {
    drafts: Option<Vec<Draft>>,
    /// Drafts handed to the server now.
    sending: Vec<Sending>,
}

/// A draft on its way.
#[derive(Clone)]
struct Sending {
    id: String,
    /// What [`Draft::maybe_sent`] was before this attempt.
    maybe_before: bool,
}

/// Replaces a file as a whole.
pub type WriteFile = fn(&Path, &[u8]) -> io::Result<()>;

/// The drafts file. Read on first use.
pub struct DraftStore {
    path: PathBuf,
    write: WriteFile,
    state: Mutex<State>,
}

impl DraftStore {
    pub fn new(path: PathBuf, write: WriteFile) -> Self {
        Self {
            path,
            write,
            state: Mutex::new(State::default()),
        }
    }

    /// Runs `change` on the drafts and saves them when it says they changed; a failed save
    /// leaves them as they were.
    fn with<T>(
        &self,
        change: impl FnOnce(&mut Vec<Draft>, &mut Vec<Sending>) -> Result<(T, bool), DraftError>,
    ) -> Result<T, DraftError> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let current = match state.drafts.take() {
            Some(drafts) => drafts,
            None => match std::fs::read(&self.path) {
                // A damaged file is an error, not an empty list: writing would destroy it.
                Ok(bytes) => serde_json::from_slice(&bytes)
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?,
                Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
                Err(e) => return Err(e.into()),
            },
        };
        let mut next = current.clone();
        let mut sending = state.sending.clone();
        let result = change(&mut next, &mut sending).and_then(|(value, changed)| {
            if changed {
                let bytes = serde_json::to_vec_pretty(&next).map_err(io::Error::from)?;
                (self.write)(&self.path, &bytes)?;
            }
            Ok(value)
        });
        if result.is_ok() {
            state.drafts = Some(next);
            state.sending = sending;
        } else {
            state.drafts = Some(current);
        }
        result
    }

    /// Every draft, the last changed first.
    pub fn list(&self) -> Result<Vec<Draft>, DraftError> {
        let mut drafts = self.with(|drafts, _| Ok((drafts.clone(), false)))?;
        drafts.sort_by_key(|d| std::cmp::Reverse(d.updated_at));
        Ok(drafts)
    }

    pub fn get(&self, id: &str) -> Result<Draft, DraftError> {
        self.with(|drafts, _| {
            let found = drafts.iter().find(|d| d.id == id).cloned();
            Ok((found.ok_or(DraftError::Gone)?, false))
        })
    }

    /// Saves `draft` as a new revision: a new one, or in place of the revision it was made from.
    pub fn save(&self, mut draft: Draft) -> Result<Draft, DraftError> {
        self.with(|drafts, sending| {
            if sending.iter().any(|s| s.id == draft.id) {
                return Err(DraftError::Sending);
            }
            let place = drafts.iter().position(|d| d.id == draft.id);
            match place {
                Some(i) if drafts[i].revision != draft.revision => return Err(DraftError::Changed),
                None if draft.revision != 0 => return Err(DraftError::Gone),
                None if drafts.len() >= MAX_DRAFTS => return Err(DraftError::Full),
                _ => {}
            }
            draft.revision += 1;
            draft.updated_at = Utc::now();
            match place {
                Some(i) => drafts[i] = draft.clone(),
                None => drafts.push(draft.clone()),
            }
            Ok((draft, true))
        })
    }

    /// The person deletes a draft.
    pub fn delete(&self, id: &str) -> Result<(), DraftError> {
        self.with(|drafts, sending| {
            if sending.iter().any(|s| s.id == id) {
                return Err(DraftError::Sending);
            }
            let before = drafts.len();
            drafts.retain(|d| d.id != id);
            if drafts.len() == before {
                return Err(DraftError::Gone);
            }
            Ok(((), true))
        })
    }

    /// Takes exactly this revision for the server; nothing else can send, change or delete it
    /// until [`DraftStore::sent`] or [`DraftStore::not_sent`]. With `goes_out` it is a message
    /// to others, and the file says that it may have been sent from now on: whatever happens
    /// to the app, the person is not asked to send it again as if nothing had happened. When
    /// that cannot be written, this fails and nothing may be sent.
    pub fn begin_send(&self, id: &str, revision: u64, goes_out: bool) -> Result<(), DraftError> {
        self.with(|drafts, sending| {
            let draft = drafts
                .iter_mut()
                .find(|d| d.id == id)
                .ok_or(DraftError::Gone)?;
            if sending.iter().any(|s| s.id == id) {
                return Err(DraftError::Sending);
            }
            if draft.revision != revision {
                return Err(DraftError::Changed);
            }
            sending.push(Sending {
                id: id.to_string(),
                maybe_before: draft.maybe_sent,
            });
            let write = goes_out && !draft.maybe_sent;
            draft.maybe_sent |= goes_out;
            Ok(((), write))
        })
    }

    /// It was sent: the draft goes. When it cannot be removed it stays, and still says that
    /// it may have been sent.
    pub fn sent(&self, id: &str) -> Result<(), DraftError> {
        let removed = self.with(|drafts, sending| {
            sending.retain(|s| s.id != id);
            drafts.retain(|d| d.id != id);
            Ok(((), true))
        });
        if removed.is_err() {
            self.end_send(id);
        }
        removed
    }

    /// It was not sent, or (`maybe`) nobody knows. The draft stays; when it certainly was not
    /// sent, it says what it said before: an earlier attempt may still have arrived.
    pub fn not_sent(&self, id: &str, maybe: bool) -> Result<(), DraftError> {
        let Some(attempt) = self.end_send(id).filter(|_| !maybe) else {
            return Ok(());
        };
        self.with(|drafts, _| {
            let draft = drafts.iter_mut().find(|d| d.id == id);
            let Some(draft) = draft.filter(|d| d.maybe_sent != attempt.maybe_before) else {
                return Ok(((), false));
            };
            draft.maybe_sent = attempt.maybe_before;
            Ok(((), true))
        })
    }

    fn end_send(&self, id: &str) -> Option<Sending> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let at = state.sending.iter().position(|s| s.id == id)?;
        Some(state.sending.swap_remove(at))
    }

    /// Forgets every draft (the mailbox is being disconnected and the person asked for it).
    /// Refused while one is being sent: whether it arrived could not be said any more.
    pub fn clear(&self) -> Result<(), DraftError> {
        self.with(|drafts, sending| {
            if !sending.is_empty() {
                return Err(DraftError::Sending);
            }
            let any = !drafts.is_empty();
            drafts.clear();
            Ok(((), any))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, bytes: &[u8]) -> io::Result<()> {
        std::fs::write(path, bytes)
    }

    fn store(dir: &Path) -> DraftStore {
        DraftStore::new(dir.join("email_drafts.json"), write)
    }

    #[test]
    fn a_draft_is_kept_across_restarts_and_goes_when_sent() {
        let dir = tempfile::tempdir().unwrap();
        let first = store(dir.path());
        assert!(first.list().unwrap().is_empty());
        let saved = first
            .save(Draft {
                text: "नमस्ते".into(),
                ..Draft::new()
            })
            .unwrap();
        assert_eq!(saved.revision, 1);
        let again = store(dir.path());
        assert_eq!(again.get(&saved.id).unwrap(), saved);
        again.begin_send(&saved.id, 1, true).unwrap();
        again.sent(&saved.id).unwrap();
        assert!(matches!(again.get(&saved.id), Err(DraftError::Gone)));
        assert!(store(dir.path()).list().unwrap().is_empty());
    }

    #[test]
    fn only_the_approved_revision_is_sent_and_only_once() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let one = store.save(Draft::new()).unwrap();
        let two = store
            .save(Draft {
                text: "changed".into(),
                ..one.clone()
            })
            .unwrap();
        assert!(matches!(store.save(one.clone()), Err(DraftError::Changed)));
        assert!(matches!(
            store.begin_send(&one.id, one.revision, true),
            Err(DraftError::Changed)
        ));
        store.begin_send(&two.id, two.revision, true).unwrap();
        for refused in [
            store.begin_send(&two.id, two.revision, true).unwrap_err(),
            store.delete(&two.id).unwrap_err(),
            store.save(two.clone()).unwrap_err(),
            store.clear().unwrap_err(),
        ] {
            assert!(matches!(refused, DraftError::Sending));
        }
        store.not_sent(&two.id, true).unwrap();
        assert!(store.get(&two.id).unwrap().maybe_sent);
        store.begin_send(&two.id, two.revision, true).unwrap();
        store.sent(&two.id).unwrap();
        assert!(matches!(
            store.begin_send(&two.id, two.revision, true),
            Err(DraftError::Gone)
        ));
    }

    #[test]
    fn the_file_says_it_may_have_been_sent_before_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let on_disk = |id: &str| store(dir.path()).get(id).unwrap().maybe_sent;
        let first = store(dir.path());
        let draft = first.save(Draft::new()).unwrap();
        // The app ends here: the next start reads the file.
        first.begin_send(&draft.id, 1, true).unwrap();
        assert!(on_disk(&draft.id));
        // Certainly refused: as before.
        first.not_sent(&draft.id, false).unwrap();
        assert!(!on_disk(&draft.id));
        // One attempt nobody knows about, then one certainly refused: the first still may
        // have arrived.
        first.begin_send(&draft.id, 1, true).unwrap();
        first.not_sent(&draft.id, true).unwrap();
        first.begin_send(&draft.id, 1, true).unwrap();
        first.not_sent(&draft.id, false).unwrap();
        assert!(on_disk(&draft.id));
        // Into the mailbox's own Drafts folder: nothing went out.
        let own = first.save(Draft::new()).unwrap();
        first.begin_send(&own.id, 1, false).unwrap();
        assert!(!on_disk(&own.id));
        first.not_sent(&own.id, false).unwrap();
        assert!(!on_disk(&own.id));
    }

    thread_local! {
        static DISK_FULL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    #[test]
    fn without_the_mark_on_disk_nothing_is_begun_and_a_draft_that_stays_keeps_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("email_drafts.json");
        let store = DraftStore::new(path, |path, bytes| {
            if DISK_FULL.get() {
                return Err(io::Error::other("disk full"));
            }
            std::fs::write(path, bytes)
        });
        let draft = store.save(Draft::new()).unwrap();
        DISK_FULL.set(true);
        assert!(matches!(
            store.begin_send(&draft.id, 1, true),
            Err(DraftError::Io(_))
        ));
        DISK_FULL.set(false);
        assert!(!store.get(&draft.id).unwrap().maybe_sent);
        // Not taken by the attempt that failed.
        store.begin_send(&draft.id, 1, true).unwrap();
        DISK_FULL.set(true);
        assert!(store.sent(&draft.id).is_err());
        DISK_FULL.set(false);
        assert!(store.get(&draft.id).unwrap().maybe_sent);
        store.delete(&draft.id).unwrap();
    }

    #[test]
    fn a_damaged_file_is_not_overwritten_and_a_failed_save_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("email_drafts.json");
        std::fs::write(&path, "[{broken").unwrap();
        assert!(matches!(
            store(dir.path()).save(Draft::new()),
            Err(DraftError::Io(_))
        ));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "[{broken");

        let full = DraftStore::new(dir.path().join("other.json"), |_, _| {
            Err(io::Error::other("disk full"))
        });
        assert!(full.save(Draft::new()).is_err());
        assert!(full.list().unwrap().is_empty());
    }

    #[test]
    fn there_is_a_limit() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        for _ in 0..MAX_DRAFTS {
            store.save(Draft::new()).unwrap();
        }
        assert!(matches!(store.save(Draft::new()), Err(DraftError::Full)));
        store.clear().unwrap();
        store.save(Draft::new()).unwrap();
    }
}
