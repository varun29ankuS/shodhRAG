//! Bringing the Library in line with what was chosen in Drive.
//!
//! - **All or nothing to decide.** The whole choice is listed first. When anything fails
//!   (offline, a limit, a list Google says is not complete) nothing changes. Only a file
//!   missing from a complete list is taken out of the Library; one that is still there and
//!   cannot be read any more keeps what was read of it.
//! - **Asking what changed.** Between two whole lists ([`RELIST`]) Google's log of changes
//!   says whether anything in the choice did. If so, everything is listed again: moved,
//!   shared, trashed and new folders all show in a list, and none has to be guessed.
//! - **Only its own.** Documents in the space [`SPACE`] are this connector's.
//! - **Small steps.** The plan is saved before the work, and the work as it goes, so a sync
//!   that is stopped goes on where it was.
//! - **Nothing stays.** A file is in the passing folder only while it is read. What a crash
//!   leaves there goes at the next start ([`sweep`]) or sync.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use chrono::Utc;
use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;

use super::api::{Change, Choice, DriveApi, DriveError, Item, Listing};
use super::file::{self, Plan as Fetch, Way};
use super::kept::{FileState, Kept, KeptFile};
use super::{holds, link_of, source_of, SPACE};
use crate::indexing::{index_copy_in_run, IndexingRun};
use crate::processing::limits;
use crate::rag_engine::{CopyOf, RAGEngine};
use crate::types::Citation;

/// Between two saves of what was done.
const SAVE_EVERY: Duration = Duration::from_secs(15);
/// The longest a list is trusted, whatever the log says: files inside a folder someone
/// shared are not in the person's own log until they have opened them.
const RELIST: chrono::Duration = chrono::Duration::hours(6);
/// How often a waiting request looks whether the sync was stopped.
const GLANCE: Duration = Duration::from_millis(200);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[serde(rename_all = "camelCase", tag = "kind", content = "detail")]
pub enum SyncError {
    #[error("{0}")]
    Drive(DriveError),
    #[error("Another Google account is signed in.")]
    AnotherAccount,
    #[error("The search models are not installed yet.")]
    NoSearchModels,
    #[error("The sync was stopped.")]
    Stopped,
    #[error("The Library could not be updated: {0}")]
    Index(String),
}

impl From<DriveError> for SyncError {
    fn from(error: DriveError) -> Self {
        Self::Drive(error)
    }
}

/// How far a sync is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    pub done: usize,
    pub total: usize,
    /// The file being read; empty while Drive is listed.
    pub title: String,
}

/// What a sync did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    pub files: usize,
    pub removed: usize,
    /// Everything was listed again.
    pub listed: bool,
}

pub struct Sync<'a> {
    pub api: &'a DriveApi,
    pub rag: &'a RwLock<RAGEngine>,
    pub run: &'a IndexingRun<'a>,
    /// Where [`Kept`] is.
    pub file: &'a Path,
    /// Where files are while they are read. Nothing else may be in it.
    pub passing: &'a Path,
    /// The account's `permission_id`.
    pub account: &'a str,
    pub choice: &'a Choice,
    /// Try files again that failed before and have not changed.
    pub retry: bool,
    pub progress: &'a (dyn Fn(Progress) + Send + std::marker::Sync),
}

/// Delete whatever a crash left of files being read.
pub fn sweep(passing: &Path) {
    match std::fs::remove_dir_all(passing) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            tracing::warn!(target: "shodh::drive", %error, "files left from Drive could not be deleted yet");
        }
        _ => {}
    }
}

/// A folder for one file, gone with it.
struct Passing(PathBuf);

impl Passing {
    fn new(under: &Path) -> std::io::Result<Self> {
        let folder = under.join(uuid::Uuid::new_v4().simple().to_string());
        std::fs::create_dir_all(&folder)?;
        Ok(Self(folder))
    }
}

impl Drop for Passing {
    fn drop(&mut self) {
        sweep(&self.0);
    }
}

impl Sync<'_> {
    pub async fn run(&self) -> Result<Report, SyncError> {
        if !self.rag.read().await.has_search_models() {
            return Err(SyncError::NoSearchModels);
        }
        let (file, passing) = (self.file.to_path_buf(), self.passing.to_path_buf());
        let before = blocking(move || {
            sweep(&passing);
            Kept::load(&file)
        })
        .await?;
        let own = self.own().await?;
        let mut report = Report::default();
        let mut kept = match self.unless_stopped(self.look(&before)).await? {
            Look::Same(tokens) => Kept {
                tokens,
                ..before.clone()
            },
            Look::Listed(listing, tokens) => {
                report.listed = true;
                self.assemble(listing, tokens)
            }
        };
        let plan = plan(&mut kept, &before, &own, self.retry);
        // Not in line until the work is done.
        kept.updated = None;
        self.save(&kept).await?;
        let done = self.work(&mut kept, &plan, &mut report).await;
        if done.is_ok() {
            kept.updated = Some(Utc::now());
        }
        self.save(&kept).await?;
        if report.files + report.removed > 0 {
            let maintenance = self.rag.read().await.store_maintenance();
            if let Err(e) = maintenance.run().await {
                tracing::warn!(target: "shodh::drive", error = %format!("{e:#}"), "chunk store not compacted after a Drive sync");
            }
        }
        done.map(|()| report)
    }

    /// `ask`, unless the sync is stopped first: a request under way is dropped, not awaited.
    async fn unless_stopped<T, E: Into<SyncError>>(
        &self,
        ask: impl Future<Output = Result<T, E>>,
    ) -> Result<T, SyncError> {
        tokio::pin!(ask);
        loop {
            if self.run.stopped() {
                return Err(SyncError::Stopped);
            }
            tokio::select! {
                answer = &mut ask => return answer.map_err(Into::into),
                () = tokio::time::sleep(GLANCE) => {}
            }
        }
    }

    async fn save(&self, kept: &Kept) -> Result<(), SyncError> {
        let (kept, file) = (kept.clone(), self.file.to_path_buf());
        blocking(move || kept.save(&file))
            .await?
            .map_err(|e| SyncError::Index(e.to_string()))
    }

    /// The Library's documents from Drive.
    async fn own(&self) -> Result<HashSet<String>, SyncError> {
        let engine = self.rag.read().await;
        let rows = engine.document_sources().await.map_err(index_error)?;
        Ok(rows
            .into_iter()
            .filter(|row| row.space_id == SPACE)
            .map(|row| row.source)
            .collect())
    }

    /// What is in Drive now. Changes nothing.
    async fn look(&self, before: &Kept) -> Result<Look, SyncError> {
        // A chosen folder that cannot be found is gone only when the account is the one
        // that chose it.
        if self.api.user().await?.permission_id != self.account {
            return Err(SyncError::AnotherAccount);
        }
        let member = self.api.drives_of(self.choice).await?;
        let logs = || std::iter::once(String::new()).chain(member.iter().cloned());
        let fresh = before
            .listed
            .is_some_and(|at| at <= Utc::now() && Utc::now() - at < RELIST);
        let followed =
            before.choice.as_ref() == Some(self.choice) && logs().eq(before.tokens.keys().cloned());
        if fresh && followed {
            if let Some((changed, tokens)) = self.changes(before).await? {
                if !changed {
                    return Ok(Look::Same(tokens));
                }
                // These tokens are from before the list, so what changes while it is made
                // is seen the next time.
                let listing = self.api.listing(self.choice, &member).await?;
                return Ok(Look::Listed(listing, tokens));
            }
        }
        let mut tokens = BTreeMap::new();
        for log in logs() {
            let token = self.api.now(named(&log)).await?;
            tokens.insert(log, token);
        }
        let listing = self.api.listing(self.choice, &member).await?;
        Ok(Look::Listed(listing, tokens))
    }

    /// Whether anything in the choice changed, and where to go on. `None` when Google does
    /// not know a token any more.
    async fn changes(
        &self,
        before: &Kept,
    ) -> Result<Option<(bool, BTreeMap<String, String>)>, SyncError> {
        let mut changed = false;
        let mut tokens = BTreeMap::new();
        for (log, token) in &before.tokens {
            let (changes, next) = match self.api.changes(named(log), token).await {
                Ok(found) => found,
                Err(DriveError::Refused(_) | DriveError::NotFound) => return Ok(None),
                Err(error) => return Err(error.into()),
            };
            changed = changed || changes.iter().any(|change| self.matters(change, before));
            tokens.insert(log.clone(), next);
        }
        Ok(Some((changed, tokens)))
    }

    /// Whether `change` can alter the list of the choice.
    fn matters(&self, change: &Change, before: &Kept) -> bool {
        let everything = *self.choice == Choice::Everything;
        let Some(id) = &change.file_id else {
            // A shared drive itself: joined, left or renamed.
            return everything || change.drive_id.is_some();
        };
        let known = before.files.get(id);
        if before.folders.contains(id) {
            return true;
        }
        let Some(item) = change.file.as_ref().filter(|_| !change.removed) else {
            return known.is_some();
        };
        match known {
            Some(known) => {
                item.trashed
                    || item.stamp() != known.stamp
                    || item.name != known.name
                    || item.parents != known.parents
            }
            None if item.trashed => false,
            // New, or moved into a folder of the choice. Something newly shared with the
            // person has no parent they can see.
            None => {
                item.parents.iter().any(|id| before.folders.contains(id))
                    || (everything && item.parents.is_empty())
            }
        }
    }

    fn assemble(&self, listing: Listing, tokens: BTreeMap<String, String>) -> Kept {
        let entry = |item: Item, state: FileState| {
            let file = KeptFile {
                stamp: item.stamp(),
                link: link_of(&item.id, item.web_view_link.as_deref()),
                name: item.name,
                mime: item.mime_type,
                parents: item.parents,
                state,
            };
            (item.id, file)
        };
        let files = listing.files.into_values().map(|item| {
            let state = match file::plan(&item) {
                Ok(_) => FileState::Waiting,
                Err(reason) => FileState::Skipped { reason },
            };
            entry(item, state)
        });
        let shortcuts = listing.shortcuts.into_values().map(|item| {
            let reason = "A shortcut: choose the folder it leads to".to_string();
            entry(item, FileState::Skipped { reason })
        });
        Kept {
            choice: Some(self.choice.clone()),
            listed: Some(Utc::now()),
            updated: None,
            tokens,
            files: files.chain(shortcuts).collect(),
            folders: listing.folders,
            gone: listing.gone,
        }
    }

    async fn work(
        &self,
        kept: &mut Kept,
        plan: &Plan,
        report: &mut Report,
    ) -> Result<(), SyncError> {
        for source in &plan.remove {
            if self.run.stopped() {
                return Err(SyncError::Stopped);
            }
            let mut engine = self.rag.write().await;
            let owner = engine.source_owner(source).await.map_err(index_error)?;
            if owner.as_deref() != Some(SPACE) || !holds(source) {
                continue;
            }
            engine.delete_by_source(source).await.map_err(index_error)?;
            report.removed += 1;
        }
        let total = plan.read.len();
        let mut saved = Instant::now();
        for (done, id) in plan.read.iter().enumerate() {
            if self.run.wait_while_paused().await {
                return Err(SyncError::Stopped);
            }
            let Some(file) = kept.files.get(id).cloned() else {
                continue;
            };
            (self.progress)(Progress {
                done,
                total,
                title: file.name.clone(),
            });
            let state = self.read_file(id, &file).await?;
            report.files += usize::from(state == FileState::Read);
            if let Some(file) = kept.files.get_mut(id) {
                file.state = state;
            }
            if saved.elapsed() >= SAVE_EVERY {
                self.save(kept).await?;
                saved = Instant::now();
            }
        }
        Ok(())
    }

    /// Fetch the file, read it, delete it. A file that cannot be read is this file's
    /// trouble alone; what stops the others too is an error.
    async fn read_file(&self, id: &str, kept: &KeptFile) -> Result<FileState, SyncError> {
        let failed = |reason: String| Ok(FileState::Failed { reason });
        // Planned from the same name and type, which the list was made with.
        let Fetch { way, extension } = match file::way(&kept.name, &kept.mime) {
            Ok(fetch) => fetch,
            Err(reason) => return failed(reason),
        };
        let under = self.passing.to_path_buf();
        let disk = |e: std::io::Error| SyncError::Drive(DriveError::Disk(e.to_string()));
        let folder = blocking(move || Passing::new(&under))
            .await?
            .map_err(disk)?;
        let copy = folder.0.join(file::safe_name(&kept.name, &extension));
        let limit = limits::byte_limit(&extension);
        let fetch = async {
            match way {
                Way::Download => self.api.download(id, limit, &copy).await,
                Way::Export(mime) => self.api.export(id, mime, limit, &copy).await,
            }
        };
        match self.unless_stopped(fetch).await {
            Ok(()) => {}
            Err(SyncError::Drive(error)) if error.of_one_file() => {
                return failed(error.to_string());
            }
            Err(error) => return Err(error),
        }
        let of = CopyOf {
            source: source_of(id),
            name: kept.name.clone(),
            citation: Citation {
                title: file::title(&kept.name).to_string(),
                source: source_of(id),
                url: Some(kept.link.clone()),
                ..Citation::default()
            },
        };
        let about = HashMap::from(
            [
                ("space_id", SPACE),
                ("source_type", SPACE),
                ("doc_type", "document"),
                ("title", file::title(&kept.name)),
                ("filename", kept.name.as_str()),
                ("file_type", extension.as_str()),
                ("file_extension", extension.as_str()),
            ]
            .map(|(key, value)| (key.to_string(), value.to_string())),
        );
        match index_copy_in_run(self.run, self.rag, &copy, &of, about).await {
            // Stored with no chunks it would be fetched again each time.
            Ok(indexed) if indexed.ids.is_empty() => failed("No text was found in it".to_string()),
            Ok(_) => Ok(FileState::Read),
            Err(_) if self.run.stopped() => Err(SyncError::Stopped),
            Err(reason) => {
                let reason = without_place(&reason, &copy, &kept.name);
                tracing::warn!(
                    target: "shodh::drive",
                    file = %crate::log_safe::file(&of.source),
                    reason = %crate::log_safe::scrub(&reason, &kept.name),
                    "a file of Drive could not be read"
                );
                failed(reason)
            }
        }
    }
}

/// What [`Sync::look`] found.
enum Look {
    /// Nothing in the choice changed. The tokens to go on from.
    Same(BTreeMap<String, String>),
    Listed(Listing, BTreeMap<String, String>),
}

/// The shared drive a log is of; none for the person's own.
fn named(log: &str) -> Option<&str> {
    (!log.is_empty()).then_some(log)
}

/// `reason` with the file's name in place of where its copy was.
fn without_place(reason: &str, copy: &Path, name: &str) -> String {
    let folder = copy.parent().unwrap_or(copy).display().to_string();
    let reason = reason.replace(&copy.display().to_string(), name);
    // The folder can be named without the file, and with its separators doubled.
    [
        folder.clone(),
        folder.replace('\\', "\\\\"),
        folder.replace('\\', "/"),
    ]
    .iter()
    .fold(reason, |reason, place| reason.replace(place, name))
}

fn index_error(error: anyhow::Error) -> SyncError {
    SyncError::Index(format!("{error:#}"))
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, SyncError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| SyncError::Index(e.to_string()))
}

struct Plan {
    /// Own documents of files that are not in the choice any more.
    remove: Vec<String>,
    /// Ids of the files to fetch.
    read: Vec<String>,
}

/// Decides how every file of `now` stands and what is to be done. `now` is a complete list.
fn plan(now: &mut Kept, before: &Kept, own: &HashSet<String>, retry: bool) -> Plan {
    let mut read = Vec::new();
    for (id, file) in &mut now.files {
        if matches!(file.state, FileState::Skipped { .. }) {
            continue;
        }
        let same = before
            .files
            .get(id)
            .filter(|b| b.stamp == file.stamp && b.name == file.name && b.mime == file.mime);
        file.state = match same.map(|b| &b.state) {
            Some(FileState::Read) if own.contains(&source_of(id)) => FileState::Read,
            Some(failed @ FileState::Failed { .. }) if !retry => failed.clone(),
            _ => {
                read.push(id.clone());
                FileState::Waiting
            }
        };
    }
    // Whatever is listed stays, read or not.
    let listed: BTreeSet<String> = now.files.keys().map(|id| source_of(id)).collect();
    let mut remove: Vec<String> = own
        .iter()
        .filter(|source| !listed.contains(*source))
        .cloned()
        .collect();
    remove.sort();
    Plan { remove, read }
}
