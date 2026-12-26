//! Keeps an indexed folder and the index in step.
//!
//! Each folder source has a manifest (`<source id>.json` in the store's
//! directory): every indexable file with the modification time and size it
//! had when it was last indexed (or failed to index). A sync scans the folder
//! and compares: new and changed files are indexed (a file's previous chunks
//! are replaced), files that are gone are removed with `delete_by_source`.
//! A rename is a removal plus a new file. Files that failed keep their entry
//! and their reason, so they are tried again only once they change, or once
//! after this build reads and chunks files another way (below).
//!
//! A source indexed before it had a manifest is compared against the index
//! instead: indexed files that still exist are taken as current.
//!
//! Files whose chunks were indexed with an older index format
//! ([`crate::rag_engine::INDEX_FORMAT`]) are indexed again even when they did
//! not change, so a library indexed by an earlier version is brought to the
//! current format on its first sync instead of ranking old chunks against new
//! ones. Where their chunks allow it, unchanged files are brought up to date
//! in place from their stored chunks ([`RAGEngine::upgrade_in_place`]): no
//! parsing, no OCR (scans indexed before OCR was cached included), refined
//! tables kept, embedding only. Other files are read again; a scan read
//! again comes from the OCR cache.
//!
//! The manifest also records the chunker version
//! ([`crate::rag_engine::CHUNKER_VERSION`]) each file was last indexed (or
//! tried) under. An unchanged file recorded under an older version (or
//! none: indexed before versions were recorded) is read and chunked again in
//! full, never upgraded in place: its chunks were cut from text read another
//! way. That covers files whose chunks are of the older chunker, files an
//! older chunker made no chunks of, and files that failed under it, which
//! get this one more try. Each file's version is saved as it is done, so an
//! interrupted sync goes on where it stopped. Its old chunks stay searchable
//! until their replacement is stored. A scan whose OCR reading is not in the
//! OCR cache is not read with OCR again to be re-chunked: its chunks are
//! kept and recorded as kept ([`RAGEngine::keep_chunks_of_older_chunker`]).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;
use walkdir::WalkDir;

use crate::embeddings::SearchModelsMissing;
use crate::indexing::{is_supported_file_type, secret_file_reason, FileFailure};
use crate::rag_engine::{canonical_path, normalize_source_path, RAGEngine, CHUNKER_VERSION};

/// What a file looked like when it was last indexed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileStamp {
    pub modified_ms: u64,
    pub size: u64,
}

impl FileStamp {
    /// The stamp of a file with metadata `meta`.
    fn of(meta: &std::fs::Metadata) -> Self {
        let modified_ms = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_millis() as u64);
        Self {
            modified_ms,
            size: meta.len(),
        }
    }

    /// The stamp of the file at `path` now; `None` when it cannot be read.
    pub(crate) fn of_file(path: &Path) -> Option<Self> {
        std::fs::metadata(path).ok().map(|meta| Self::of(&meta))
    }
}

/// Files to index (on disk) and to remove (index identities).
#[derive(Debug, Default, PartialEq, Eq)]
pub struct SyncPlan {
    pub index: Vec<PathBuf>,
    pub remove: Vec<String>,
}

/// What one sync did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct SyncReport {
    /// Files indexed (new or changed, or indexed again: see `rechunked`).
    pub indexed: usize,
    /// Of `indexed`, unchanged files read and chunked again because they were
    /// indexed under an older chunker version.
    pub rechunked: usize,
    /// Unchanged scans of an older chunker version whose chunks were kept:
    /// re-chunking them would read them with OCR again (their reading is not
    /// in the OCR cache).
    pub scans_kept: usize,
    /// Files removed from the index.
    pub removed: usize,
    /// Indexable files in the folder now (with those kept in folders that
    /// could not be read).
    pub files: usize,
    /// Files of the folder that could not be indexed (this sync or before,
    /// and unchanged since).
    pub failures: Vec<FileFailure>,
    /// Of `failures`, files that failed in this sync and had not failed
    /// before: what a sync that only re-chunked has newly to report.
    pub new_failures: usize,
    /// Folders and files the sync could not read ([`FolderScan::unreadable`]):
    /// what the index holds of them was left as it was.
    pub unreadable: Vec<FileFailure>,
    /// Files indexed for the first time and not yet told of, as spelled on
    /// disk, at most [`MAX_ADDED`]: those of this sync, and those of earlier
    /// syncs whose report was never delivered (the app closed mid-sync, a
    /// sync that failed after indexing, What's new unavailable): the
    /// manifest keeps them until [`ManifestStore::acknowledge_added`]. Not changed files, not files that failed before,
    /// not files read again on request ([`ManifestStore::forget_file`]) and not
    /// renames (a file with the size and modification time of one removed in
    /// the same sync). A folder's first sync is a baseline and reports none,
    /// also when it was interrupted and a later sync finished it.
    pub added: Vec<String>,
    /// Files added beyond [`MAX_ADDED`].
    #[serde(rename = "addedMore")]
    pub added_more: usize,
}

/// Most files one [`SyncReport`] lists as added.
pub const MAX_ADDED: usize = 200;

/// Office lock files (`~$report.docx`) and partial downloads or saves.
pub fn is_temporary_file(path: &Path) -> bool {
    let Some(name) = path.file_name().map(|n| n.to_string_lossy().to_lowercase()) else {
        return false;
    };
    name.starts_with("~$")
        || name.starts_with(".~lock.")
        || [".tmp", ".part", ".crdownload"]
            .iter()
            .any(|suffix| name.ends_with(suffix))
}

/// Hidden entries below the folder (`.git`, `.claude`, `.env`): skipped with
/// everything inside them. The folder itself is never treated as hidden.
pub fn is_hidden(entry: &walkdir::DirEntry) -> bool {
    entry.depth() > 0 && entry.file_name().to_string_lossy().starts_with('.')
}

/// Whether a file at `path` is one a folder source indexes. A file that may hold
/// secrets never is ([`secret_file_reason`]): one indexed before that rule is not in
/// the scan, so the next sync removes it from the index.
pub fn is_indexable(path: &Path) -> bool {
    !is_temporary_file(path)
        && secret_file_reason(path).is_none()
        && path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| is_supported_file_type(&e.to_lowercase()))
}

/// What a scan of a folder found: its indexable files and what could not be
/// read.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct FolderScan {
    /// The indexable files, keyed by index identity ([`normalize_source_path`]).
    pub files: BTreeMap<String, (PathBuf, FileStamp)>,
    /// Folders and files that could not be read (permissions, a network
    /// share or a drive that went away), by index identity, with why. Files
    /// in an unreadable folder may still exist: nothing under it is taken as
    /// gone.
    pub unreadable: BTreeMap<String, FileFailure>,
}

impl FolderScan {
    /// Whether the file `key` lies in something the scan could not read:
    /// the file itself, or a folder above it.
    pub fn is_unreadable(&self, key: &str) -> bool {
        self.unreadable.keys().any(|path| is_within(key, path))
    }
}

/// Whether the index identity `key` is `path` or lies under the folder `path`.
fn is_within(key: &str, path: &str) -> bool {
    match key.strip_prefix(path) {
        Some("") => true,
        Some(rest) => rest.starts_with('/') || path.ends_with('/'),
        None => false,
    }
}

/// The indexable files under `folder`, keyed by index identity
/// ([`normalize_source_path`]), and the folders and files that could not be
/// read.
pub fn scan_folder_checked(folder: &Path) -> FolderScan {
    let mut scan = FolderScan::default();
    for entry in WalkDir::new(folder)
        .into_iter()
        .filter_entry(|e| !is_hidden(e))
    {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                // An error names the folder or file it could not read; one
                // that names nothing leaves the whole folder unknown.
                let path = canonical_path(error.path().unwrap_or(folder));
                scan.unreadable.insert(
                    normalize_source_path(&path),
                    FileFailure {
                        file: path.display().to_string(),
                        reason: error.to_string(),
                    },
                );
                continue;
            }
        };
        if !(entry.file_type().is_file() && is_indexable(entry.path())) {
            continue;
        }
        let path = canonical_path(entry.path());
        let key = normalize_source_path(&path);
        match entry.metadata() {
            Ok(meta) => {
                scan.files.insert(key, (path, FileStamp::of(&meta)));
            }
            Err(error) => {
                scan.unreadable.insert(
                    key,
                    FileFailure {
                        file: path.display().to_string(),
                        reason: error.to_string(),
                    },
                );
            }
        }
    }
    scan
}

/// Why a file of a linked folder is there but not indexed (files that were tried
/// and failed are the sync's `failures`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkipKind {
    /// It may hold secrets ([`secret_file_reason`]).
    Secret,
    /// Shodh does not read its type.
    Unsupported,
    /// A hidden file, or a hidden folder (listed once, for everything in it).
    Hidden,
    /// An Office lock file or a partial download ([`is_temporary_file`]).
    Temporary,
}

/// A file (or hidden folder) of a linked folder that is not indexed, and why, in
/// the words the Library shows (`app/src/features/library/indexingAdvice.ts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkippedFile {
    pub file: String,
    pub kind: SkipKind,
    pub reason: String,
}

/// What [`skipped_files`] found: every skipped entry counted, by kind, the first
/// [`MAX_SKIPPED_LISTED`] listed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkippedFiles {
    pub total: usize,
    /// Every skipped entry counted by kind (not only those listed).
    #[serde(default)]
    pub counts: SkipCounts,
    pub files: Vec<SkippedFile>,
    /// Files that were tried and failed to index, as the folder's manifest records
    /// them ([`ManifestStore::skipped_of_source`]); not among `total`.
    #[serde(default)]
    pub failed: usize,
    /// The walk stopped after [`MAX_SKIPPED_WALKED`] entries: the counts are of
    /// those.
    #[serde(default)]
    pub partial: bool,
}

/// Skipped entries counted by [`SkipKind`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkipCounts {
    pub secret: usize,
    pub unsupported: usize,
    pub hidden: usize,
    pub temporary: usize,
}

impl SkipCounts {
    fn add(&mut self, kind: SkipKind) {
        *self.of_mut(kind) += 1;
    }

    fn of_mut(&mut self, kind: SkipKind) -> &mut usize {
        match kind {
            SkipKind::Secret => &mut self.secret,
            SkipKind::Unsupported => &mut self.unsupported,
            SkipKind::Hidden => &mut self.hidden,
            SkipKind::Temporary => &mut self.temporary,
        }
    }

    /// How many entries of `kind` were counted.
    pub fn of(&self, kind: SkipKind) -> usize {
        match kind {
            SkipKind::Secret => self.secret,
            SkipKind::Unsupported => self.unsupported,
            SkipKind::Hidden => self.hidden,
            SkipKind::Temporary => self.temporary,
        }
    }
}

/// The most skipped entries [`skipped_files`] lists (all are counted).
pub const MAX_SKIPPED_LISTED: usize = 2_000;

/// The most entries (files and folders) [`skipped_files`] walks: a linked home or
/// code folder of millions of files is counted up to here, and said to be
/// partial ([`SkippedFiles::partial`]).
pub const MAX_SKIPPED_WALKED: usize = 200_000;

/// [`ManifestStore::skipped_of_source`]'s results, by manifest file, with the time
/// and size the manifest was saved with when each was walked.
static SKIPPED_CACHE: std::sync::LazyLock<
    std::sync::Mutex<
        std::collections::HashMap<PathBuf, ((std::time::SystemTime, u64), SkippedFiles)>,
    >,
> = std::sync::LazyLock::new(Default::default);

/// Why the file at `path` is not indexed although it is in the folder, or `None`
/// when it is one a folder source indexes ([`is_indexable`]).
pub fn skip_reason(path: &Path) -> Option<(SkipKind, String)> {
    if let Some(reason) = secret_file_reason(path) {
        return Some((
            SkipKind::Secret,
            crate::indexing::SecretFileKeptBack { reason }.to_string(),
        ));
    }
    if is_temporary_file(path) {
        return Some((
            SkipKind::Temporary,
            "Temporary or lock file: apps write these while a file is open or downloading".into(),
        ));
    }
    let extension = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_lowercase);
    match extension {
        Some(ext) if is_supported_file_type(&ext) => None,
        Some(ext) => Some((
            SkipKind::Unsupported,
            format!("Not supported: Shodh does not read .{ext} files"),
        )),
        None => Some((
            SkipKind::Unsupported,
            "Not supported: the file has no type (no extension)".into(),
        )),
    }
}

/// Every file of `folder` that is there but not indexed, with why: types Shodh does
/// not read, files that may hold secrets (and folders that hold credentials or a
/// repository's settings, such as `.git` or `.ssh`), temporary files, and hidden
/// files and folders (a hidden folder once, not each file in it). Nothing a folder
/// holds is left out without a reason. Folders that cannot be read are the scan's
/// ([`scan_folder_checked`]). At most [`MAX_SKIPPED_WALKED`] entries are walked.
pub fn skipped_files(folder: &Path) -> SkippedFiles {
    use std::cell::RefCell;
    let found = RefCell::new(SkippedFiles::default());
    let record = |path: &Path, kind: SkipKind, reason: String| {
        let mut found = found.borrow_mut();
        found.total += 1;
        found.counts.add(kind);
        if found.files.len() < MAX_SKIPPED_LISTED {
            found.files.push(SkippedFile {
                file: canonical_path(path).display().to_string(),
                kind,
                reason,
            });
        }
    };
    let walker = WalkDir::new(folder).into_iter().filter_entry(|entry| {
        if !is_hidden(entry) {
            return true;
        }
        let path = entry.path();
        if let Some(reason) = secret_file_reason(path) {
            // `.git`, `.ssh`, `.aws`: kept out because of what they hold, not only
            // because they are hidden; renaming one would not be right.
            record(
                path,
                SkipKind::Secret,
                crate::indexing::SecretFileKeptBack { reason }.to_string(),
            );
        } else if entry.file_type().is_dir() {
            record(
                path,
                SkipKind::Hidden,
                "Hidden folder: nothing in it is indexed".into(),
            );
        } else {
            record(
                path,
                SkipKind::Hidden,
                "Hidden file: names that start with a dot are not indexed".into(),
            );
        }
        false
    });
    for (walked, entry) in walker.filter_map(Result::ok).enumerate() {
        if walked >= MAX_SKIPPED_WALKED {
            found.borrow_mut().partial = true;
            break;
        }
        if !entry.file_type().is_file() {
            continue;
        }
        if let Some((kind, reason)) = skip_reason(entry.path()) {
            record(entry.path(), kind, reason);
        }
    }
    found.into_inner()
}

/// The indexable files under `folder` that could be read, keyed by index
/// identity ([`normalize_source_path`]); see [`scan_folder_checked`].
pub fn scan_folder(folder: &Path) -> BTreeMap<String, (PathBuf, FileStamp)> {
    scan_folder_checked(folder).files
}

/// The files of `folder` that `selected` names, as [`scan_folder`] finds
/// them, scanned on a blocking thread.
async fn scan_selected(
    folder: &Path,
    selected: &[PathBuf],
) -> Result<BTreeMap<String, (PathBuf, FileStamp)>, String> {
    let root = folder.to_path_buf();
    let mut on_disk = tokio::task::spawn_blocking(move || scan_folder(&root))
        .await
        .map_err(|e| format!("Scanning {} failed: {e}", folder.display()))?;
    let selected: BTreeSet<String> = selected
        .iter()
        .map(|path| normalize_source_path(path))
        .collect();
    on_disk.retain(|key, _| selected.contains(key));
    Ok(on_disk)
}

/// What to index and remove so the index matches `on_disk`, given the
/// stamps the files had when they were last indexed and the files to index
/// again although unchanged (`stale`: of an older index format or chunker).
pub fn plan(
    known: &BTreeMap<String, FileStamp>,
    on_disk: &BTreeMap<String, (PathBuf, FileStamp)>,
    stale: &BTreeSet<String>,
) -> SyncPlan {
    SyncPlan {
        index: on_disk
            .iter()
            .filter(|(key, (_, stamp))| known.get(*key) != Some(stamp) || stale.contains(*key))
            .map(|(_, (path, _))| path.clone())
            .collect(),
        remove: known
            .keys()
            .filter(|key| !on_disk.contains_key(*key))
            .cloned()
            .collect(),
    }
}

/// [`plan`] for a folder as `scan` found it: a file in a folder or file the
/// scan could not read is not removed, since it may still be there.
pub fn plan_for_scan(
    known: &BTreeMap<String, FileStamp>,
    scan: &FolderScan,
    stale: &BTreeSet<String>,
) -> SyncPlan {
    let mut planned = plan(known, &scan.files, stale);
    planned.remove.retain(|key| !scan.is_unreadable(key));
    planned
}

/// A manifest as saved, borrowing the sync's working state.
#[derive(Serialize)]
struct ManifestRef<'a> {
    folder: &'a str,
    files: &'a BTreeMap<String, FileStamp>,
    failures: &'a BTreeMap<String, FileFailure>,
    chunker_versions: &'a BTreeMap<String, u32>,
    added_baseline: bool,
    reread: &'a BTreeSet<String>,
    pending_added: &'a [String],
}

/// A manifest saved before [`Manifest::added_baseline`] existed belongs to a
/// folder whose first sync is long done.
fn baseline_done() -> bool {
    true
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Manifest {
    folder: String,
    files: BTreeMap<String, FileStamp>,
    /// Why files (by key) could not be indexed.
    #[serde(default)]
    failures: BTreeMap<String, FileFailure>,
    /// The [`CHUNKER_VERSION`] each file (by key) was last indexed or tried
    /// under, a failure included. A file without one was indexed before
    /// versions were recorded (version 1).
    #[serde(default)]
    chunker_versions: BTreeMap<String, u32>,
    /// A sync of the folder ended without stopping: its first sync (the
    /// baseline, which reports no file as added) is done.
    #[serde(default = "baseline_done")]
    added_baseline: bool,
    /// Files whose entries were dropped so the next sync reads them again
    /// ([`ManifestStore::forget_file`]): not new to the folder.
    #[serde(default)]
    reread: BTreeSet<String>,
    /// Files indexed for the first time that no delivered report has told of
    /// yet, as spelled on disk, in the order found.
    #[serde(default)]
    pending_added: Vec<String>,
}

impl Manifest {
    fn borrowed(&self) -> ManifestRef<'_> {
        ManifestRef {
            folder: &self.folder,
            files: &self.files,
            failures: &self.failures,
            chunker_versions: &self.chunker_versions,
            added_baseline: self.added_baseline,
            reread: &self.reread,
            pending_added: &self.pending_added,
        }
    }
}

/// A file outside the folder sources that could not be brought up to date
/// ([`upgrade_file_source`], [`upgrade_unowned`]): it is not tried again
/// until it changes or this build's [`CHUNKER_VERSION`] is raised.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct HealFailure {
    stamp: FileStamp,
    chunker_version: u32,
    failure: FileFailure,
}

/// Where the [`HealFailure`]s are kept, in the manifests' directory. Not a
/// manifest: manifests are `<id>.json` directly in the directory.
const HEAL_FAILURES_FILE: &str = "heal/failures.json";

/// Where folder manifests are kept.
#[derive(Debug, Clone)]
pub struct ManifestStore {
    dir: PathBuf,
}

impl ManifestStore {
    pub fn in_dir(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    /// The name (without `.json`) of the manifest of `source_id`.
    fn file_id(source_id: &str) -> String {
        source_id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
            .collect()
    }

    fn path(&self, source_id: &str) -> PathBuf {
        self.dir.join(format!("{}.json", Self::file_id(source_id)))
    }

    fn load(&self, source_id: &str) -> Option<Manifest> {
        let text = std::fs::read_to_string(self.path(source_id)).ok()?;
        serde_json::from_str(&text).ok()
    }

    /// Every readable manifest in the store, by [`Self::file_id`]; none when
    /// the store's directory does not exist yet. A manifest being saved
    /// (`.json.tmp`) is not one yet.
    fn load_all(&self) -> Result<BTreeMap<String, Manifest>, String> {
        let entries = match std::fs::read_dir(&self.dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
            Err(e) => return Err(format!("Reading {} failed: {e}", self.dir.display())),
        };
        Ok(entries
            .filter_map(Result::ok)
            .filter_map(|entry| {
                let path = entry.path();
                if path.extension().and_then(|e| e.to_str()) != Some("json") {
                    return None;
                }
                let id = path.file_stem()?.to_str()?.to_string();
                let text = std::fs::read_to_string(&path).ok()?;
                Some((id, serde_json::from_str(&text).ok()?))
            })
            .collect())
    }

    fn save(&self, source_id: &str, manifest: &ManifestRef<'_>) -> Result<(), String> {
        std::fs::create_dir_all(&self.dir).map_err(|e| e.to_string())?;
        let path = self.path(source_id);
        let tmp = path.with_extension("json.tmp");
        let text = serde_json::to_string(manifest).map_err(|e| e.to_string())?;
        std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, &path).map_err(|e| e.to_string())
    }

    /// Drops what the manifest of `source_id` records about the file `key`
    /// (its stamp and any failure), so the next sync reads it as a new file.
    /// Returns whether it was recorded. The caller keeps syncs of the source
    /// from running meanwhile.
    pub fn forget_file(&self, source_id: &str, key: &str) -> Result<bool, String> {
        let Some(mut manifest) = self.load(source_id) else {
            return Ok(false);
        };
        let had_stamp = manifest.files.remove(key).is_some();
        let had_failure = manifest.failures.remove(key).is_some();
        if !(had_stamp || had_failure) {
            return Ok(false);
        }
        manifest.chunker_versions.remove(key);
        manifest.reread.insert(key.to_string());
        self.save(source_id, &manifest.borrowed())?;
        Ok(true)
    }

    /// The first `count` files a delivered report of `source_id` told of as
    /// added ([`SyncReport::added`] and [`SyncReport::added_more`]) are told:
    /// the next sync no longer reports them. The caller keeps syncs of the
    /// source from running meanwhile.
    pub fn acknowledge_added(&self, source_id: &str, count: usize) -> Result<(), String> {
        let Some(mut manifest) = self.load(source_id) else {
            return Ok(());
        };
        if count == 0 || manifest.pending_added.is_empty() {
            return Ok(());
        }
        let count = count.min(manifest.pending_added.len());
        manifest.pending_added.drain(..count);
        self.save(source_id, &manifest.borrowed())
    }

    /// The files outside the folder sources that could not be brought up to
    /// date, by index identity; none when none was recorded. A record that
    /// cannot be read is reported and read as none (the files are tried again).
    fn load_heal_failures(&self) -> BTreeMap<String, HealFailure> {
        let path = self.dir.join(HEAL_FAILURES_FILE);
        match std::fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_else(|error| {
                tracing::warn!(file = %path.display(), %error, "heal failures unreadable");
                BTreeMap::new()
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
            Err(error) => {
                tracing::warn!(file = %path.display(), %error, "heal failures unreadable");
                BTreeMap::new()
            }
        }
    }

    /// Saves `failures` ([`Self::load_heal_failures`]): written to a temporary
    /// file and renamed over the previous record.
    fn save_heal_failures(&self, failures: &BTreeMap<String, HealFailure>) -> Result<(), String> {
        let path = self.dir.join(HEAL_FAILURES_FILE);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let tmp = path.with_extension("json.tmp");
        let text = serde_json::to_string(failures).map_err(|e| e.to_string())?;
        std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, &path).map_err(|e| e.to_string())
    }

    /// The folders of the sources that have a manifest, except `except`'s:
    /// folders the Library lists, whether kept in sync now or not.
    pub fn listed_folders(&self, except: &str) -> Vec<String> {
        let skip = Self::file_id(except);
        match self.load_all() {
            Ok(manifests) => manifests
                .into_iter()
                .filter(|(id, _)| *id != skip)
                .map(|(_, manifest)| manifest.folder)
                .filter(|folder| !folder.is_empty())
                .collect(),
            Err(error) => {
                tracing::warn!(%error, "folder manifests unreadable");
                Vec::new()
            }
        }
    }

    /// The folder `source_id` links and how many of its files failed to index, as
    /// its manifest records them; `None` without a manifest.
    pub fn folder_record(&self, source_id: &str) -> Option<(String, usize)> {
        let manifest = self.load(source_id)?;
        (!manifest.folder.is_empty()).then(|| (manifest.folder, manifest.failures.len()))
    }

    /// What the folder `source_id` links holds and does not index
    /// ([`skipped_files`], over the folder its manifest records, so the whole linked
    /// folder), with the files that failed to index counted
    /// ([`SkippedFiles::failed`]); `None` without a manifest. Kept until the
    /// manifest changes (each sync saves it), so a Library card and the agent's
    /// tool do not walk the folder again each time they ask.
    pub fn skipped_of_source(&self, source_id: &str) -> Option<SkippedFiles> {
        let path = self.path(source_id);
        let meta = std::fs::metadata(&path).ok()?;
        // When and how large it was saved: a save in the same clock tick still
        // changes its length when its failures or files change.
        let saved = (meta.modified().ok()?, meta.len());
        {
            let cache = SKIPPED_CACHE.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((at, skipped)) = cache.get(&path) {
                if *at == saved {
                    return Some(skipped.clone());
                }
            }
        }
        let (folder, failed) = self.folder_record(source_id)?;
        let mut skipped = skipped_files(Path::new(&folder));
        skipped.failed = failed;
        let mut cache = SKIPPED_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        cache.insert(path, (saved, skipped.clone()));
        Some(skipped)
    }

    /// [`Self::skipped_of_source`] for the source whose linked folder is `folder`;
    /// `None` when no source the Library lists links it.
    pub fn skipped_of_folder(&self, folder: &Path) -> Option<SkippedFiles> {
        let wanted = normalize_source_path(folder);
        let manifests = self.load_all().ok()?;
        let id = manifests.into_iter().find_map(|(id, manifest)| {
            (!manifest.folder.is_empty()
                && normalize_source_path(Path::new(&manifest.folder)) == wanted)
                .then_some(id)
        })?;
        self.skipped_of_source(&id)
    }

    /// Whether `source_id` has a manifest.
    pub fn has_manifest(&self, source_id: &str) -> bool {
        self.path(source_id).is_file()
    }

    /// Forget a source (it was removed from the Library).
    pub fn forget(&self, source_id: &str) {
        // Missing is fine: the source never finished a sync.
        let _ = std::fs::remove_file(self.path(source_id));
    }
}

/// The index's files of `source_id`, stamped as `on_disk` has them: a source
/// without a manifest was indexed in full, so its indexed files that still
/// exist count as current.
async fn known_from_index(
    rag: &RwLock<RAGEngine>,
    source_id: &str,
    on_disk: &BTreeMap<String, (PathBuf, FileStamp)>,
) -> Result<BTreeMap<String, FileStamp>, String> {
    let rows = rag
        .read()
        .await
        .document_sources()
        .await
        .map_err(|e| format!("{e:#}"))?;
    let indexed: BTreeSet<String> = rows
        .into_iter()
        .filter(|row| row.space_id == source_id)
        .map(|row| row.source)
        .collect();
    // Gone from disk: a stamp that matches nothing, so the plan removes it.
    let gone = FileStamp {
        modified_ms: 0,
        size: 0,
    };
    Ok(indexed
        .into_iter()
        .map(|key| {
            let stamp = on_disk.get(&key).map_or(gone, |(_, stamp)| *stamp);
            (key, stamp)
        })
        .collect())
}

/// The files of `source_id` whose chunks are of an older index format.
async fn stale_files(rag: &RwLock<RAGEngine>, source_id: &str) -> Result<BTreeSet<String>, String> {
    Ok(rag
        .read()
        .await
        .stale_sources()
        .await
        .map_err(|e| format!("{e:#}"))?
        .into_iter()
        .filter(|row| row.space_id == source_id)
        .map(|row| row.source)
        .collect())
}

/// The files of `source_id` whose chunks are of an older chunker version.
async fn rechunk_files(
    rag: &RwLock<RAGEngine>,
    source_id: &str,
) -> Result<BTreeSet<String>, String> {
    Ok(rag
        .read()
        .await
        .rechunk_sources()
        .await
        .map_err(|e| format!("{e:#}"))?
        .into_iter()
        .filter(|row| row.space_id == source_id)
        .map(|row| row.source)
        .collect())
}

/// What a folder source being added needs to adopt the files of its folder
/// that are already indexed ([`crate::indexing::index_folder_adopting`]).
#[derive(Debug, Clone, Copy)]
pub struct Adoption<'a> {
    /// Where the folder manifests are kept.
    pub store: &'a ManifestStore,
    /// The Library's listed folder sources. They keep their files: a listed
    /// source that gave a file away would index it again on its next sync.
    pub listed: &'a BTreeSet<String>,
}

/// The manifest of a folder source while its folder is indexed, saved after
/// every change so the source's syncs start from what was indexed.
pub(crate) struct FolderManifest<'a> {
    store: &'a ManifestStore,
    source_id: String,
    folder: String,
    files: BTreeMap<String, FileStamp>,
    failures: BTreeMap<String, FileFailure>,
    chunker_versions: BTreeMap<String, u32>,
    /// Kept from the source's own manifest; a source indexed for the first
    /// time has not had its baseline sync yet.
    added_baseline: bool,
    reread: BTreeSet<String>,
    pending_added: Vec<String>,
}

impl FolderManifest<'_> {
    /// The file `key` was indexed as it was at `stamp`, taken before
    /// indexing it, or failed to index (`failure`). A failed file is
    /// recorded without a stamp, so the source's first sync tries it again
    /// (it may have been locked or still being written), as when the folder
    /// had no manifest; that sync stamps it if it fails again.
    pub(crate) fn record(&mut self, key: String, stamp: FileStamp, failure: Option<FileFailure>) {
        self.chunker_versions.insert(key.clone(), CHUNKER_VERSION);
        match failure {
            Some(failure) => {
                self.files.remove(&key);
                self.failures.insert(key, failure);
            }
            None => {
                self.failures.remove(&key);
                self.files.insert(key, stamp);
            }
        }
        self.save();
    }

    /// A manifest that is not saved costs work, not correctness: files it
    /// does not record are indexed again by the source's next sync.
    fn save(&self) {
        let saved = self.store.save(
            &self.source_id,
            &ManifestRef {
                folder: &self.folder,
                files: &self.files,
                failures: &self.failures,
                chunker_versions: &self.chunker_versions,
                added_baseline: self.added_baseline,
                reread: &self.reread,
                pending_added: &self.pending_added,
            },
        );
        if let Err(error) = saved {
            tracing::warn!(source_id = %self.source_id, %error, "folder manifest not saved");
        }
    }
}

/// The files [`adopt_indexed`] adopted, and the source's manifest.
pub(crate) struct Adopted<'a> {
    /// Index identities of the files adopted: not to be indexed again.
    pub(crate) keys: BTreeSet<String>,
    /// The folder's files that were scanned, by index identity.
    pub(crate) on_disk: BTreeMap<String, (PathBuf, FileStamp)>,
    pub(crate) manifest: FolderManifest<'a>,
}

/// Whether the indexed file `key` is still as it was indexed: a manifest
/// recorded it indexed (not failed) as it is on disk (`stamp`). The chunks
/// are from the file's latest indexing, which came at or after that one,
/// and the file has not changed since, so they are the file's current
/// content. Without such a record (a single-file source, a file added in a
/// chat, a source whose manifest is gone) nothing shows the chunks are
/// current, and the file is indexed again.
fn indexed_as_on_disk(key: &str, stamp: FileStamp, manifests: &BTreeMap<String, Manifest>) -> bool {
    manifests
        .values()
        .any(|m| m.files.get(key) == Some(&stamp) && !m.failures.contains_key(key))
}

/// Gives the folder source `source_id` (the folder `root`) the files of
/// `selected` that are already indexed under another source, unchanged and
/// in the current index format and chunker version, instead of indexing them
/// again (adding a folder whose files were indexed by a source the Library
/// lost).
///
/// A file is adopted only when its chunks all belong to one other source,
/// one not `adoption.listed`, and a folder manifest recorded it indexed as
/// it is on disk ([`indexed_as_on_disk`]). Its chunks move with
/// [`RAGEngine::move_source_to_space`], one LanceDB update per file, so a
/// file is either wholly adopted or left as it is; a file whose move fails
/// or finds no chunks (indexed again meanwhile) is not adopted and is
/// indexed as usual. Then the manifest of `source_id` is saved with the
/// adopted files' stamps, and the manifests of unlisted sources stop naming
/// them. A manifest that cannot be saved only means its source's next sync
/// indexes the files again.
pub(crate) async fn adopt_indexed<'a>(
    root: &Path,
    source_id: &str,
    selected: &[PathBuf],
    adoption: Adoption<'a>,
    rag: &RwLock<RAGEngine>,
) -> Result<Adopted<'a>, String> {
    let on_disk = scan_selected(root, selected).await?;
    let (rows, stale) = {
        let engine = rag.read().await;
        let rows = engine
            .document_sources()
            .await
            .map_err(|e| format!("{e:#}"))?;
        let stale: BTreeSet<String> = engine
            .outdated_sources()
            .await
            .map_err(|e| format!("{e:#}"))?
            .into_iter()
            .map(|row| row.source)
            .collect();
        (rows, stale)
    };
    // The sources each indexed file's chunks belong to.
    let mut owners: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for row in rows {
        owners.entry(row.source).or_default().insert(row.space_id);
    }
    let mut manifests = adoption.store.load_all()?;

    let mut adopted: BTreeMap<String, FileStamp> = BTreeMap::new();
    for (key, (_, stamp)) in &on_disk {
        // Chunks in more than one source: moving one source's would leave
        // the file half owned.
        let donor = match owners.get(key) {
            Some(spaces) if spaces.len() == 1 => spaces.iter().next(),
            _ => None,
        };
        let Some(donor) = donor else {
            continue;
        };
        if donor == source_id
            || adoption.listed.contains(donor)
            || stale.contains(key)
            || !indexed_as_on_disk(key, *stamp, &manifests)
        {
            continue;
        }
        let moved = rag
            .write()
            .await
            .move_source_to_space(key, donor, source_id)
            .await;
        match moved {
            Ok(0) => {}
            Ok(_) => {
                adopted.insert(key.clone(), *stamp);
            }
            Err(e) => {
                tracing::warn!(
                    source = %crate::log_safe::file(key),
                    from = %crate::log_safe::file(donor),
                    to = source_id,
                    error = %crate::log_safe::scrub(&format!("{e:#}"), key),
                    "indexed file not adopted; indexing it again"
                );
            }
        }
    }

    // The rows the moves replaced leave the disk once, not per file.
    if !adopted.is_empty() {
        // Without the engine lock: a purge waits for the pass without it.
        let maintenance = rag.read().await.store_maintenance();
        if let Err(e) = maintenance.run().await {
            tracing::warn!(error = %format!("{e:#}"), "chunk store not compacted after adoption");
        }
    }

    // Where the source's own manifest left off (a source being indexed
    // again), else what it owns in the index, now with the adopted files.
    // Files it owns without a recorded chunker version are looked at by its
    // next sync, which reads again those whose chunks are of an older one.
    let (mut files, mut failures, mut chunker_versions, added_baseline, reread, pending_added) =
        match manifests.remove(&ManifestStore::file_id(source_id)) {
            Some(own) => (
                own.files,
                own.failures,
                own.chunker_versions,
                own.added_baseline,
                own.reread,
                own.pending_added,
            ),
            None => (
                known_from_index(rag, source_id, &on_disk).await?,
                BTreeMap::new(),
                BTreeMap::new(),
                false,
                BTreeSet::new(),
                Vec::new(),
            ),
        };
    for (key, stamp) in &adopted {
        files.insert(key.clone(), *stamp);
        failures.remove(key);
        // Adopted only with chunks of the current chunker.
        chunker_versions.insert(key.clone(), CHUNKER_VERSION);
    }
    let manifest = FolderManifest {
        store: adoption.store,
        source_id: source_id.to_string(),
        folder: root.display().to_string(),
        files,
        failures,
        chunker_versions,
        added_baseline,
        reread,
        pending_added,
    };
    manifest.save();

    // The sources the files came from no longer claim them; listed sources
    // keep their manifests as they are (they gave nothing away).
    let listed: BTreeSet<String> = adoption
        .listed
        .iter()
        .map(|id| ManifestStore::file_id(id))
        .collect();
    for (id, mut other) in manifests {
        if listed.contains(&id) {
            continue;
        }
        let sizes = |m: &Manifest| (m.files.len(), m.failures.len(), m.chunker_versions.len());
        let before = sizes(&other);
        other.files.retain(|key, _| !adopted.contains_key(key));
        other.failures.retain(|key, _| !adopted.contains_key(key));
        other
            .chunker_versions
            .retain(|key, _| !adopted.contains_key(key));
        if sizes(&other) == before {
            continue;
        }
        let saved = adoption.store.save(&id, &other.borrowed());
        if let Err(error) = saved {
            tracing::warn!(source_id = %id, %error, "folder manifest not updated");
        }
    }

    if !adopted.is_empty() {
        tracing::info!(
            source_id,
            adopted = adopted.len(),
            "indexed files adopted instead of indexed again"
        );
    }
    Ok(Adopted {
        keys: adopted.into_keys().collect(),
        on_disk,
        manifest,
    })
}

/// Brings the unchanged file of index identity `key`, of an older index
/// format, up to date from its stored chunks ([`RAGEngine::upgrade_in_place`]).
/// Returns whether it did; otherwise the file is to be indexed again from disk.
async fn upgrade_unchanged_in_place(rag: &RwLock<RAGEngine>, key: &str) -> Result<bool, String> {
    rag.write()
        .await
        .upgrade_in_place(key)
        .await
        .map_err(|e| format!("{e:#}"))
}

/// Whether reading the file at `path` now would read it with OCR again
/// ([`crate::processing::parser::DocumentParser::needs_fresh_ocr`]), checked
/// on a blocking thread (it may open the PDF).
async fn needs_fresh_ocr(rag: &RwLock<RAGEngine>, path: &Path) -> Result<bool, String> {
    let parser = rag.read().await.parser();
    let file = path.to_path_buf();
    tokio::task::spawn_blocking(move || parser.needs_fresh_ocr(&file))
        .await
        .map_err(|e| format!("Checking {} failed: {e}", path.display()))
}

/// How an unchanged, indexed file whose chunks are outdated was brought up
/// to date without reading it ([`bring_up_to_date_unread`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Unread {
    /// Upgraded in place from its stored chunks (only its index format was older).
    InPlace,
    /// A scan whose chunks of an older chunker were kept: re-chunking it
    /// would read it with OCR again. Its contexts were brought to the
    /// current index format where its chunks allow it, and its chunks are
    /// recorded as kept under this chunker
    /// ([`RAGEngine::keep_chunks_of_older_chunker`]), so no run looks at it
    /// again until it changes.
    ScanKept,
}

/// Brings the unchanged, indexed file `path` (index identity `key`), whose
/// chunks are of an older index format (`format_stale`) or chunker version
/// (`rechunk`), up to date without reading it, where that is right: in place
/// when only the format is older, or, for a scan to be chunked again whose
/// OCR reading is not cached, by keeping its chunks rather than reading it
/// with OCR again. `None`: the file is to be read and indexed again in full.
/// A file that failed before and has changed since (`changed_since_failure`)
/// is always read: its chunks are of what it was, not of what it is.
async fn bring_up_to_date_unread(
    rag: &RwLock<RAGEngine>,
    key: &str,
    path: &Path,
    format_stale: bool,
    rechunk: bool,
    changed_since_failure: bool,
) -> Result<Option<Unread>, String> {
    if changed_since_failure {
        return Ok(None);
    }
    if format_stale && upgrade_unchanged_in_place(rag, key).await? {
        return Ok(Some(Unread::InPlace));
    }
    if !rechunk {
        return Ok(None);
    }
    // Without chunks there is nothing to keep: the file is read, with OCR
    // when it needs it.
    let has_chunks = rag
        .read()
        .await
        .source_owner(key)
        .await
        .map_err(|e| format!("{e:#}"))?
        .is_some();
    if !has_chunks || !needs_fresh_ocr(rag, path).await? {
        return Ok(None);
    }
    let mut engine = rag.write().await;
    if format_stale {
        engine
            .upgrade_format_keeping_chunks(key)
            .await
            .map_err(|e| format!("{e:#}"))?;
    }
    // Recorded as looked at under this chunker, so it is not listed again.
    engine
        .keep_chunks_of_older_chunker(key)
        .await
        .map_err(|e| format!("{e:#}"))?;
    Ok(Some(Unread::ScanKept))
}

/// Whether the file `key`, stamped `stamp` now, could not be brought up to
/// date under this build's chunker version and has not changed since: it is
/// not tried again until it changes.
fn failed_as_it_is(
    failures: &BTreeMap<String, HealFailure>,
    key: &str,
    stamp: Option<FileStamp>,
) -> bool {
    failures
        .get(key)
        .is_some_and(|f| stamp == Some(f.stamp) && f.chunker_version >= CHUNKER_VERSION)
}

/// Whether the file `key`, stamped `stamp` now, failed to be brought up to
/// date and has changed since: it is tried again.
fn changed_since_failure(
    failures: &BTreeMap<String, HealFailure>,
    key: &str,
    stamp: Option<FileStamp>,
) -> bool {
    stamp.is_some_and(|now| failures.get(key).is_some_and(|f| f.stamp != now))
}

/// Records how bringing the file `key` (at `path`, stamped `stamp` before
/// it was tried) up to date went, in the record of `store`: read, changed
/// and saved here, so records made by other runs in between are kept. The
/// caller holds the syncs' turn. A file that cannot be stamped is not
/// recorded: it is tried again next time. A record that cannot be saved
/// costs a try, not correctness.
fn record_heal_outcome(
    store: &ManifestStore,
    key: &str,
    path: &Path,
    stamp: Option<FileStamp>,
    outcome: Result<(), &str>,
) {
    let mut failures = store.load_heal_failures();
    let changed = match (outcome, stamp) {
        (Ok(()), _) => failures.remove(key).is_some(),
        (Err(reason), Some(stamp)) => {
            failures.insert(
                key.to_string(),
                HealFailure {
                    stamp,
                    chunker_version: CHUNKER_VERSION,
                    failure: FileFailure {
                        file: path.display().to_string(),
                        reason: reason.to_string(),
                    },
                },
            );
            true
        }
        (Err(_), None) => false,
    };
    if changed {
        if let Err(error) = store.save_heal_failures(&failures) {
            tracing::warn!(%error, "heal failures not saved");
        }
    }
}

/// Records the chunks of `key` left from an older chunker as looked at under
/// this one ([`RAGEngine::keep_chunks_of_older_chunker`]): the file could not
/// be read again (it failed, or it is gone), so nothing lists it again and
/// the scan for documents to re-chunk can stop. It is tried again once it
/// changes, as its failure record (or manifest) keeps its stamp.
async fn keep_unread(rag: &RwLock<RAGEngine>, key: &str) {
    if let Err(e) = rag.write().await.keep_chunks_of_older_chunker(key).await {
        tracing::warn!(
            source = %crate::log_safe::file(key),
            error = %crate::log_safe::scrub(&format!("{e:#}"), key),
            "chunks of a file not read again not recorded as kept"
        );
    }
}

/// Index the Library source `source_id` that is the single file `path` again
/// when its chunks are of an older index format or chunker version, or when
/// it failed to be indexed again and has changed since (folder sources are
/// brought up to date by [`sync_folder`]). Returns whether it was indexed
/// (in place included). A file that is gone is left as it is: removing a
/// source is the Library's decision. A file that cannot be indexed again
/// keeps its chunks (recorded as kept) and is recorded in `store`, so it is
/// not tried again until it changes. The caller holds the syncs' turn.
pub async fn upgrade_file_source(
    path: &str,
    source_id: &str,
    rag: &RwLock<RAGEngine>,
    store: &ManifestStore,
) -> Result<bool, String> {
    if !rag.read().await.has_search_models() {
        return Err(SearchModelsMissing.to_string());
    }
    let file = canonical_path(Path::new(path));
    if !file.is_file() {
        return Ok(false);
    }
    let key = normalize_source_path(&file);
    let stamp = FileStamp::of_file(&file);
    let failures = store.load_heal_failures();
    let changed = changed_since_failure(&failures, &key, stamp);
    let format_stale = stale_files(rag, source_id).await?.contains(&key);
    let rechunk = changed || rechunk_files(rag, source_id).await?.contains(&key);
    if !format_stale && !rechunk {
        return Ok(false);
    }
    if failed_as_it_is(&failures, &key, stamp) {
        return Ok(false);
    }
    let outcome =
        match bring_up_to_date_unread(rag, &key, &file, format_stale, rechunk, changed).await {
            Ok(Some(Unread::InPlace)) => Ok(true),
            Ok(Some(Unread::ScanKept)) => Ok(false),
            Ok(None) => crate::indexing::index_single_file(path, source_id, rag, None)
                .await
                .map(|_| true),
            Err(reason) => Err(reason),
        };
    record_heal_outcome(
        store,
        &key,
        &file,
        stamp,
        outcome.as_ref().map(|_| ()).map_err(String::as_str),
    );
    if outcome.is_err() {
        keep_unread(rag, &key).await;
    }
    let indexed = outcome?;
    if indexed {
        tracing::info!(
            source_id,
            file = %crate::log_safe::file(&path),
            "file source indexed again in the current format"
        );
    }
    Ok(indexed)
}

/// Chunk metadata a file was indexed with by its caller (not read from the
/// file, not about one chunk): kept when the file is indexed again by
/// [`upgrade_unowned`].
const DOCUMENT_KEYS: [&str; 17] = [
    "space_id",
    "title",
    // A paper from Zotero (`connectors::zotero::record::about`).
    "authors",
    "year",
    "doi",
    "tags",
    "citation_key",
    "zotero_item",
    "display_path",
    "doc_type",
    "file_name",
    "filename",
    "file_type",
    "file_extension",
    "file_size_mb",
    "uploaded_at",
    "indexed_at",
];

/// What [`upgrade_unowned`] did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct UpgradeReport {
    /// Documents brought to the current format from their stored chunks.
    pub in_place: usize,
    /// Documents indexed again from their files.
    pub reindexed: usize,
    /// Scans of an older chunker version whose chunks were kept: re-chunking
    /// them would read them with OCR again. They stay searchable.
    pub scans_kept: usize,
    /// Documents left as they are: their chunks cannot be remade without the
    /// file, and the file is gone. They stay searchable, recorded as kept.
    pub left: Vec<String>,
    /// Files that could not be indexed again, this run or before and
    /// unchanged since. They keep their chunks.
    pub failed: Vec<FileFailure>,
}

/// How [`upgrade_unowned`] brought one document up to date.
enum Upgraded {
    InPlace,
    Reindexed,
    ScanKept,
    Left,
}

/// Brings the document of `source` (indexed outside the Library's sources)
/// up to date: from its stored chunks where they allow it, else from its file
/// with the metadata it was indexed with.
async fn upgrade_one_unowned(
    rag: &RwLock<RAGEngine>,
    source: &str,
    format_stale: bool,
    rechunk: bool,
    changed_since_failure: bool,
) -> Result<Upgraded, String> {
    let path = Path::new(source);
    match bring_up_to_date_unread(
        rag,
        source,
        path,
        format_stale,
        rechunk,
        changed_since_failure,
    )
    .await?
    {
        Some(Unread::InPlace) => return Ok(Upgraded::InPlace),
        Some(Unread::ScanKept) => return Ok(Upgraded::ScanKept),
        None => {}
    }
    if !path.is_file() {
        tracing::warn!(
            source = %crate::log_safe::file(source),
            "indexed in an older format and its file is gone: left as it is"
        );
        return Ok(Upgraded::Left);
    }
    let metadata = rag
        .read()
        .await
        .document_metadata(source)
        .await
        .map_err(|e| format!("{e:#}"))?
        .into_iter()
        .filter(|(key, _)| DOCUMENT_KEYS.contains(&key.as_str()))
        .collect();
    crate::indexing::index_file(rag, path, metadata).await?;
    Ok(Upgraded::Reindexed)
}

/// One document [`upgrade_unowned_in_turns`] brings up to date.
struct UnownedDocument {
    source: String,
    /// The source it belonged to when it was listed.
    space_id: String,
    format_stale: bool,
    rechunk: bool,
    /// It failed before and has changed since: it is read, never kept.
    changed: bool,
    /// A `scheme://` source no indexer here reads again (not a calendar
    /// item): its chunks are recorded as kept, so it does not stay listed.
    foreign: bool,
}

/// Brings the documents of an older index format or chunker version that no
/// Library source owns up to date: files indexed outside the Library's
/// sources, such as files added in a chat. `owned` are the Library's source
/// ids (their files are upgraded by [`sync_folder`] and
/// [`upgrade_file_source`]); calendar items are upgraded by their own
/// indexer. A document of an older format only is upgraded in place where
/// its chunks allow it (no parsing, no OCR, ids kept); others are indexed
/// again from their file with the metadata they were indexed with. One whose
/// file is gone is left as it is and reported; one that fails is reported
/// and recorded in `store`, and the others go on. Both keep their chunks,
/// recorded as kept ([`RAGEngine::keep_chunks_of_older_chunker`]), so the
/// next run does not list them again; a failed one is tried again once it
/// changes. The caller holds the syncs' turn; [`upgrade_unowned_in_turns`]
/// takes it for one document at a time.
pub async fn upgrade_unowned(
    rag: &RwLock<RAGEngine>,
    owned: &BTreeSet<String>,
    store: &ManifestStore,
) -> Result<UpgradeReport, String> {
    upgrade_unowned_in_turns(rag, owned, store, || async {}).await
}

/// [`upgrade_unowned`], taking a turn (`turn`, held while one document is
/// brought up to date) for each document and giving it back before the
/// next, so a removal of a Library source or a folder sync waits for one
/// document at most, and a pause (when `turn` waits for the resume) holds the
/// rest back. A document whose chunks went meanwhile (removed with their
/// folder) or now belong to another source is left alone. The record of
/// failures is read and saved within each turn.
pub async fn upgrade_unowned_in_turns<F, G>(
    rag: &RwLock<RAGEngine>,
    owned: &BTreeSet<String>,
    store: &ManifestStore,
    turn: impl Fn() -> F,
) -> Result<UpgradeReport, String>
where
    F: std::future::Future<Output = G>,
{
    if !rag.read().await.has_search_models() {
        return Err(SearchModelsMissing.to_string());
    }
    let (stale, rechunk) = {
        let engine = rag.read().await;
        let stale = engine.stale_sources().await.map_err(|e| format!("{e:#}"))?;
        let rechunk = engine
            .rechunk_sources()
            .await
            .map_err(|e| format!("{e:#}"))?;
        (stale, rechunk)
    };
    let format_stale: BTreeSet<String> = stale.iter().map(|row| row.source.clone()).collect();
    let to_rechunk: BTreeSet<String> = rechunk.iter().map(|row| row.source.clone()).collect();
    let mut seen = BTreeSet::new();
    let mut documents: Vec<UnownedDocument> = stale
        .into_iter()
        .chain(rechunk)
        .filter(|row| !owned.contains(&row.space_id) && !row.source.starts_with("calendar://"))
        .filter(|row| seen.insert(row.source.clone()))
        .map(|row| UnownedDocument {
            changed: false,
            foreign: row.source.contains("://"),
            format_stale: format_stale.contains(&row.source),
            rechunk: to_rechunk.contains(&row.source),
            source: row.source,
            space_id: row.space_id,
        })
        .collect();
    let mut report = UpgradeReport::default();
    // Files that failed before: tried again once they changed, else reported
    // as they stand. A Library source's are its own business.
    for (source, recorded) in store.load_heal_failures() {
        if seen.contains(&source) {
            continue;
        }
        let Some(stamp) = FileStamp::of_file(Path::new(&source)) else {
            continue;
        };
        let owner = rag
            .read()
            .await
            .source_owner(&source)
            .await
            .map_err(|e| format!("{e:#}"))?;
        let Some(space_id) = owner.filter(|space| !owned.contains(space)) else {
            continue;
        };
        if stamp == recorded.stamp {
            report.failed.push(recorded.failure);
            continue;
        }
        seen.insert(source.clone());
        documents.push(UnownedDocument {
            format_stale: format_stale.contains(&source),
            rechunk: true,
            changed: true,
            foreign: false,
            source,
            space_id,
        });
    }
    for document in documents {
        let _turn = turn().await;
        let source = document.source;
        let owner = rag
            .read()
            .await
            .source_owner(&source)
            .await
            .map_err(|e| format!("{e:#}"))?;
        if owner.as_deref() != Some(document.space_id.as_str()) {
            continue;
        }
        if document.foreign {
            keep_unread(rag, &source).await;
            continue;
        }
        let path = PathBuf::from(&source);
        let stamp = FileStamp::of_file(&path);
        let failures = store.load_heal_failures();
        if failed_as_it_is(&failures, &source, stamp) {
            if let Some(recorded) = failures.get(&source) {
                report.failed.push(recorded.failure.clone());
            }
            continue;
        }
        // Listed as outdated, it may have failed before and changed since too.
        let changed = document.changed || changed_since_failure(&failures, &source, stamp);
        let outcome = upgrade_one_unowned(
            rag,
            &source,
            document.format_stale,
            document.rechunk,
            changed,
        )
        .await;
        record_heal_outcome(
            store,
            &source,
            &path,
            stamp,
            outcome.as_ref().map(|_| ()).map_err(String::as_str),
        );
        if matches!(outcome, Ok(Upgraded::Left) | Err(_)) {
            keep_unread(rag, &source).await;
        }
        match outcome {
            Ok(Upgraded::InPlace) => report.in_place += 1,
            Ok(Upgraded::Reindexed) => report.reindexed += 1,
            Ok(Upgraded::ScanKept) => report.scans_kept += 1,
            Ok(Upgraded::Left) => report.left.push(source),
            Err(reason) => {
                tracing::warn!(
                    source = %crate::log_safe::file(&source),
                    reason = %crate::log_safe::scrub(&reason, &source),
                    "document outside the Library not brought up to date; it keeps its chunks"
                );
                report.failed.push(FileFailure {
                    file: path.display().to_string(),
                    reason,
                });
            }
        }
    }
    // Records of files that are gone are dropped with them, in a turn of
    // their own: other runs record their failures in theirs.
    {
        let _turn = turn().await;
        let mut failures = store.load_heal_failures();
        let before = failures.len();
        failures.retain(|key, _| Path::new(key).is_file());
        if failures.len() != before {
            if let Err(error) = store.save_heal_failures(&failures) {
                tracing::warn!(%error, "heal failures not saved");
            }
        }
    }
    if report.in_place
        + report.reindexed
        + report.scans_kept
        + report.left.len()
        + report.failed.len()
        > 0
    {
        tracing::info!(
            in_place = report.in_place,
            reindexed = report.reindexed,
            scans_kept = report.scans_kept,
            left = report.left.len(),
            failed = report.failed.len(),
            "documents outside the Library's sources brought to the current index format"
        );
    }
    Ok(report)
}

/// A file indexed by OCR before the OCR engine was recorded with its chunks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacyScan {
    /// The file (its index identity, a path).
    pub source: String,
    /// The Library source it belongs to (empty for files outside the Library).
    pub space_id: String,
    /// The metadata it was indexed with by its caller, to index it again with.
    pub metadata: std::collections::HashMap<String, String>,
}

/// Scans indexed before the OCR engine was recorded with their chunks: then
/// every scan was read with the system OCR, since there was no scan reader.
/// They are files whose chunks name no OCR engine and that the parser reads
/// with OCR (images, and PDFs without a text layer, checked on disk). A scan
/// whose chunks name the system OCR was read with it on purpose (JBIG2 or
/// JPEG 2000 images) or is recorded for reading again; those are not listed.
/// Files that are gone are skipped; `scheme://` sources are not files.
pub async fn legacy_ocr_scans(rag: &RwLock<RAGEngine>) -> Result<Vec<LegacyScan>, String> {
    let rows = rag
        .read()
        .await
        .documents_without_ocr_engine()
        .await
        .map_err(|e| format!("{e:#}"))?;
    let mut scans = Vec::new();
    for row in rows {
        if row.source.contains("://") {
            continue;
        }
        let path = PathBuf::from(&row.source);
        let check = path.clone();
        let needs_ocr = tokio::task::spawn_blocking(move || {
            check.is_file() && crate::processing::parser::needs_ocr(&check)
        })
        .await
        .map_err(|e| format!("Checking {} failed: {e}", row.source))?;
        if !needs_ocr {
            continue;
        }
        let metadata = rag
            .read()
            .await
            .document_metadata(&row.source)
            .await
            .map_err(|e| format!("{e:#}"))?
            .into_iter()
            .filter(|(key, _)| DOCUMENT_KEYS.contains(&key.as_str()))
            .collect();
        scans.push(LegacyScan {
            source: row.source,
            space_id: row.space_id,
            metadata,
        });
    }
    Ok(scans)
}

/// Bring the index of `source_id` in step with `folder`. The folder must
/// exist: a folder that is missing (an unplugged drive) changes nothing.
/// What the scan could not read is reported and left as it is: its files are
/// neither removed from the index nor forgotten by the manifest.
/// `stop` is asked before each file; when it says so the sync ends early with
/// its progress saved, and the next sync continues from there.
pub async fn sync_folder(
    folder: &str,
    source_id: &str,
    store: &ManifestStore,
    rag: &RwLock<RAGEngine>,
    stop: impl Fn() -> bool,
) -> Result<SyncReport, String> {
    sync_folder_with_progress(folder, source_id, store, rag, stop, |_, _| {}).await
}

/// [`sync_folder`], telling `progress` (files done, files in all) how far it
/// is through the unchanged files it reads and chunks again for this build's
/// chunker version: once before the first and after each. Not called when
/// there are none.
pub async fn sync_folder_with_progress(
    folder: &str,
    source_id: &str,
    store: &ManifestStore,
    rag: &RwLock<RAGEngine>,
    stop: impl Fn() -> bool,
    progress: impl Fn(usize, usize),
) -> Result<SyncReport, String> {
    sync_folder_scanned(folder, source_id, store, rag, stop, progress, |root| {
        scan_folder_checked(&root)
    })
    .await
}

/// How one file of a sync's plan went.
enum Synced {
    /// Indexed: read again, or upgraded in place.
    Indexed,
    /// A scan whose chunks were kept ([`Unread::ScanKept`]).
    ScanKept,
}

/// [`sync_folder_with_progress`] with the folder scanned by `scan` (on a
/// blocking thread).
async fn sync_folder_scanned(
    folder: &str,
    source_id: &str,
    store: &ManifestStore,
    rag: &RwLock<RAGEngine>,
    stop: impl Fn() -> bool,
    progress: impl Fn(usize, usize),
    scan: impl FnOnce(PathBuf) -> FolderScan + Send + 'static,
) -> Result<SyncReport, String> {
    if !rag.read().await.has_search_models() {
        return Err(SearchModelsMissing.to_string());
    }
    let root = canonical_path(Path::new(folder));
    if !root.is_dir() {
        return Err(format!("{folder} is not available"));
    }
    let scanned = tokio::task::spawn_blocking({
        let root = root.clone();
        move || scan(root)
    })
    .await
    .map_err(|e| format!("Scanning {folder} failed: {e}"))?;
    let on_disk = &scanned.files;
    let (known, mut failures, mut versions, reports_added, mut reread, mut pending) =
        match store.load(source_id) {
            Some(manifest) => (
                manifest.files,
                manifest.failures,
                manifest.chunker_versions,
                manifest.added_baseline,
                manifest.reread,
                manifest.pending_added,
            ),
            // No manifest: this sync is the folder's baseline.
            None => (
                known_from_index(rag, source_id, on_disk).await?,
                BTreeMap::new(),
                BTreeMap::new(),
                false,
                BTreeSet::new(),
                Vec::new(),
            ),
        };
    // Files found by an earlier sync whose report was not delivered, still on
    // disk.
    pending.retain(|path| on_disk.contains_key(&normalize_source_path(Path::new(path))));
    // Files the folder did not have before this sync: never indexed, never
    // failed, not dropped to be read again.
    let new_keys: BTreeSet<String> = if reports_added {
        on_disk
            .keys()
            .filter(|key| !known.contains_key(*key) && !failures.contains_key(*key))
            .filter(|key| !reread.contains(*key))
            .cloned()
            .collect()
    } else {
        BTreeSet::new()
    };
    let unchanged_on_disk = |key: &String| {
        known
            .get(key)
            .is_some_and(|stamp| on_disk.get(key).is_some_and(|(_, now)| now == stamp))
    };

    // Unchanged files last indexed (or tried) under an older chunker version:
    // read and chunked again (`heal`) when their chunks are of an older
    // chunker, when they have none (an older chunker made none, or they
    // failed), or when they failed (this is their one more try). Those whose
    // chunks are of this build's chunker already only get their version.
    let older: Vec<String> = on_disk
        .keys()
        .filter(|key| unchanged_on_disk(*key))
        .filter(|key| versions.get(*key).is_none_or(|v| *v < CHUNKER_VERSION))
        .cloned()
        .collect();
    let mut heal: BTreeSet<String> = BTreeSet::new();
    if !older.is_empty() {
        let (with_chunks, rechunk) = {
            let engine = rag.read().await;
            let with_chunks: BTreeSet<String> = engine
                .document_sources()
                .await
                .map_err(|e| format!("{e:#}"))?
                .into_iter()
                .map(|row| row.source)
                .collect();
            let rechunk: BTreeSet<String> = engine
                .rechunk_sources()
                .await
                .map_err(|e| format!("{e:#}"))?
                .into_iter()
                .map(|row| row.source)
                .collect();
            (with_chunks, rechunk)
        };
        for key in older {
            if failures.contains_key(&key) || !with_chunks.contains(&key) || rechunk.contains(&key)
            {
                heal.insert(key);
            } else {
                versions.insert(key, CHUNKER_VERSION);
            }
        }
    }
    // Files of an older index format, but not those that already failed to
    // be indexed again under this chunker version and are unchanged since:
    // they keep their chunks until they change.
    let format_stale: BTreeSet<String> = stale_files(rag, source_id)
        .await?
        .into_iter()
        .filter(|key| {
            !(failures.contains_key(key)
                && unchanged_on_disk(key)
                && versions.get(key).is_some_and(|v| *v >= CHUNKER_VERSION))
        })
        .collect();
    let redo: BTreeSet<String> = heal.union(&format_stale).cloned().collect();
    let plan = plan_for_scan(&known, &scanned, &redo);
    // A file that appears with the stamp of one that disappeared was moved or
    // renamed, not added.
    let mut removed_stamps: Vec<FileStamp> = plan
        .remove
        .iter()
        .filter_map(|key| known.get(key).copied())
        .collect();
    // Kept: files on disk, and files in what could not be read.
    let kept = |key: &String| on_disk.contains_key(key) || scanned.is_unreadable(key);
    let mut files: BTreeMap<String, FileStamp> =
        known.into_iter().filter(|(key, _)| kept(key)).collect();
    failures.retain(|key, _| kept(key));
    versions.retain(|key, _| kept(key));
    reread.retain(|key| kept(key));
    let unread: BTreeSet<&String> = files
        .keys()
        .chain(failures.keys())
        .filter(|key| !on_disk.contains_key(*key))
        .collect();
    let mut report = SyncReport {
        files: on_disk.len() + unread.len(),
        unreadable: scanned.unreadable.values().cloned().collect(),
        ..SyncReport::default()
    };

    let folder_name = root.display().to_string();
    // Progress is saved after every file, so a sync that is interrupted (the
    // app closed, a crash) resumes where it stopped instead of starting over.
    let save = |files: &BTreeMap<String, FileStamp>,
                failures: &BTreeMap<String, FileFailure>,
                versions: &BTreeMap<String, u32>,
                reread: &BTreeSet<String>,
                pending: &[String],
                added_baseline: bool| {
        store.save(
            source_id,
            &ManifestRef {
                folder: &folder_name,
                files,
                failures,
                chunker_versions: versions,
                added_baseline,
                reread,
                pending_added: pending,
            },
        )
    };
    let mut stopped = false;
    for key in &plan.remove {
        if stop() {
            stopped = true;
            break;
        }
        let deleted = rag
            .write()
            .await
            .delete_by_source(key)
            .await
            .map_err(|e| format!("{e:#}"))?;
        // A file that never indexed (it failed) had nothing to remove.
        if deleted > 0 {
            report.removed += 1;
        }
        save(
            &files,
            &failures,
            &versions,
            &reread,
            &pending,
            reports_added,
        )?;
    }
    let heal_total = heal.len();
    let mut heal_done = 0;
    if heal_total > 0 && !stopped {
        progress(heal_done, heal_total);
    }
    for path in &plan.index {
        if stopped || stop() {
            stopped = true;
            break;
        }
        let key = normalize_source_path(path);
        let unchanged = files.get(&key).is_some_and(|stamp| {
            on_disk
                .get(&key)
                .is_some_and(|(_, on_disk)| on_disk == stamp)
        });
        let healing = heal.contains(&key);
        // A failed file is read again in full: it has no chunks to keep.
        let unread = if unchanged && !failures.contains_key(&key) {
            // A file changed since it failed is not unchanged: it never gets here.
            bring_up_to_date_unread(rag, &key, path, format_stale.contains(&key), healing, false)
                .await
        } else {
            Ok(None)
        };
        let synced = match unread {
            Ok(Some(Unread::InPlace)) => Ok(Synced::Indexed),
            Ok(Some(Unread::ScanKept)) => Ok(Synced::ScanKept),
            Ok(None) => crate::indexing::process_file_with_options(path, source_id, rag, None)
                .await
                .map(|_| Synced::Indexed),
            Err(reason) => Err(reason),
        };
        match synced {
            Ok(Synced::Indexed) => {
                report.indexed += 1;
                if healing {
                    report.rechunked += 1;
                }
                failures.remove(&key);
                if new_keys.contains(&key) {
                    let moved = on_disk.get(&key).and_then(|(_, stamp)| {
                        removed_stamps.iter().position(|removed| removed == stamp)
                    });
                    match moved {
                        Some(at) => {
                            removed_stamps.swap_remove(at);
                        }
                        None => {
                            let shown = path.display().to_string();
                            if !pending.contains(&shown) {
                                pending.push(shown);
                            }
                        }
                    }
                }
            }
            Ok(Synced::ScanKept) => {
                report.scans_kept += 1;
                failures.remove(&key);
            }
            Err(reason) => {
                let file = path.display().to_string();
                if failures
                    .insert(key.clone(), FileFailure { file, reason })
                    .is_none()
                {
                    report.new_failures += 1;
                }
                // Its chunks of an older chunker, if any, stay, recorded as
                // kept; it is tried again once it changes (its stamp).
                if healing {
                    keep_unread(rag, &key).await;
                }
            }
        }
        // Tried under this build's chunker: not tried again for it, unless it changes.
        versions.insert(key.clone(), CHUNKER_VERSION);
        // The stamp from before indexing: a change made meanwhile is seen next time.
        reread.remove(&key);
        if let Some((_, stamp)) = on_disk.get(&key) {
            files.insert(key, *stamp);
        }
        save(
            &files,
            &failures,
            &versions,
            &reread,
            &pending,
            reports_added,
        )?;
        if healing {
            heal_done += 1;
            progress(heal_done, heal_total);
        }
    }
    report.failures = failures.values().cloned().collect();
    report.added = pending.iter().take(MAX_ADDED).cloned().collect();
    report.added_more = pending.len().saturating_sub(MAX_ADDED);
    // A sync that went through to the end has done the folder's baseline.
    save(
        &files,
        &failures,
        &versions,
        &reread,
        &pending,
        reports_added || !stopped,
    )?;
    if report.indexed + report.removed + report.scans_kept > 0 || !report.unreadable.is_empty() {
        tracing::info!(
            source_id,
            indexed = report.indexed,
            rechunked = report.rechunked,
            scans_kept = report.scans_kept,
            removed = report.removed,
            failed = report.failures.len(),
            unreadable = report.unreadable.len(),
            "folder synced"
        );
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn stamp(modified_ms: u64, size: u64) -> FileStamp {
        FileStamp { modified_ms, size }
    }

    #[test]
    fn temporary_and_lock_files_are_not_indexed() {
        for name in [
            "~$report.docx",
            "draft.tmp",
            "paper.pdf.part",
            "paper.pdf.crdownload",
            ".~lock.notes.odt#",
            "notes.TMP",
        ] {
            assert!(!is_indexable(Path::new(name)), "{name}");
        }
        for name in ["report.docx", "paper.pdf", "notes.md", "tmp.md", "part.txt"] {
            assert!(is_indexable(Path::new(name)), "{name}");
        }
        assert!(!is_indexable(Path::new("binary.exe")));
    }

    /// Every file a folder holds and does not index is listed with why; a hidden
    /// folder once, for everything in it.
    #[test]
    fn skipped_files_say_why_each_is_not_indexed() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join(".git/objects")).unwrap();
        std::fs::write(root.join(".git/objects/a1"), "x").unwrap();
        std::fs::write(root.join(".git/HEAD"), "x").unwrap();
        std::fs::create_dir_all(root.join(".cache")).unwrap();
        std::fs::write(root.join(".cache/blob"), "x").unwrap();
        for (name, body) in [
            ("notes.md", "# Notes"),
            ("photo.heic", "x"),
            ("Makefile", "all:"),
            ("prod.env", "KEY=1"),
            (".env", "KEY=1"),
            ("server.pem", "x"),
            ("~$report.docx", "x"),
            (".gitignore", "target"),
        ] {
            std::fs::write(root.join(name), body).unwrap();
        }
        let skipped = skipped_files(root);
        let by_name: BTreeMap<String, (SkipKind, String)> = skipped
            .files
            .iter()
            .map(|f| {
                let name = Path::new(&f.file)
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned();
                (name, (f.kind, f.reason.clone()))
            })
            .collect();
        assert_eq!(skipped.total, 9, "{by_name:#?}");
        assert_eq!(skipped.total, skipped.files.len());
        assert!(!by_name.contains_key("notes.md"));
        let kind = |name: &str| by_name[name].0;
        assert_eq!(kind("photo.heic"), SkipKind::Unsupported);
        assert_eq!(
            by_name["photo.heic"].1,
            "Not supported: Shodh does not read .heic files"
        );
        assert_eq!(kind("Makefile"), SkipKind::Unsupported);
        assert_eq!(kind("prod.env"), SkipKind::Secret);
        assert_eq!(kind(".env"), SkipKind::Secret);
        assert_eq!(kind("server.pem"), SkipKind::Secret);
        assert!(by_name["server.pem"].1.starts_with("Kept back: "));
        assert_eq!(kind("~$report.docx"), SkipKind::Temporary);
        assert_eq!(kind(".gitignore"), SkipKind::Hidden);
        // A folder that holds a repository's settings is kept back (renaming it is
        // not the advice), once, not its files; an ordinary hidden folder is hidden.
        assert_eq!(kind(".git"), SkipKind::Secret);
        assert!(by_name[".git"].1.starts_with("Kept back: "));
        assert_eq!(kind(".cache"), SkipKind::Hidden);
        assert!(!by_name.contains_key("HEAD") && !by_name.contains_key("a1"));
        // Counted by kind.
        assert_eq!(
            skipped.counts,
            SkipCounts {
                secret: 4,
                unsupported: 2,
                hidden: 2,
                temporary: 1
            }
        );
        assert!(!skipped.partial);
        // Nothing is both indexed and skipped.
        for file in &skipped.files {
            assert!(!is_indexable(Path::new(&file.file)), "{}", file.file);
        }
    }

    /// A linked folder's skipped files are read over the whole folder its manifest
    /// records, with its failures counted, and kept until the manifest is saved
    /// again; a folder no source links is not listed at all.
    #[test]
    fn a_sources_skipped_files_are_its_linked_folders_and_kept_until_it_syncs() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("linked");
        std::fs::create_dir_all(root.join("deep/er")).unwrap();
        std::fs::write(root.join("deep/er/photo.heic"), "x").unwrap();
        std::fs::write(root.join("notes.md"), "# Notes").unwrap();
        let store = ManifestStore::in_dir(dir.path().join("sync"));
        let failures = BTreeMap::from([(
            "c:/linked/broken.pdf".to_string(),
            FileFailure {
                file: "broken.pdf".into(),
                reason: "damaged".into(),
            },
        )]);
        let save = |failures: &BTreeMap<String, FileFailure>| {
            store
                .save(
                    "src-1",
                    &ManifestRef {
                        folder: &root.display().to_string(),
                        files: &BTreeMap::new(),
                        failures,
                        chunker_versions: &BTreeMap::new(),
                        added_baseline: true,
                        reread: &BTreeSet::new(),
                        pending_added: &[],
                    },
                )
                .unwrap();
        };
        save(&failures);
        let first = store.skipped_of_source("src-1").unwrap();
        assert_eq!(first.total, 1);
        assert_eq!(first.counts.unsupported, 1);
        assert_eq!(first.failed, 1);
        assert_eq!(store.skipped_of_folder(&root), Some(first.clone()));
        // Not walked again until the manifest is saved again.
        std::fs::write(root.join("song.flac"), "x").unwrap();
        assert_eq!(store.skipped_of_source("src-1"), Some(first));
        save(&BTreeMap::new());
        let after = store.skipped_of_source("src-1").unwrap();
        assert_eq!((after.total, after.failed), (2, 0));
        // Only the folders the Library lists.
        assert_eq!(store.skipped_of_folder(dir.path()), None);
        assert_eq!(store.skipped_of_source("no-such-source"), None);
    }

    /// Environment files, keys and credential files planted in a linked folder are not
    /// in its scan, so they are never indexed; one indexed before this rule (in the
    /// folder's manifest) is removed by the next sync.
    #[test]
    fn secret_files_are_never_indexed_and_ones_indexed_before_are_removed() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("deploy")).unwrap();
        let planted = [
            "config.env",
            "prod.env",
            "secrets.yaml",
            "credentials.json",
            "auth.json",
            "deploy/server.pem",
            "deploy/id_rsa",
            "deploy/kubeconfig",
        ];
        for name in planted {
            std::fs::write(root.join(name), "API_KEY=sk-ant-api03-planted\n").unwrap();
        }
        // Hidden ones are skipped with everything hidden.
        for name in [".env", ".env.local", ".npmrc", ".pgpass"] {
            std::fs::write(root.join(name), "TOKEN=planted\n").unwrap();
        }
        std::fs::write(root.join("notes.md"), "# Notes\n").unwrap();
        std::fs::write(root.join("settings.yaml"), "theme: dark\n").unwrap();

        let scan = scan_folder_checked(root);
        let names: BTreeSet<String> = scan
            .files
            .values()
            .map(|(path, _)| path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            names,
            BTreeSet::from(["notes.md".to_string(), "settings.yaml".to_string()])
        );
        for name in planted {
            assert!(!is_indexable(&root.join(name)), "{name}");
        }

        // A `.env`-style file and a credential file the index already holds.
        let key = |name: &str| normalize_source_path(&canonical_path(&root.join(name)));
        let known = BTreeMap::from([
            (key("notes.md"), scan.files[&key("notes.md")].1),
            (key("prod.env"), stamp(1, 30)),
            (key("credentials.json"), stamp(1, 30)),
        ]);
        let planned = plan_for_scan(&known, &scan, &BTreeSet::new());
        let mut removed = planned.remove.clone();
        removed.sort();
        let mut expected = vec![key("credentials.json"), key("prod.env")];
        expected.sort();
        assert_eq!(removed, expected);
        assert!(planned
            .index
            .iter()
            .all(|p| p.file_name().unwrap() == "settings.yaml"));
    }

    #[test]
    fn the_plan_indexes_new_and_changed_files_and_removes_missing_ones() {
        let known = BTreeMap::from([
            ("a".to_string(), stamp(1, 10)),
            ("b".to_string(), stamp(1, 10)),
            ("c".to_string(), stamp(1, 10)),
        ]);
        let on_disk = BTreeMap::from([
            ("a".to_string(), (PathBuf::from("A"), stamp(1, 10))),
            ("b".to_string(), (PathBuf::from("B"), stamp(2, 10))),
            ("d".to_string(), (PathBuf::from("D"), stamp(1, 5))),
        ]);
        assert_eq!(
            plan(&known, &on_disk, &BTreeSet::new()),
            SyncPlan {
                index: vec![PathBuf::from("B"), PathBuf::from("D")],
                remove: vec!["c".to_string()],
            }
        );
        // A size change alone counts as a change.
        let resized = BTreeMap::from([("a".to_string(), (PathBuf::from("A"), stamp(1, 11)))]);
        assert_eq!(
            plan(&known, &resized, &BTreeSet::new()).index,
            vec![PathBuf::from("A")]
        );
        // An unchanged file of an older index format is indexed again; one
        // that is gone is only removed.
        let stale = BTreeSet::from(["a".to_string(), "c".to_string()]);
        assert_eq!(
            plan(&known, &on_disk, &stale),
            SyncPlan {
                index: vec![PathBuf::from("A"), PathBuf::from("B"), PathBuf::from("D")],
                remove: vec!["c".to_string()],
            }
        );
    }

    fn unreadable(path: &str) -> FileFailure {
        FileFailure {
            file: path.to_string(),
            reason: "Access is denied.".to_string(),
        }
    }

    #[test]
    fn nothing_in_what_could_not_be_read_is_removed() {
        let known = BTreeMap::from([
            ("c:/papers/a.pdf".to_string(), stamp(1, 10)),
            ("c:/papers/private/b.pdf".to_string(), stamp(1, 10)),
            ("c:/papers/private/deep/c.pdf".to_string(), stamp(1, 10)),
            ("c:/papers/private 2/d.pdf".to_string(), stamp(1, 10)),
            ("c:/papers/locked.pdf".to_string(), stamp(1, 10)),
            ("c:/papers/gone.pdf".to_string(), stamp(1, 10)),
        ]);
        let scan = FolderScan {
            files: BTreeMap::from([(
                "c:/papers/a.pdf".to_string(),
                (PathBuf::from("A"), stamp(1, 10)),
            )]),
            unreadable: BTreeMap::from([
                (
                    "c:/papers/private".to_string(),
                    unreadable("C:/papers/private"),
                ),
                (
                    "c:/papers/locked.pdf".to_string(),
                    unreadable("C:/papers/locked.pdf"),
                ),
            ]),
        };
        // Only what is known to be gone goes: "private 2" is another folder.
        assert_eq!(
            plan_for_scan(&known, &scan, &BTreeSet::new()),
            SyncPlan {
                index: Vec::new(),
                remove: vec![
                    "c:/papers/gone.pdf".to_string(),
                    "c:/papers/private 2/d.pdf".to_string(),
                ],
            }
        );
        assert!(scan.is_unreadable("c:/papers/private/deep/c.pdf"));
        assert!(!scan.is_unreadable("c:/papers/private 2/d.pdf"));
        assert!(!scan.is_unreadable("c:/papers/privatex.pdf"));
        // A folder at a drive's root covers what is below it.
        let root = FolderScan {
            unreadable: BTreeMap::from([("d:/".to_string(), unreadable("D:/"))]),
            ..FolderScan::default()
        };
        assert!(root.is_unreadable("d:/papers/a.pdf"));
        assert!(!root.is_unreadable("e:/papers/a.pdf"));
    }

    /// A subfolder that cannot be read (permissions, a share that dropped)
    /// is not taken as deleted: its files keep their chunks and their
    /// manifest entries, and the sync reports it. The walk's error is
    /// simulated: the scan finds the folder as a walk that could not open
    /// it does.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_unreadable_subfolder_is_not_taken_as_deleted() {
        let dir = tempfile::tempdir().expect("temp dir");
        let rag = engine(dir.path()).await;
        let store = ManifestStore::in_dir(dir.path().join("sync"));
        let folder = dir.path().join("papers");
        std::fs::create_dir_all(folder.join("private")).expect("folder");
        std::fs::write(
            folder.join("lease.txt"),
            "The lease notice period is sixty days for either party. Rent is reviewed every spring, and the landlord repairs the roof and the heating when they fail.",
        )
        .expect("file");
        std::fs::write(
            folder.join("private").join("parking.md"),
            "Visitors park on the street; residents use the garage below the courtyard, and bicycles are kept in the shed next to the main entrance of the building.",
        )
        .expect("file");
        let folder_text = folder.display().to_string();
        let first = sync_folder(&folder_text, "s1", &store, &rag, || false)
            .await
            .expect("sync");
        assert_eq!((first.indexed, first.files), (2, 2), "{first:?}");

        let private = canonical_path(&folder.join("private"));
        let private_key = normalize_source_path(&private);
        let unreadable_scan = move |root: PathBuf| {
            let mut scan = scan_folder_checked(&root);
            scan.files.retain(|key, _| !is_within(key, &private_key));
            scan.unreadable.insert(
                private_key.clone(),
                FileFailure {
                    file: private.display().to_string(),
                    reason: "Access is denied. (os error 5)".to_string(),
                },
            );
            scan
        };
        let blocked = sync_folder_scanned(
            &folder_text,
            "s1",
            &store,
            &rag,
            || false,
            |_, _| {},
            unreadable_scan.clone(),
        )
        .await
        .expect("sync");
        assert_eq!((blocked.indexed, blocked.removed), (0, 0), "{blocked:?}");
        assert_eq!(blocked.files, 2, "the unread file still counts");
        assert_eq!(blocked.unreadable.len(), 1);
        assert!(blocked.unreadable[0].file.ends_with("private"));
        assert_eq!(
            indexed(&rag, "s1").await.keys().collect::<Vec<_>>(),
            ["lease.txt", "parking.md"]
        );

        // Kept in the manifest too: readable again and unchanged, nothing to do.
        let again = sync_folder_scanned(
            &folder_text,
            "s1",
            &store,
            &rag,
            || false,
            |_, _| {},
            unreadable_scan,
        )
        .await
        .expect("sync");
        assert_eq!((again.indexed, again.removed), (0, 0));
        let readable = sync_folder(&folder_text, "s1", &store, &rag, || false)
            .await
            .expect("sync");
        assert_eq!(
            (
                readable.indexed,
                readable.removed,
                readable.unreadable.len()
            ),
            (0, 0, 0),
            "{readable:?}"
        );
    }

    async fn engine(dir: &Path) -> Arc<RwLock<RAGEngine>> {
        let mut config = crate::config::RAGConfig::default();
        config.data_dir = dir.join("data");
        config.embedding.model_dir = dir.join("models");
        config.embedding.use_e5 = false;
        config.embedding.dimension = crate::statements::testing::DIM;
        config.search.min_score_threshold = 0.0;
        let mut engine = RAGEngine::new(config).await.expect("engine");
        engine
            .attach_search_models(crate::rag_engine::SearchModels::from_embedder(Arc::new(
                crate::statements::testing::WordEmbedder::default(),
            )))
            .expect("models");
        Arc::new(RwLock::new(engine))
    }

    async fn indexed(rag: &RwLock<RAGEngine>, source_id: &str) -> BTreeMap<String, usize> {
        rag.read()
            .await
            .document_sources()
            .await
            .expect("sources")
            .into_iter()
            .filter(|row| row.space_id == source_id)
            .map(|row| {
                let name = row
                    .source
                    .rsplit('/')
                    .next()
                    .unwrap_or_default()
                    .to_string();
                (name, row.chunks)
            })
            .collect()
    }

    async fn texts(rag: &RwLock<RAGEngine>, query: &str) -> Vec<String> {
        rag.read()
            .await
            .search(query, 10)
            .await
            .expect("search")
            .into_iter()
            .map(|r| r.text)
            .collect()
    }

    /// Changes the file's modification time without waiting for the clock.
    fn touch(path: &Path, text: &str, offset_secs: u64) {
        std::fs::write(path, text).expect("write");
        let file = std::fs::File::options()
            .write(true)
            .open(path)
            .expect("open");
        file.set_modified(
            std::time::SystemTime::now() + std::time::Duration::from_secs(offset_secs),
        )
        .expect("mtime");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_folder_stays_in_step_with_the_index() {
        let dir = tempfile::tempdir().expect("temp dir");
        let rag = engine(dir.path()).await;
        let store = ManifestStore::in_dir(dir.path().join("sync"));
        let folder = dir.path().join("papers");
        std::fs::create_dir_all(folder.join("sub")).expect("folder");
        std::fs::write(
            folder.join("lease.txt"),
            "The lease notice period is sixty days for either party. Rent is reviewed every spring, and the landlord repairs the roof and the heating when they fail.",
        )
        .expect("file");
        std::fs::write(
            folder.join("sub").join("parking.md"),
            "Visitors park on the street; residents use the garage below the courtyard, and bicycles are kept in the shed next to the main entrance of the building.",
        )
        .expect("file");
        std::fs::write(folder.join("~$lease.docx"), "lock").expect("lock file");
        std::fs::write(folder.join("download.pdf.crdownload"), "partial").expect("partial");
        let folder_text = folder.display().to_string();

        // Indexed in full before manifests existed (the lock file and the
        // partial download are skipped, not failed): nothing to do.
        let full = crate::indexing::index_folder(
            &folder_text,
            "s1",
            &crate::indexing::IndexingOptions {
                skip_indexed: false,
                watch_changes: false,
                process_subdirs: true,
                priority: "normal".into(),
                file_types: Vec::new(),
            },
            &rag,
            &crate::indexing::IndexingState::default(),
            None,
        )
        .await
        .expect("indexed");
        assert_eq!((full.files_processed, full.failures.len()), (2, 0));
        assert_eq!(
            indexed(&rag, "s1").await.keys().collect::<Vec<_>>(),
            ["lease.txt", "parking.md"]
        );
        let first = sync_folder(&folder_text, "s1", &store, &rag, || false)
            .await
            .expect("sync");
        assert_eq!(
            first,
            SyncReport {
                files: 2,
                ..SyncReport::default()
            }
        );

        // Added, changed, deleted and renamed.
        std::fs::write(
            folder.join("rules.txt"),
            "Quiet hours begin at ten in the evening and end at seven in the morning; parties need a week of notice to the neighbours and the building manager.",
        )
        .expect("add");
        touch(
            &folder.join("lease.txt"),
            "The lease notice period is ninety days for either party. Rent is reviewed every spring, and the landlord repairs the roof and the heating when they fail.",
            60,
        );
        std::fs::rename(
            folder.join("sub").join("parking.md"),
            folder.join("sub").join("garage.md"),
        )
        .expect("rename");
        std::fs::write(folder.join("~$rules.docx"), "lock").expect("lock file");
        let second = sync_folder(&folder_text, "s1", &store, &rag, || false)
            .await
            .expect("sync");
        assert_eq!(second.indexed, 3, "{second:?}");
        assert_eq!(second.removed, 1, "{second:?}");
        assert_eq!(second.files, 3);
        // Only the new file is added: the changed one is not, and the renamed
        // one keeps its size and modification time.
        assert_eq!(second.added.len(), 1, "{second:?}");
        assert!(second.added[0].ends_with("rules.txt"), "{second:?}");
        assert_eq!(second.added_more, 0);
        // Told: the next sync does not report it again.
        store
            .acknowledge_added("s1", second.added.len() + second.added_more)
            .expect("acknowledged");
        assert_eq!(
            indexed(&rag, "s1").await.keys().collect::<Vec<_>>(),
            ["garage.md", "lease.txt", "rules.txt"]
        );
        let lease = texts(&rag, "lease notice period").await;
        assert!(lease.iter().any(|t| t.contains("ninety")), "{lease:?}");
        assert!(!lease.iter().any(|t| t.contains("sixty")), "{lease:?}");

        // Unchanged: nothing is indexed again.
        let third = sync_folder(&folder_text, "s1", &store, &rag, || false)
            .await
            .expect("sync");
        assert_eq!((third.indexed, third.removed), (0, 0));
        assert!(third.added.is_empty(), "{third:?}");

        // A file that cannot be indexed is reported, and tried again only
        // once it changes.
        std::fs::write(folder.join("broken.pdf"), "not a pdf").expect("broken");
        let broken = sync_folder(&folder_text, "s1", &store, &rag, || false)
            .await
            .expect("sync");
        assert_eq!(
            (broken.indexed, broken.failures.len()),
            (0, 1),
            "{broken:?}"
        );
        assert!(broken.failures[0].file.ends_with("broken.pdf"));
        assert!(broken.added.is_empty(), "a file that failed is not added");
        let again = sync_folder(&folder_text, "s1", &store, &rag, || false)
            .await
            .expect("sync");
        assert_eq!(again.failures, broken.failures);
        assert_eq!((again.indexed, again.removed), (0, 0));

        // A file whose record is dropped is read again on the next sync (as
        // after the scan reader was installed).
        let broken_key = normalize_source_path(&folder.join("broken.pdf"));
        assert_eq!(store.forget_file("s1", &broken_key), Ok(true));
        assert_eq!(store.forget_file("s1", &broken_key), Ok(false));
        assert_eq!(store.forget_file("unknown", &broken_key), Ok(false));
        let retried = sync_folder(&folder_text, "s1", &store, &rag, || false)
            .await
            .expect("sync");
        assert_eq!(
            retried.failures, broken.failures,
            "tried again: {retried:?}"
        );
        let lease_key = normalize_source_path(&folder.join("lease.txt"));
        assert_eq!(store.forget_file("s1", &lease_key), Ok(true));
        let reread = sync_folder(&folder_text, "s1", &store, &rag, || false)
            .await
            .expect("sync");
        assert_eq!((reread.indexed, reread.removed), (1, 0), "{reread:?}");
        assert!(
            reread.added.is_empty(),
            "a file read again is not new: {reread:?}"
        );

        // Deleted.
        std::fs::remove_file(folder.join("rules.txt")).expect("delete");
        std::fs::remove_file(folder.join("broken.pdf")).expect("delete");
        let fourth = sync_folder(&folder_text, "s1", &store, &rag, || false)
            .await
            .expect("sync");
        assert_eq!((fourth.indexed, fourth.removed), (0, 1));
        assert!(fourth.failures.is_empty());
        assert_eq!(
            indexed(&rag, "s1").await.keys().collect::<Vec<_>>(),
            ["garage.md", "lease.txt"]
        );

        // A missing folder (an unplugged drive) removes nothing.
        let gone = dir.path().join("unplugged");
        assert!(
            sync_folder(&gone.display().to_string(), "s1", &store, &rag, || false)
                .await
                .is_err()
        );
        assert_eq!(indexed(&rag, "s1").await.len(), 2);
    }

    const PASSAGE: &str = "Quiet hours begin at ten in the evening and end at seven in the morning; parties need a week of notice to the neighbours and the building manager.";

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn hidden_folders_and_files_are_skipped_and_dropped() {
        let dir = tempfile::tempdir().expect("temp dir");
        let rag = engine(dir.path()).await;
        let store = ManifestStore::in_dir(dir.path().join("sync"));
        let folder = dir.path().join("docs");
        std::fs::create_dir_all(folder.join(".claude")).expect("hidden dir");
        std::fs::create_dir_all(folder.join(".git").join("logs")).expect("hidden dir");
        std::fs::write(folder.join("rules.txt"), PASSAGE).expect("file");
        std::fs::write(folder.join(".claude").join("notes.md"), PASSAGE).expect("hidden file");
        std::fs::write(folder.join(".git").join("logs").join("head.txt"), PASSAGE)
            .expect("hidden file");
        std::fs::write(folder.join(".draft.txt"), PASSAGE).expect("hidden file");
        let folder_text = folder.display().to_string();

        assert_eq!(scan_folder(&canonical_path(&folder)).len(), 1);
        let report = sync_folder(&folder_text, "s1", &store, &rag, || false)
            .await
            .expect("sync");
        assert_eq!((report.indexed, report.files), (1, 1));
        assert_eq!(
            indexed(&rag, "s1").await.keys().collect::<Vec<_>>(),
            ["rules.txt"]
        );

        // A hidden file indexed before hidden entries were skipped is removed.
        crate::indexing::process_file_with_options(
            &folder.join(".claude").join("notes.md"),
            "s1",
            &rag,
            None,
        )
        .await
        .expect("indexed");
        let mut manifest = store.load("s1").expect("manifest");
        let hidden_key =
            normalize_source_path(&canonical_path(&folder.join(".claude").join("notes.md")));
        manifest.files.insert(
            hidden_key,
            FileStamp {
                modified_ms: 1,
                size: 1,
            },
        );
        store.save("s1", &manifest.borrowed()).expect("save");
        let again = sync_folder(&folder_text, "s1", &store, &rag, || false)
            .await
            .expect("sync");
        assert_eq!((again.indexed, again.removed), (0, 1));
        assert_eq!(
            indexed(&rag, "s1").await.keys().collect::<Vec<_>>(),
            ["rules.txt"]
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_interrupted_sync_resumes_where_it_stopped() {
        let dir = tempfile::tempdir().expect("temp dir");
        let rag = engine(dir.path()).await;
        let store = ManifestStore::in_dir(dir.path().join("sync"));
        let folder = dir.path().join("docs");
        std::fs::create_dir_all(&folder).expect("folder");
        for name in ["a.txt", "b.txt", "c.txt"] {
            std::fs::write(folder.join(name), format!("{name}: {PASSAGE}")).expect("file");
        }
        let folder_text = folder.display().to_string();

        // Stopped after the first file: that file's progress is kept.
        let asked = std::sync::atomic::AtomicUsize::new(0);
        let stop_after_one = || asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst) >= 1;
        let partial = sync_folder(&folder_text, "s1", &store, &rag, stop_after_one)
            .await
            .expect("sync");
        assert_eq!((partial.indexed, partial.files), (1, 3));
        assert_eq!(indexed(&rag, "s1").await.len(), 1);

        // The next sync indexes only what is left, then nothing.
        let rest = sync_folder(&folder_text, "s1", &store, &rag, || false)
            .await
            .expect("sync");
        assert_eq!(rest.indexed, 2);
        assert_eq!(indexed(&rag, "s1").await.len(), 3);
        let settled = sync_folder(&folder_text, "s1", &store, &rag, || false)
            .await
            .expect("sync");
        assert_eq!((settled.indexed, settled.removed), (0, 0));
    }

    /// The manifest file of `source_id` in `store`, as JSON.
    fn manifest_json(dir: &Path, source_id: &str) -> serde_json::Value {
        let text =
            std::fs::read_to_string(dir.join(format!("{source_id}.json"))).expect("manifest");
        serde_json::from_str(&text).expect("manifest JSON")
    }

    fn write_manifest_json(dir: &Path, source_id: &str, value: &serde_json::Value) {
        std::fs::write(dir.join(format!("{source_id}.json")), value.to_string()).expect("manifest");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_interrupted_first_sync_stays_a_baseline() {
        let dir = tempfile::tempdir().expect("temp dir");
        let rag = engine(dir.path()).await;
        let store = ManifestStore::in_dir(dir.path().join("sync"));
        let folder = dir.path().join("docs");
        std::fs::create_dir_all(&folder).expect("folder");
        for name in ["a.txt", "b.txt", "c.txt"] {
            std::fs::write(folder.join(name), format!("{name}: {PASSAGE}")).expect("file");
        }
        let folder_text = folder.display().to_string();

        let asked = std::sync::atomic::AtomicUsize::new(0);
        let stop_after_one = || asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst) >= 1;
        let partial = sync_folder(&folder_text, "s1", &store, &rag, stop_after_one)
            .await
            .expect("sync");
        assert_eq!(partial.indexed, 1);
        assert!(partial.added.is_empty(), "{partial:?}");
        // The sync that finishes the first one is still the baseline.
        let rest = sync_folder(&folder_text, "s1", &store, &rag, || false)
            .await
            .expect("sync");
        assert_eq!(rest.indexed, 2);
        assert!(rest.added.is_empty(), "{rest:?}");

        std::fs::write(folder.join("d.txt"), format!("d.txt: {PASSAGE}")).expect("file");
        let after = sync_folder(&folder_text, "s1", &store, &rag, || false)
            .await
            .expect("sync");
        assert_eq!(after.added.len(), 1, "{after:?}");
        assert!(after.added[0].ends_with("d.txt"), "{after:?}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn new_files_of_a_sync_stopped_mid_way_are_reported_by_the_next() {
        let dir = tempfile::tempdir().expect("temp dir");
        let rag = engine(dir.path()).await;
        let store = ManifestStore::in_dir(dir.path().join("sync"));
        let folder = dir.path().join("docs");
        std::fs::create_dir_all(&folder).expect("folder");
        std::fs::write(folder.join("first.txt"), PASSAGE).expect("file");
        let folder_text = folder.display().to_string();
        sync_folder(&folder_text, "s1", &store, &rag, || false)
            .await
            .expect("baseline");

        for i in 0..50 {
            std::fs::write(folder.join(format!("new-{i:02}.txt")), PASSAGE).expect("file");
        }
        // Killed after 20 files: its report is never delivered.
        let asked = std::sync::atomic::AtomicUsize::new(0);
        let stop_after_twenty = || asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst) >= 20;
        let killed = sync_folder(&folder_text, "s1", &store, &rag, stop_after_twenty)
            .await
            .expect("sync");
        assert_eq!(killed.indexed, 20);
        let next = sync_folder(&folder_text, "s1", &store, &rag, || false)
            .await
            .expect("sync");
        assert_eq!(next.indexed, 30);
        assert_eq!(
            next.added.len(),
            50,
            "the 20 of the killed sync and the 30 of this one"
        );
        let names: BTreeSet<String> = next
            .added
            .iter()
            .map(|p| {
                Path::new(p)
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(names.len(), 50);
        // Delivered and told: nothing is reported again, and new files after it are.
        store
            .acknowledge_added("s1", next.added.len() + next.added_more)
            .expect("acknowledged");
        let quiet = sync_folder(&folder_text, "s1", &store, &rag, || false)
            .await
            .expect("sync");
        assert!(quiet.added.is_empty(), "{quiet:?}");
        std::fs::write(folder.join("later.txt"), PASSAGE).expect("file");
        let later = sync_folder(&folder_text, "s1", &store, &rag, || false)
            .await
            .expect("sync");
        assert_eq!(later.added.len(), 1);
        assert!(later.added[0].ends_with("later.txt"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_reported_file_deleted_before_it_was_told_is_dropped() {
        let dir = tempfile::tempdir().expect("temp dir");
        let rag = engine(dir.path()).await;
        let store = ManifestStore::in_dir(dir.path().join("sync"));
        let folder = dir.path().join("docs");
        std::fs::create_dir_all(&folder).expect("folder");
        std::fs::write(folder.join("first.txt"), PASSAGE).expect("file");
        let folder_text = folder.display().to_string();
        sync_folder(&folder_text, "s1", &store, &rag, || false)
            .await
            .expect("baseline");
        std::fs::write(folder.join("brief.txt"), PASSAGE).expect("file");
        let found = sync_folder(&folder_text, "s1", &store, &rag, || false)
            .await
            .expect("sync");
        assert_eq!(found.added.len(), 1);
        // Not delivered, and the file is gone before the next sync.
        std::fs::remove_file(folder.join("brief.txt")).expect("delete");
        let after = sync_folder(&folder_text, "s1", &store, &rag, || false)
            .await
            .expect("sync");
        assert!(after.added.is_empty(), "{after:?}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_file_that_failed_before_is_not_new() {
        let dir = tempfile::tempdir().expect("temp dir");
        let rag = engine(dir.path()).await;
        let sync_dir = dir.path().join("sync");
        let store = ManifestStore::in_dir(&sync_dir);
        let folder = dir.path().join("docs");
        std::fs::create_dir_all(&folder).expect("folder");
        std::fs::write(folder.join("a.txt"), format!("a.txt: {PASSAGE}")).expect("file");
        let folder_text = folder.display().to_string();
        sync_folder(&folder_text, "s1", &store, &rag, || false)
            .await
            .expect("baseline");

        // c.txt failed before (recorded without a stamp, as a first index
        // records a failure) and indexes now.
        std::fs::write(folder.join("c.txt"), format!("c.txt: {PASSAGE}")).expect("file");
        let key = normalize_source_path(&canonical_path(&folder.join("c.txt")));
        let mut manifest = manifest_json(&sync_dir, "s1");
        manifest["failures"][key.as_str()] =
            serde_json::json!({ "file": "c.txt", "reason": "locked" });
        write_manifest_json(&sync_dir, "s1", &manifest);
        let report = sync_folder(&folder_text, "s1", &store, &rag, || false)
            .await
            .expect("sync");
        assert_eq!(report.indexed, 1, "{report:?}");
        assert!(report.added.is_empty(), "{report:?}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_legacy_manifest_reports_files_added_since() {
        let dir = tempfile::tempdir().expect("temp dir");
        let rag = engine(dir.path()).await;
        let sync_dir = dir.path().join("sync");
        let store = ManifestStore::in_dir(&sync_dir);
        let folder = dir.path().join("docs");
        std::fs::create_dir_all(&folder).expect("folder");
        std::fs::write(folder.join("a.txt"), format!("a.txt: {PASSAGE}")).expect("file");
        let folder_text = folder.display().to_string();
        sync_folder(&folder_text, "s1", &store, &rag, || false)
            .await
            .expect("baseline");

        // As a build before added files were reported saved it.
        let mut manifest = manifest_json(&sync_dir, "s1");
        let fields = manifest.as_object_mut().expect("object");
        assert!(fields.remove("added_baseline").is_some());
        assert!(fields.remove("reread").is_some());
        write_manifest_json(&sync_dir, "s1", &manifest);

        std::fs::write(folder.join("b.txt"), format!("b.txt: {PASSAGE}")).expect("file");
        let report = sync_folder(&folder_text, "s1", &store, &rag, || false)
            .await
            .expect("sync");
        assert_eq!(report.added.len(), 1, "{report:?}");
        assert!(report.added[0].ends_with("b.txt"), "{report:?}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn added_is_capped_with_a_count_of_the_rest() {
        let dir = tempfile::tempdir().expect("temp dir");
        let rag = engine(dir.path()).await;
        let store = ManifestStore::in_dir(dir.path().join("sync"));
        let folder = dir.path().join("docs");
        std::fs::create_dir_all(&folder).expect("folder");
        std::fs::write(folder.join("first.txt"), format!("first: {PASSAGE}")).expect("file");
        let folder_text = folder.display().to_string();
        sync_folder(&folder_text, "s1", &store, &rag, || false)
            .await
            .expect("baseline");

        // One text for every file: the test embedder has a small fixed vocabulary.
        for i in 0..MAX_ADDED + 5 {
            std::fs::write(folder.join(format!("note-{i:03}.txt")), PASSAGE).expect("file");
        }
        let report = sync_folder(&folder_text, "s1", &store, &rag, || false)
            .await
            .expect("sync");
        assert_eq!(report.indexed, MAX_ADDED + 5);
        assert_eq!((report.added.len(), report.added_more), (MAX_ADDED, 5));
    }

    #[test]
    fn sync_report_serialises_added_more_in_camel_case() {
        let report = SyncReport {
            added: vec!["a.txt".into()],
            added_more: 3,
            new_failures: 1,
            ..SyncReport::default()
        };
        let value = serde_json::to_value(&report).expect("json");
        assert_eq!(value["addedMore"], 3);
        assert_eq!(value["added"], serde_json::json!(["a.txt"]));
        // The fields that were there keep their spelling.
        assert_eq!(value["new_failures"], 1);
        assert!(value.get("added_more").is_none());
    }

    /// Indexes `path` into `source_id` as a build of index format 1 did.
    async fn index_as_format_one(rag: &RwLock<RAGEngine>, path: &Path, source_id: &str) {
        let metadata =
            std::collections::HashMap::from([("space_id".to_string(), source_id.to_string())]);
        let prepared = rag
            .read()
            .await
            .file_preparer()
            .expect("preparer")
            .prepare(&canonical_path(path), metadata)
            .expect("prepared");
        rag.write()
            .await
            .commit_file_as_format_one(prepared)
            .await
            .expect("stored");
    }

    async fn stale_count(rag: &RwLock<RAGEngine>) -> usize {
        rag.read().await.stale_sources().await.expect("stale").len()
    }

    /// A library indexed by an earlier version (unchanged files, a manifest
    /// that matches the disk) is indexed again in the current format on its
    /// first sync, scans from the OCR cache; after that, nothing to do.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_folder_indexed_in_an_older_format_is_indexed_again_once() {
        let dir = tempfile::tempdir().expect("temp dir");
        // PP-OCRv6 only, and it is not installed: a scan can be read only from
        // the OCR cache, so reading it again with OCR would fail the file.
        let mut config = crate::config::RAGConfig::default();
        config.data_dir = dir.path().join("data");
        config.embedding.model_dir = dir.path().join("models");
        config.embedding.use_e5 = false;
        config.embedding.dimension = crate::statements::testing::DIM;
        config.search.min_score_threshold = 0.0;
        config.ocr.engine = crate::config::OcrEngineChoice::PpOcr;
        let cache = crate::processing::ocr::cache::OcrCache::new(
            config.data_dir.join(crate::rag_engine::OCR_CACHE_DIR),
        );
        let mut engine = RAGEngine::new(config).await.expect("engine");
        engine
            .attach_search_models(crate::rag_engine::SearchModels::from_embedder(Arc::new(
                crate::statements::testing::WordEmbedder::default(),
            )))
            .expect("models");
        let rag = Arc::new(RwLock::new(engine));
        let store = ManifestStore::in_dir(dir.path().join("sync"));
        let folder = dir.path().join("library");
        std::fs::create_dir_all(&folder).expect("folder");
        std::fs::write(folder.join("lease.txt"), PASSAGE).expect("file");
        let scan = folder.join("lease-scan.pdf");
        std::fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR")).join(
                "../shodh-eval/data/scanned/corpus/contracts/lease-saffron-tidewater-scan.pdf",
            ),
            &scan,
        )
        .expect("scan");
        cache
            .put(&crate::processing::parser::tests::cached_scan(
                &canonical_path(&scan),
                "Monthly rent is INR 4,85,000, payable by the 5th day of each month.",
            ))
            .expect("cached");
        // A scan indexed before OCR was cached: read from the cache here,
        // which is then emptied of it.
        let old_scan = folder.join("msa-scan.pdf");
        std::fs::copy(&scan, &old_scan).expect("scan");
        let old_key = normalize_source_path(&canonical_path(&old_scan));
        cache
            .put(&crate::processing::parser::tests::cached_scan(
                &canonical_path(&old_scan),
                "The courts at Bengaluru have exclusive jurisdiction.",
            ))
            .expect("cached");
        let folder_text = folder.display().to_string();

        for file in ["lease.txt", "lease-scan.pdf", "msa-scan.pdf"] {
            index_as_format_one(&rag, &folder.join(file), "s1").await;
        }
        assert!(cache.remove(&old_key));
        let on_disk = scan_folder(&canonical_path(&folder));
        let files: BTreeMap<String, FileStamp> = on_disk
            .iter()
            .map(|(key, (_, stamp))| (key.clone(), *stamp))
            .collect();
        store
            .save(
                "s1",
                &ManifestRef {
                    folder: &folder_text,
                    files: &files,
                    failures: &BTreeMap::new(),
                    chunker_versions: &BTreeMap::new(),
                    added_baseline: true,
                    reread: &BTreeSet::new(),
                    pending_added: &[],
                },
            )
            .expect("manifest");
        assert_eq!(stale_count(&rag).await, 3);

        // Reading either scan with OCR would fail the file: PP-OCRv6 is not installed.
        let upgraded = sync_folder(&folder_text, "s1", &store, &rag, || false)
            .await
            .expect("sync");
        assert_eq!(
            (upgraded.indexed, upgraded.removed, upgraded.failures.len()),
            (3, 0, 0),
            "{upgraded:?}"
        );
        assert_eq!(stale_count(&rag).await, 0);
        assert_eq!(indexed(&rag, "s1").await.len(), 3, "replaced, not added");
        let rent = texts(&rag, "monthly rent").await;
        assert!(rent.iter().any(|t| t.contains("4,85,000")), "{rent:?}");
        let courts = texts(&rag, "courts jurisdiction").await;
        assert!(courts.iter().any(|t| t.contains("Bengaluru")), "{courts:?}");
        assert!(
            cache
                .get(&normalize_source_path(&canonical_path(&scan)))
                .is_some(),
            "the cached scan stays cached"
        );

        let settled = sync_folder(&folder_text, "s1", &store, &rag, || false)
            .await
            .expect("sync");
        assert_eq!((settled.indexed, settled.removed), (0, 0));
    }

    /// Scans indexed before the OCR engine was recorded with their chunks are
    /// found by looking at the files; text files, text PDFs, scans whose
    /// chunks name their engine and files that are gone are not listed.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn scans_indexed_before_the_ocr_engine_was_recorded_are_found() {
        let dir = tempfile::tempdir().expect("temp dir");
        let mut config = crate::config::RAGConfig::default();
        config.data_dir = dir.path().join("data");
        config.embedding.model_dir = dir.path().join("models");
        config.embedding.use_e5 = false;
        config.embedding.dimension = crate::statements::testing::DIM;
        config.ocr.engine = crate::config::OcrEngineChoice::PpOcr;
        let cache = crate::processing::ocr::cache::OcrCache::new(
            config.data_dir.join(crate::rag_engine::OCR_CACHE_DIR),
        );
        let mut engine = RAGEngine::new(config).await.expect("engine");
        engine
            .attach_search_models(crate::rag_engine::SearchModels::from_embedder(Arc::new(
                crate::statements::testing::WordEmbedder::default(),
            )))
            .expect("models");
        let rag = Arc::new(RwLock::new(engine));
        let folder = dir.path().join("library");
        std::fs::create_dir_all(&folder).expect("folder");
        let corpus_scan = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../shodh-eval/data/scanned/corpus/contracts/lease-saffron-tidewater-scan.pdf");
        let text_pdf = || {
            let lines: Vec<_> = (0..30)
                .map(|i| {
                    crate::processing::pdf_fixtures::text(
                        72.0,
                        740.0 - 20.0 * i as f32,
                        11.0,
                        "Either party may end this agreement with sixty days written notice.",
                    )
                })
                .collect();
            crate::processing::pdf_fixtures::build_pdf(&[lines], None)
        };

        std::fs::write(folder.join("lease.txt"), PASSAGE).expect("file");
        std::fs::write(folder.join("notice.pdf"), text_pdf()).expect("text pdf");
        // A scan read now: its chunks name the engine that read it.
        let recorded = folder.join("lease-scan.pdf");
        std::fs::copy(&corpus_scan, &recorded).expect("scan");
        cache
            .put(&crate::processing::parser::tests::cached_scan(
                &canonical_path(&recorded),
                "Monthly rent is INR 4,85,000, payable by the 5th day of each month.",
            ))
            .expect("cached");
        // A scan as an earlier build indexed it: chunks without an engine.
        // Indexed here from a text PDF, then the scan takes its place on disk.
        let legacy = folder.join("msa-scan.pdf");
        std::fs::write(&legacy, text_pdf()).expect("legacy");
        for file in ["lease.txt", "notice.pdf", "lease-scan.pdf", "msa-scan.pdf"] {
            let metadata = std::collections::HashMap::from([
                ("space_id".to_string(), "s1".to_string()),
                ("title".to_string(), file.to_string()),
            ]);
            crate::indexing::index_file(&rag, &canonical_path(&folder.join(file)), metadata)
                .await
                .expect("indexed");
        }
        std::fs::copy(&corpus_scan, &legacy).expect("scan in place");

        let scans = legacy_ocr_scans(&rag).await.expect("listed");
        assert_eq!(
            scans
                .iter()
                .map(|s| s.source.rsplit('/').next().unwrap_or_default())
                .collect::<Vec<_>>(),
            ["msa-scan.pdf"]
        );
        assert_eq!(scans[0].space_id, "s1");
        assert_eq!(
            scans[0].metadata.get("title").map(String::as_str),
            Some("msa-scan.pdf"),
            "indexed again with the metadata it was indexed with"
        );

        std::fs::remove_file(&legacy).expect("delete");
        assert!(legacy_ocr_scans(&rag).await.expect("listed").is_empty());
    }

    /// A folder indexed by an earlier version before manifests existed is
    /// brought up to date the same way.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_folder_without_a_manifest_is_upgraded_too() {
        let dir = tempfile::tempdir().expect("temp dir");
        let rag = engine(dir.path()).await;
        let store = ManifestStore::in_dir(dir.path().join("sync"));
        let folder = dir.path().join("docs");
        std::fs::create_dir_all(&folder).expect("folder");
        std::fs::write(folder.join("a.txt"), PASSAGE).expect("file");
        index_as_format_one(&rag, &folder.join("a.txt"), "s1").await;
        let folder_text = folder.display().to_string();

        let upgraded = sync_folder(&folder_text, "s1", &store, &rag, || false)
            .await
            .expect("sync");
        assert_eq!((upgraded.indexed, upgraded.files), (1, 1));
        assert_eq!(stale_count(&rag).await, 0);
        let settled = sync_folder(&folder_text, "s1", &store, &rag, || false)
            .await
            .expect("sync");
        assert_eq!(settled.indexed, 0);
    }

    /// A Library source that is one file is indexed again only when it is of
    /// an older format.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_file_source_is_indexed_again_only_in_an_older_format() {
        let dir = tempfile::tempdir().expect("temp dir");
        let rag = engine(dir.path()).await;
        let file = dir.path().join("lease.txt");
        std::fs::write(&file, PASSAGE).expect("file");
        let path = file.display().to_string();
        index_as_format_one(&rag, &file, "f1").await;
        // Another source's stale file is not this source's business.
        let other = dir.path().join("other.txt");
        std::fs::write(&other, PASSAGE).expect("file");
        index_as_format_one(&rag, &other, "f2").await;

        let store = ManifestStore::in_dir(dir.path().join("sync"));
        assert_eq!(
            upgrade_file_source(&path, "f1", &rag, &store).await,
            Ok(true)
        );
        assert_eq!(stale_count(&rag).await, 1, "only f1 was indexed again");
        assert_eq!(indexed(&rag, "f1").await.len(), 1);
        assert_eq!(
            upgrade_file_source(&path, "f1", &rag, &store).await,
            Ok(false)
        );
        let gone = dir.path().join("gone.txt").display().to_string();
        assert_eq!(
            upgrade_file_source(&gone, "f3", &rag, &store).await,
            Ok(false)
        );
    }

    /// Documents no Library source owns are upgraded in place where their
    /// chunks allow, else from their file; one whose file is gone is left
    /// and reported. Owned sources and calendar items are not touched.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn documents_outside_the_library_are_upgraded_too() {
        let dir = tempfile::tempdir().expect("temp dir");
        let rag = engine(dir.path()).await;
        let uploads = dir.path().join("uploads");
        std::fs::create_dir_all(&uploads).expect("folder");
        // Structure chunks (Markdown): upgraded in place even once the file is gone.
        let notes = uploads.join("notes.md");
        std::fs::write(&notes, format!("# Notes\n\n{PASSAGE}\n")).expect("file");
        index_as_format_one(&rag, &notes, "").await;
        std::fs::remove_file(&notes).expect("removed");
        // Window chunks (plain text): indexed again from the file.
        let text = uploads.join("rules.txt");
        std::fs::write(&text, PASSAGE).expect("file");
        index_as_format_one(&rag, &text, "").await;
        // Window chunks whose file is gone: left.
        let gone = uploads.join("gone.txt");
        std::fs::write(&gone, PASSAGE).expect("file");
        index_as_format_one(&rag, &gone, "").await;
        std::fs::remove_file(&gone).expect("removed");
        // A Library source's file: its sync's business.
        let owned = uploads.join("owned.txt");
        std::fs::write(&owned, PASSAGE).expect("file");
        index_as_format_one(&rag, &owned, "lib1").await;

        let store = ManifestStore::in_dir(dir.path().join("sync"));
        let report = upgrade_unowned(&rag, &BTreeSet::from(["lib1".to_string()]), &store)
            .await
            .expect("upgrade");
        assert_eq!(
            report,
            UpgradeReport {
                in_place: 1,
                reindexed: 1,
                left: vec![normalize_source_path(&canonical_path(&gone))],
                ..UpgradeReport::default()
            }
        );
        let stale: BTreeSet<String> = rag
            .read()
            .await
            .stale_sources()
            .await
            .expect("stale")
            .into_iter()
            .map(|row| row.source)
            .collect();
        assert_eq!(
            stale,
            BTreeSet::from([
                normalize_source_path(&canonical_path(&gone)),
                normalize_source_path(&canonical_path(&owned)),
            ])
        );
    }

    /// What an earlier chunker kept of a chunk's text: its first words.
    fn lossy(text: &str) -> String {
        let kept: Vec<&str> = text.split_whitespace().take(4).collect();
        format!("{} [cut short]", kept.join(" "))
    }

    /// Indexes `path` into `source_id` as a build before chunker version 2
    /// did: chunks without a chunker version, their text cut short.
    async fn index_as_chunker_one(rag: &RwLock<RAGEngine>, path: &Path, source_id: &str) {
        let metadata =
            std::collections::HashMap::from([("space_id".to_string(), source_id.to_string())]);
        let prepared = rag
            .read()
            .await
            .file_preparer()
            .expect("preparer")
            .prepare(&canonical_path(path), metadata)
            .expect("prepared");
        rag.write()
            .await
            .commit_file_as_chunker_one(prepared, lossy)
            .await
            .expect("stored");
    }

    /// The chunk texts this build makes of `path` indexed with the title
    /// `title` (the title sets the context, which shapes the chunks), sorted.
    async fn fresh_texts(rag: &RwLock<RAGEngine>, path: &Path, title: Option<&str>) -> Vec<String> {
        let metadata: std::collections::HashMap<String, String> = title
            .map(|title| ("title".to_string(), title.to_string()))
            .into_iter()
            .collect();
        let mut texts = rag
            .read()
            .await
            .file_preparer()
            .expect("preparer")
            .prepare(&canonical_path(path), metadata)
            .expect("prepared")
            .chunk_texts();
        texts.sort();
        texts
    }

    /// The stored chunk texts of the file named `name`, sorted.
    async fn stored_texts(rag: &RwLock<RAGEngine>, name: &str) -> Vec<String> {
        let mut texts: Vec<String> = rag
            .read()
            .await
            .list_documents_raw(None, 100_000)
            .await
            .expect("chunks")
            .into_iter()
            .filter(|hit| hit.source.rsplit('/').next() == Some(name))
            .map(|hit| hit.text)
            .collect();
        texts.sort();
        texts
    }

    async fn rechunk_count(rag: &RwLock<RAGEngine>) -> usize {
        rag.read()
            .await
            .rechunk_sources()
            .await
            .expect("rechunk")
            .len()
    }

    /// A library indexed by a build with an older chunker (a manifest without
    /// chunker versions, chunks cut short, a short note it made no chunks
    /// of) is read and chunked again in full, not re-embedded: the stored
    /// text becomes what this build's chunker makes. A file already chunked
    /// by this build keeps its chunks. The work goes one file at a time with
    /// its progress reported, and resumes where it stopped after a restart.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_library_of_an_older_chunker_is_rechunked_once() {
        let dir = tempfile::tempdir().expect("temp dir");
        let rag = engine(dir.path()).await;
        let store = ManifestStore::in_dir(dir.path().join("sync"));
        let folder = dir.path().join("library");
        std::fs::create_dir_all(&folder).expect("folder");
        std::fs::write(
            folder.join("a.md"),
            format!("# House rules\n\n{PASSAGE}\n\n## Parking\n\nVisitors park on the street; residents use the garage below the courtyard, and bicycles are kept in the shed.\n"),
        )
        .expect("file");
        std::fs::write(folder.join("b.txt"), format!("b.txt: {PASSAGE}")).expect("file");
        std::fs::write(folder.join("c.txt"), format!("c.txt: {PASSAGE}")).expect("file");
        std::fs::write(folder.join("d.txt"), format!("d.txt: {PASSAGE}")).expect("file");
        index_as_chunker_one(&rag, &folder.join("a.md"), "s1").await;
        index_as_chunker_one(&rag, &folder.join("b.txt"), "s1").await;
        // Chunked by this build already.
        crate::indexing::process_file_with_options(
            &canonical_path(&folder.join("c.txt")),
            "s1",
            &rag,
            None,
        )
        .await
        .expect("indexed");
        // d.txt: recorded as indexed, but the older chunker made no chunks of it.
        record_as_on_disk(&store, "s1", &folder);
        let folder_text = folder.display().to_string();
        assert_eq!(rechunk_count(&rag).await, 2);
        assert!(stored_texts(&rag, "a.md").await[0].ends_with("[cut short]"));
        let before = chunk_ids(&rag).await;

        // Stopped after the first file (the app closed).
        let asked = std::sync::atomic::AtomicUsize::new(0);
        let stop_after_one = || asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst) >= 1;
        let reported = std::sync::Mutex::new(Vec::new());
        let partial = sync_folder_with_progress(
            &folder_text,
            "s1",
            &store,
            &rag,
            stop_after_one,
            |done, total| reported.lock().expect("progress").push((done, total)),
        )
        .await
        .expect("sync");
        assert_eq!(
            (partial.indexed, partial.rechunked, partial.failures.len()),
            (1, 1, 0),
            "{partial:?}"
        );
        assert_eq!(*reported.lock().expect("progress"), [(0, 3), (1, 3)]);
        let versions = store.load("s1").expect("manifest").chunker_versions;
        assert_eq!(
            versions.values().filter(|v| **v == CHUNKER_VERSION).count(),
            2,
            "the file done and the file already current: {versions:?}"
        );

        // The next run goes on with the rest only.
        let reported = std::sync::Mutex::new(Vec::new());
        let rest = sync_folder_with_progress(
            &folder_text,
            "s1",
            &store,
            &rag,
            || false,
            |done, total| reported.lock().expect("progress").push((done, total)),
        )
        .await
        .expect("sync");
        assert_eq!((rest.indexed, rest.rechunked), (2, 2), "{rest:?}");
        assert_eq!(
            *reported.lock().expect("progress"),
            [(0, 2), (1, 2), (2, 2)]
        );
        assert_eq!(rechunk_count(&rag).await, 0);
        for name in ["a.md", "b.txt", "d.txt"] {
            let stored = stored_texts(&rag, name).await;
            assert!(!stored.is_empty(), "{name}");
            assert_eq!(
                stored,
                fresh_texts(
                    &rag,
                    &folder.join(name),
                    Path::new(name).file_stem().and_then(|s| s.to_str())
                )
                .await,
                "{name} chunked again"
            );
        }
        let after = chunk_ids(&rag).await;
        assert_eq!(
            after["c.txt"], before["c.txt"],
            "a current file is untouched"
        );
        assert!(
            after["a.md"].is_disjoint(&before["a.md"]),
            "not upgraded in place"
        );

        let settled = sync_folder(&folder_text, "s1", &store, &rag, || false)
            .await
            .expect("sync");
        assert_eq!((settled.indexed, settled.rechunked), (0, 0), "{settled:?}");
        assert_eq!(chunk_ids(&rag).await, after);
    }

    /// A library synced under chunker 2: a Markdown file (structure chunks,
    /// which this build makes the same) and a plain-text file of dense data
    /// (window chunks, which 2 cut by bytes alone, past what the embedder
    /// reads). The sync reads and embeds only the window-chunked file, whose
    /// chunks then fit the token budget; the Markdown file's chunks are raised
    /// to this version in place, with nothing embedded and their ids kept, and
    /// its manifest entry comes to this version too. The chunks are raised by
    /// the first listing, before the sync records anything: the state a quit
    /// between the two leaves, which the sync completes.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_library_of_chunker_two_embeds_again_only_its_window_chunked_files() {
        use crate::processing::structure_chunker::{
            clamp_chunk_tokens, text_budget, EMBEDDER_TOKEN_LIMIT,
        };
        use crate::statements::testing::{code_tokens, dense_json, CountingCodeEmbedder};
        let dir = tempfile::tempdir().expect("temp dir");
        let mut config = crate::config::RAGConfig::default();
        config.data_dir = dir.path().join("data");
        config.embedding.model_dir = dir.path().join("models");
        config.embedding.use_e5 = false;
        config.embedding.dimension = crate::statements::testing::DIM;
        config.search.min_score_threshold = 0.0;
        let max_tokens = clamp_chunk_tokens(config.chunking.max_tokens);
        let embedder = Arc::new(CountingCodeEmbedder::default());
        let mut engine = RAGEngine::new(config).await.expect("engine");
        engine
            .attach_search_models(crate::rag_engine::SearchModels::from_embedder(
                embedder.clone(),
            ))
            .expect("models");
        let rag = RwLock::new(engine);
        let store = ManifestStore::in_dir(dir.path().join("sync"));
        let folder = dir.path().join("library");
        std::fs::create_dir_all(&folder).expect("folder");
        std::fs::write(
            folder.join("a.md"),
            format!("# House rules\n\n{PASSAGE}\n\n## Parking\n\nVisitors park on the street; residents use the garage below the courtyard, and bicycles are kept in the shed.\n"),
        )
        .expect("file");
        let data_text = dense_json(60);
        std::fs::write(folder.join("data.txt"), &data_text).expect("file");

        // Indexed by chunker 2: the Markdown file's chunks as this build
        // makes them; each of the data file's windows the whole file, as
        // a byte window that ran past what the embedder reads.
        for (name, old_text) in [("a.md", None), ("data.txt", Some(data_text.as_str()))] {
            let metadata =
                std::collections::HashMap::from([("space_id".to_string(), "s1".to_string())]);
            let prepared = rag
                .read()
                .await
                .file_preparer()
                .expect("preparer")
                .prepare(&canonical_path(&folder.join(name)), metadata)
                .expect("prepared");
            rag.write()
                .await
                .commit_file_as_chunker(prepared, 2, |text| {
                    old_text.map_or_else(|| text.to_string(), str::to_string)
                })
                .await
                .expect("stored");
        }
        let files: BTreeMap<String, FileStamp> = scan_folder(&canonical_path(&folder))
            .into_iter()
            .map(|(key, (_, stamp))| (key, stamp))
            .collect();
        let versions: BTreeMap<String, u32> = files.keys().map(|key| (key.clone(), 2)).collect();
        store
            .save(
                "s1",
                &ManifestRef {
                    folder: &folder.display().to_string(),
                    files: &files,
                    failures: &BTreeMap::new(),
                    chunker_versions: &versions,
                    added_baseline: true,
                    reread: &BTreeSet::new(),
                    pending_added: &[],
                },
            )
            .expect("manifest");

        let chunks = rag
            .read()
            .await
            .list_documents_raw(None, 100_000)
            .await
            .expect("chunks");
        let name_of = |source: &str| source.rsplit('/').next().unwrap_or_default().to_string();
        for chunk in &chunks {
            let metadata: std::collections::HashMap<String, String> =
                serde_json::from_str(&chunk.metadata_json).expect("metadata");
            assert_eq!(metadata[crate::rag_engine::CHUNKER_VERSION_KEY], "2");
            if name_of(&chunk.source) == "a.md" {
                assert!(metadata.contains_key("unit_kind"), "a structure chunk");
            } else {
                assert!(!metadata.contains_key("unit_kind"), "a window chunk");
                assert!(
                    code_tokens(&chunk.text) > max_tokens,
                    "chunker 2's window is past the budget"
                );
            }
        }
        let before = chunk_ids(&rag).await;
        let embedded = embedder.embedded();

        assert_eq!(rechunk_count(&rag).await, 1, "the data file only");
        assert_eq!(embedder.embedded(), embedded);

        let report = sync_folder(&folder.display().to_string(), "s1", &store, &rag, || false)
            .await
            .expect("sync");
        assert_eq!(
            (report.indexed, report.rechunked, report.failures.len()),
            (1, 1, 0),
            "{report:?}"
        );
        let after = chunk_ids(&rag).await;
        assert_eq!(after["a.md"], before["a.md"], "not embedded again");
        assert!(after["data.txt"].is_disjoint(&before["data.txt"]));
        assert_eq!(
            embedder.embedded() - embedded,
            after["data.txt"].len(),
            "only the data file's new chunks are embedded"
        );
        let versions = store.load("s1").expect("manifest").chunker_versions;
        assert_eq!(versions.len(), 2);
        assert!(
            versions.values().all(|v| *v == CHUNKER_VERSION),
            "{versions:?}"
        );
        assert_eq!(rechunk_count(&rag).await, 0);

        let chunks = rag
            .read()
            .await
            .list_documents_raw(None, 100_000)
            .await
            .expect("chunks");
        for chunk in &chunks {
            let metadata: std::collections::HashMap<String, String> =
                serde_json::from_str(&chunk.metadata_json).expect("metadata");
            assert_eq!(
                metadata[crate::rag_engine::CHUNKER_VERSION_KEY],
                CHUNKER_VERSION.to_string()
            );
            if name_of(&chunk.source) == "data.txt" {
                let context = &metadata[crate::rag_engine::CHUNK_CONTEXT_KEY];
                let budget = text_budget(max_tokens, context, &code_tokens);
                assert!(
                    code_tokens(&chunk.text) <= budget,
                    "{} tokens over a budget of {budget}",
                    code_tokens(&chunk.text)
                );
                assert!(code_tokens(&format!("{context}{}", chunk.text)) <= EMBEDDER_TOKEN_LIMIT);
            }
        }
        assert_eq!(
            stored_texts(&rag, "data.txt").await,
            fresh_texts(&rag, &folder.join("data.txt"), Some("data")).await,
            "chunked again by this build"
        );

        let settled = sync_folder(&folder.display().to_string(), "s1", &store, &rag, || false)
            .await
            .expect("sync");
        assert_eq!((settled.indexed, settled.rechunked), (0, 0), "{settled:?}");
        assert_eq!(chunk_ids(&rag).await, after);
    }

    /// A file that failed under an older chunker is tried once more under
    /// this one; failing again, it is not tried again until it changes.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_failure_under_an_older_chunker_is_tried_once_more() {
        let dir = tempfile::tempdir().expect("temp dir");
        let rag = engine(dir.path()).await;
        let store = ManifestStore::in_dir(dir.path().join("sync"));
        let folder = dir.path().join("docs");
        std::fs::create_dir_all(&folder).expect("folder");
        std::fs::write(folder.join("rules.txt"), PASSAGE).expect("file");
        std::fs::write(folder.join("broken.pdf"), "not a pdf").expect("broken");
        let folder_text = folder.display().to_string();
        crate::indexing::process_file_with_options(
            &canonical_path(&folder.join("rules.txt")),
            "s1",
            &rag,
            None,
        )
        .await
        .expect("indexed");
        // As an older build saved it: the failure without a chunker version.
        let broken_key = normalize_source_path(&canonical_path(&folder.join("broken.pdf")));
        let mut manifest = Manifest {
            folder: folder_text.clone(),
            files: scan_folder(&canonical_path(&folder))
                .into_iter()
                .map(|(key, (_, stamp))| (key, stamp))
                .collect(),
            ..Manifest::default()
        };
        manifest.failures.insert(
            broken_key.clone(),
            FileFailure {
                file: folder.join("broken.pdf").display().to_string(),
                reason: "Panic: the old chunker looped".to_string(),
            },
        );
        store.save("s1", &manifest.borrowed()).expect("manifest");

        let retried = sync_folder(&folder_text, "s1", &store, &rag, || false)
            .await
            .expect("sync");
        assert_eq!(
            (
                retried.indexed,
                retried.failures.len(),
                retried.new_failures
            ),
            (0, 1, 0),
            "it had failed before"
        );
        assert_ne!(
            retried.failures[0].reason, "Panic: the old chunker looped",
            "tried again under this chunker"
        );
        assert_eq!(
            store.load("s1").expect("manifest").chunker_versions[&broken_key],
            CHUNKER_VERSION
        );

        // Recorded under this chunker: a sync leaves it alone (its record
        // stays as it is) until the file changes.
        let mut manifest = store.load("s1").expect("manifest");
        manifest
            .failures
            .get_mut(&broken_key)
            .expect("failure")
            .reason = "recorded".to_string();
        store.save("s1", &manifest.borrowed()).expect("manifest");
        let again = sync_folder(&folder_text, "s1", &store, &rag, || false)
            .await
            .expect("sync");
        assert_eq!(again.indexed, 0);
        assert_eq!(again.failures[0].reason, "recorded", "not tried again");
        touch(&folder.join("broken.pdf"), "still not a pdf", 60);
        let changed = sync_folder(&folder_text, "s1", &store, &rag, || false)
            .await
            .expect("sync");
        assert_ne!(
            changed.failures[0].reason, "recorded",
            "tried once it changed"
        );
        assert_eq!(changed.new_failures, 0, "it had failed before");

        // A file that fails for the first time is a new failure.
        std::fs::write(folder.join("torn.pdf"), "not a pdf either").expect("torn");
        let torn = sync_folder(&folder_text, "s1", &store, &rag, || false)
            .await
            .expect("sync");
        assert_eq!(
            (torn.indexed, torn.failures.len(), torn.new_failures),
            (0, 2, 1),
            "{torn:?}"
        );
    }

    /// A scan of an older chunker whose OCR reading is not cached keeps its
    /// chunks instead of being read with OCR again; a scan whose reading is
    /// cached is chunked again from the cache. Nothing fails, and the kept
    /// scan is not looked at again.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_scan_is_rechunked_from_the_ocr_cache_or_kept() {
        let dir = tempfile::tempdir().expect("temp dir");
        // PP-OCRv6 only, and it is not installed: reading a scan with OCR
        // would fail the file.
        let mut config = crate::config::RAGConfig::default();
        config.data_dir = dir.path().join("data");
        config.embedding.model_dir = dir.path().join("models");
        config.embedding.use_e5 = false;
        config.embedding.dimension = crate::statements::testing::DIM;
        config.search.min_score_threshold = 0.0;
        config.ocr.engine = crate::config::OcrEngineChoice::PpOcr;
        let cache = crate::processing::ocr::cache::OcrCache::new(
            config.data_dir.join(crate::rag_engine::OCR_CACHE_DIR),
        );
        let mut engine = RAGEngine::new(config).await.expect("engine");
        engine
            .attach_search_models(crate::rag_engine::SearchModels::from_embedder(Arc::new(
                crate::statements::testing::WordEmbedder::default(),
            )))
            .expect("models");
        let rag = Arc::new(RwLock::new(engine));
        let store = ManifestStore::in_dir(dir.path().join("sync"));
        let folder = dir.path().join("library");
        std::fs::create_dir_all(&folder).expect("folder");
        let corpus_scan = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../shodh-eval/data/scanned/corpus/contracts/lease-saffron-tidewater-scan.pdf");
        let cached = folder.join("lease-scan.pdf");
        let uncached = folder.join("msa-scan.pdf");
        for (scan, text) in [
            (&cached, "Monthly rent is INR 4,85,000, payable by the 5th day of each month, into the account the lessor names in writing."),
            (&uncached, "The courts at Bengaluru have exclusive jurisdiction over any dispute arising out of or in connection with this agreement."),
        ] {
            std::fs::copy(&corpus_scan, scan).expect("scan");
            cache
                .put(&crate::processing::parser::tests::cached_scan(
                    &canonical_path(scan),
                    text,
                ))
                .expect("cached");
            index_as_chunker_one(&rag, scan, "s1").await;
        }
        assert!(cache.remove(&normalize_source_path(&canonical_path(&uncached))));
        record_as_on_disk(&store, "s1", &folder);
        let folder_text = folder.display().to_string();
        let kept_before = stored_texts(&rag, "msa-scan.pdf").await;

        let synced = sync_folder(&folder_text, "s1", &store, &rag, || false)
            .await
            .expect("sync");
        assert_eq!(
            (
                synced.indexed,
                synced.rechunked,
                synced.scans_kept,
                synced.failures.len()
            ),
            (1, 1, 1, 0),
            "{synced:?}"
        );
        assert_eq!(
            stored_texts(&rag, "lease-scan.pdf").await,
            fresh_texts(&rag, &cached, Some("lease-scan")).await,
            "chunked again from the OCR cache"
        );
        assert_eq!(stored_texts(&rag, "msa-scan.pdf").await, kept_before);
        // Recorded as kept under this chunker: nothing is listed for
        // re-chunking any more, and the scan over every chunk's metadata
        // that lists it is skipped from now on.
        let metadata = rag
            .read()
            .await
            .document_metadata(&normalize_source_path(&canonical_path(&uncached)))
            .await
            .expect("metadata");
        assert_eq!(
            metadata
                .get(crate::rag_engine::CHUNKS_KEPT_FROM_KEY)
                .map(String::as_str),
            Some("1")
        );
        assert_eq!(rechunk_count(&rag).await, 0);
        assert!(rag.read().await.rechunk_latched());
        let after_heal = chunk_ids(&rag).await;

        // The next run reads nothing: not the folder's sync, not the
        // upgrade of documents outside the Library.
        let settled = sync_folder(&folder_text, "s1", &store, &rag, || false)
            .await
            .expect("sync");
        assert_eq!(
            (settled.indexed, settled.scans_kept, settled.failures.len()),
            (0, 0, 0),
            "{settled:?}"
        );
        let outside = upgrade_unowned(&rag, &BTreeSet::new(), &store)
            .await
            .expect("upgrade");
        assert_eq!(outside, UpgradeReport::default());
        assert!(rag.read().await.rechunk_latched());
        assert_eq!(chunk_ids(&rag).await, after_heal);
    }

    /// A removal of a Library source asked for while documents outside the
    /// Library are brought up to date goes ahead after one document at most,
    /// and a document its removal took is not indexed back.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_removal_waits_for_one_document_of_the_heal_at_most() {
        let dir = tempfile::tempdir().expect("temp dir");
        let rag = engine(dir.path()).await;
        let store = ManifestStore::in_dir(dir.path().join("sync"));
        let folder = dir.path().join("papers");
        std::fs::create_dir_all(&folder).expect("folder");
        // Indexed before chunks recorded their source: removing the folder's
        // source takes them with it.
        for name in ["a.txt", "b.txt", "c.txt"] {
            let path = folder.join(name);
            std::fs::write(&path, format!("{name}: {PASSAGE}")).expect("file");
            index_as_chunker_one(&rag, &path, "").await;
        }
        let folder_text = canonical_path(&folder).display().to_string();

        let running = tokio::sync::Mutex::new(());
        let turns = std::sync::atomic::AtomicUsize::new(0);
        let started = tokio::sync::Notify::new();
        let removed = tokio::sync::Notify::new();
        let (running, turns, started_ref, removed_ref) = (&running, &turns, &started, &removed);
        let turn = move || async move {
            let n = turns.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if n == 1 {
                // The removal asked for during the first document must be
                // done before the second one starts.
                tokio::time::timeout(std::time::Duration::from_secs(30), removed_ref.notified())
                    .await
                    .expect("the removal waited for more than one document");
            }
            let held = running.lock().await;
            if n == 0 {
                started_ref.notify_one();
            }
            held
        };
        let removal = async {
            started.notified().await;
            let held = running.lock().await;
            rag.write()
                .await
                .delete_library_source("folder-papers", Some(&folder_text), &[])
                .await
                .expect("removed");
            drop(held);
            removed.notify_one();
        };
        let listed = BTreeSet::new();
        let (report, ()) = tokio::join!(
            upgrade_unowned_in_turns(&rag, &listed, &store, turn),
            removal
        );
        let report = report.expect("upgrade");
        assert_eq!(
            (report.reindexed, report.failed.len()),
            (1, 0),
            "one document before the removal, none after: {report:?}"
        );
        assert!(
            rag.read()
                .await
                .document_sources()
                .await
                .expect("sources")
                .is_empty(),
            "nothing the removal took is indexed back"
        );
    }

    /// Each outcome is recorded on the record as it is on disk: one recorded
    /// in between by another run is kept.
    #[test]
    fn heal_failures_are_recorded_on_the_record_as_it_is() {
        let dir = tempfile::tempdir().expect("temp dir");
        let store = ManifestStore::in_dir(dir.path().join("sync"));
        record_heal_outcome(
            &store,
            "a",
            Path::new("A"),
            Some(stamp(1, 1)),
            Err("broken"),
        );
        // Another run (a file source in its own turn) records its failure.
        record_heal_outcome(
            &store,
            "b",
            Path::new("B"),
            Some(stamp(2, 2)),
            Err("locked"),
        );
        let both = store.load_heal_failures();
        assert_eq!(both.keys().collect::<Vec<_>>(), ["a", "b"]);
        assert_eq!(both["a"].failure.reason, "broken");
        assert_eq!(both["a"].chunker_version, CHUNKER_VERSION);
        // The first one is indexed now: only its record goes.
        record_heal_outcome(&store, "a", Path::new("A"), Some(stamp(3, 3)), Ok(()));
        assert_eq!(store.load_heal_failures().keys().collect::<Vec<_>>(), ["b"]);
        // Without a stamp nothing is recorded: it is tried again.
        record_heal_outcome(&store, "c", Path::new("C"), None, Err("gone"));
        assert!(!store.load_heal_failures().contains_key("c"));
        assert!(failed_as_it_is(
            &store.load_heal_failures(),
            "b",
            Some(stamp(2, 2))
        ));
        assert!(!failed_as_it_is(
            &store.load_heal_failures(),
            "b",
            Some(stamp(2, 3))
        ));
        assert!(changed_since_failure(
            &store.load_heal_failures(),
            "b",
            Some(stamp(2, 3))
        ));
    }

    /// A scan of an older chunker that has no chunks (an older chunker made
    /// none) is not kept: there is nothing to keep, so it is read, with OCR
    /// when it needs it. Here OCR cannot read it, so it fails.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_scan_without_chunks_is_read_not_kept() {
        let dir = tempfile::tempdir().expect("temp dir");
        let mut config = crate::config::RAGConfig::default();
        config.data_dir = dir.path().join("data");
        config.embedding.model_dir = dir.path().join("models");
        config.embedding.use_e5 = false;
        config.embedding.dimension = crate::statements::testing::DIM;
        config.ocr.engine = crate::config::OcrEngineChoice::PpOcr;
        let mut engine = RAGEngine::new(config).await.expect("engine");
        engine
            .attach_search_models(crate::rag_engine::SearchModels::from_embedder(Arc::new(
                crate::statements::testing::WordEmbedder::default(),
            )))
            .expect("models");
        let rag = Arc::new(RwLock::new(engine));
        let store = ManifestStore::in_dir(dir.path().join("sync"));
        let folder = dir.path().join("library");
        std::fs::create_dir_all(&folder).expect("folder");
        std::fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR")).join(
                "../shodh-eval/data/scanned/corpus/contracts/lease-saffron-tidewater-scan.pdf",
            ),
            folder.join("msa-scan.pdf"),
        )
        .expect("scan");
        // Recorded as indexed by an older build, with no chunks.
        record_as_on_disk(&store, "s1", &folder);
        let synced = sync_folder(&folder.display().to_string(), "s1", &store, &rag, || false)
            .await
            .expect("sync");
        assert_eq!(
            (synced.scans_kept, synced.indexed, synced.failures.len()),
            (0, 0, 1),
            "{synced:?}"
        );
    }

    /// A scan that failed before and has changed since is read again, never
    /// kept, even when its new reading is not cached: here, with the scan
    /// reader missing, that read fails and is recorded, not counted as kept.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_changed_scan_that_failed_is_read_not_kept() {
        let dir = tempfile::tempdir().expect("temp dir");
        let mut config = crate::config::RAGConfig::default();
        config.data_dir = dir.path().join("data");
        config.embedding.model_dir = dir.path().join("models");
        config.embedding.use_e5 = false;
        config.embedding.dimension = crate::statements::testing::DIM;
        config.ocr.engine = crate::config::OcrEngineChoice::PpOcr;
        let cache = crate::processing::ocr::cache::OcrCache::new(
            config.data_dir.join(crate::rag_engine::OCR_CACHE_DIR),
        );
        let mut engine = RAGEngine::new(config).await.expect("engine");
        engine
            .attach_search_models(crate::rag_engine::SearchModels::from_embedder(Arc::new(
                crate::statements::testing::WordEmbedder::default(),
            )))
            .expect("models");
        let rag = Arc::new(RwLock::new(engine));
        let store = ManifestStore::in_dir(dir.path().join("sync"));
        let uploads = dir.path().join("chat_uploads");
        std::fs::create_dir_all(&uploads).expect("folder");
        let scan = uploads.join("msa-scan.pdf");
        std::fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR")).join(
                "../shodh-eval/data/scanned/corpus/contracts/lease-saffron-tidewater-scan.pdf",
            ),
            &scan,
        )
        .expect("scan");
        let key = normalize_source_path(&canonical_path(&scan));
        cache
            .put(&crate::processing::parser::tests::cached_scan(
                &canonical_path(&scan),
                "The courts at Bengaluru have exclusive jurisdiction over any dispute arising out of or in connection with this agreement.",
            ))
            .expect("cached");
        index_as_chunker_one(&rag, &scan, "chat-uploads:main").await;
        assert!(cache.remove(&key));
        // It failed before, as it was then; it has changed since.
        record_heal_outcome(
            &store,
            &key,
            &scan,
            Some(FileStamp {
                modified_ms: 1,
                size: 1,
            }),
            Err("read before"),
        );
        rag.write()
            .await
            .keep_chunks_of_older_chunker(&key)
            .await
            .expect("kept");

        let report = upgrade_unowned(&rag, &BTreeSet::new(), &store)
            .await
            .expect("upgrade");
        assert_eq!(
            (report.scans_kept, report.reindexed, report.failed.len()),
            (0, 0, 1),
            "{report:?}"
        );
        assert_ne!(report.failed[0].reason, "read before", "read again");
        assert_eq!(
            store.load_heal_failures()[&key].stamp,
            FileStamp::of_file(&scan).expect("stamp"),
            "recorded as it is now"
        );
    }

    /// A Word document holding `text` in one paragraph.
    fn docx(text: &str) -> Vec<u8> {
        use std::io::Write;
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        zip.start_file("word/document.xml", options).expect("entry");
        zip.write_all(
            format!(
                "<w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\"><w:body><w:p><w:r><w:t>{text}</w:t></w:r></w:p></w:body></w:document>"
            )
            .as_bytes(),
        )
        .expect("xml");
        zip.finish().expect("zip").into_inner()
    }

    /// Files added in chats are chunked again too. One that fails does not
    /// stop the next: it is reported, keeps its chunks, and is not tried
    /// again until it changes.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_failing_upload_does_not_stop_the_next() {
        let dir = tempfile::tempdir().expect("temp dir");
        let rag = engine(dir.path()).await;
        let store = ManifestStore::in_dir(dir.path().join("sync"));
        let uploads = dir.path().join("chat_uploads");
        std::fs::create_dir_all(&uploads).expect("folder");
        let broken = uploads.join("report.docx");
        std::fs::write(&broken, docx(PASSAGE)).expect("docx");
        index_as_chunker_one(&rag, &broken, "chat-uploads:main").await;
        std::fs::write(&broken, "not a docx: the archive is gone").expect("broken");
        let good = uploads.join("rules.txt");
        std::fs::write(&good, PASSAGE).expect("file");
        index_as_chunker_one(&rag, &good, "chat-uploads:main").await;
        let good_title = rag
            .read()
            .await
            .document_metadata(&normalize_source_path(&canonical_path(&good)))
            .await
            .expect("metadata")
            .get("title")
            .cloned();
        // An upload whose file is gone: left, its chunks kept.
        let gone = uploads.join("gone.txt");
        std::fs::write(&gone, format!("gone.txt: {PASSAGE}")).expect("file");
        index_as_chunker_one(&rag, &gone, "chat-uploads:main").await;
        std::fs::remove_file(&gone).expect("removed");

        let first = upgrade_unowned(&rag, &BTreeSet::new(), &store)
            .await
            .expect("upgrade");
        assert_eq!(
            (first.reindexed, first.failed.len(), first.left.len()),
            (1, 1, 1),
            "{first:?}"
        );
        assert!(first.failed[0].file.ends_with("report.docx"));
        assert_eq!(
            stored_texts(&rag, "rules.txt").await,
            fresh_texts(&rag, &good, good_title.as_deref()).await
        );
        assert!(stored_texts(&rag, "gone.txt").await[0].ends_with("[cut short]"));
        // The failed and the gone file are recorded as kept: nothing is left
        // to list, and the scan over every chunk's metadata latches off.
        assert_eq!(rechunk_count(&rag).await, 0);
        assert!(rag.read().await.rechunk_latched());
        assert!(
            stored_texts(&rag, "report.docx").await[0].ends_with("[cut short]"),
            "it keeps its chunks"
        );

        // Not tried again while unchanged: its record is reported as it is.
        let broken_key = normalize_source_path(&canonical_path(&broken));
        let mut recorded = store.load_heal_failures();
        recorded
            .get_mut(&broken_key)
            .expect("recorded")
            .failure
            .reason = "recorded".to_string();
        store.save_heal_failures(&recorded).expect("saved");
        let again = upgrade_unowned(&rag, &BTreeSet::new(), &store)
            .await
            .expect("upgrade");
        assert_eq!(again.reindexed, 0);
        assert_eq!(again.failed.len(), 1);
        assert_eq!(again.failed[0].reason, "recorded", "not tried again");
        assert!(
            again.left.is_empty(),
            "the gone file is not looked at again"
        );
        assert!(rag.read().await.rechunk_latched(), "no scan for it either");

        // Changed: tried again, and indexed.
        std::fs::write(
            &broken,
            docx(&format!("{PASSAGE} The gate is locked at night.")),
        )
        .expect("docx");
        let fixed = upgrade_unowned(&rag, &BTreeSet::new(), &store)
            .await
            .expect("upgrade");
        assert_eq!((fixed.reindexed, fixed.failed.len()), (1, 0), "{fixed:?}");
        assert!(store.load_heal_failures().is_empty());
        assert_eq!(rechunk_count(&rag).await, 0);
    }

    fn add_options(skip_indexed: bool) -> crate::indexing::IndexingOptions {
        crate::indexing::IndexingOptions {
            skip_indexed,
            watch_changes: false,
            process_subdirs: true,
            priority: "normal".into(),
            file_types: Vec::new(),
        }
    }

    /// Adds `folder` to the Library as the folder source `source_id`.
    async fn add_folder(
        rag: &RwLock<RAGEngine>,
        store: &ManifestStore,
        folder: &Path,
        source_id: &str,
        skip_indexed: bool,
        listed: &BTreeSet<String>,
    ) -> crate::indexing::IndexingResult {
        crate::indexing::index_folder_adopting(
            &folder.display().to_string(),
            source_id,
            &add_options(skip_indexed),
            rag,
            &crate::indexing::IndexingState::default(),
            None,
            Some(Adoption { store, listed }),
        )
        .await
        .expect("indexed")
    }

    /// Chunk ids by file name: a file indexed again gets new ones.
    async fn chunk_ids(rag: &RwLock<RAGEngine>) -> BTreeMap<String, BTreeSet<String>> {
        let hits = rag
            .read()
            .await
            .list_documents_raw(None, 100_000)
            .await
            .expect("chunks");
        let mut ids: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for hit in hits {
            let name = hit
                .source
                .rsplit('/')
                .next()
                .unwrap_or_default()
                .to_string();
            ids.entry(name).or_default().insert(hit.id);
        }
        ids
    }

    /// A folder of two files synced by the source `old`, which has their
    /// manifest: a source the Library has since lost.
    async fn folder_of_old_source(
        dir: &Path,
        rag: &RwLock<RAGEngine>,
        store: &ManifestStore,
    ) -> PathBuf {
        let folder = dir.join("papers");
        std::fs::create_dir_all(&folder).expect("folder");
        for name in ["a.txt", "b.txt"] {
            std::fs::write(folder.join(name), format!("{name}: {PASSAGE}")).expect("file");
        }
        let synced = sync_folder(&folder.display().to_string(), "old", store, rag, || false)
            .await
            .expect("sync");
        assert_eq!(synced.indexed, 2);
        folder
    }

    fn in_space(space_id: &str) -> crate::types::MetadataFilter {
        crate::types::MetadataFilter {
            space_id: Some(space_id.to_string()),
            ..Default::default()
        }
    }

    /// Adding a folder whose files a lost source indexed takes them over:
    /// nothing is indexed again, the files and their manifest entries move
    /// to the new source, its first sync has nothing to do, and a search
    /// limited to it finds them.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_folder_added_again_adopts_its_indexed_files() {
        let dir = tempfile::tempdir().expect("temp dir");
        let rag = engine(dir.path()).await;
        let store = ManifestStore::in_dir(dir.path().join("sync"));
        let folder = folder_of_old_source(dir.path(), &rag, &store).await;
        let before = chunk_ids(&rag).await;

        let added = add_folder(&rag, &store, &folder, "new", true, &BTreeSet::new()).await;
        assert_eq!(
            (
                added.files_processed,
                added.files_unchanged,
                added.failures.len()
            ),
            (0, 2, 0),
            "{added:?}"
        );
        assert_eq!(chunk_ids(&rag).await, before, "nothing was indexed again");
        assert_eq!(
            indexed(&rag, "new").await.keys().collect::<Vec<_>>(),
            ["a.txt", "b.txt"]
        );
        assert!(indexed(&rag, "old").await.is_empty());
        let a_key = normalize_source_path(&canonical_path(&folder.join("a.txt")));
        let metadata = rag
            .read()
            .await
            .document_metadata(&a_key)
            .await
            .expect("metadata");
        assert_eq!(
            metadata.get("space_id").map(String::as_str),
            Some("new"),
            "the chunks' metadata names the new owner too"
        );

        let stamps: BTreeMap<String, FileStamp> = scan_folder(&canonical_path(&folder))
            .into_iter()
            .map(|(key, (_, stamp))| (key, stamp))
            .collect();
        assert_eq!(store.load("new").expect("manifest").files, stamps);
        let old = store.load("old").expect("manifest");
        assert!(old.files.is_empty() && old.failures.is_empty());

        let synced = sync_folder(&folder.display().to_string(), "new", &store, &rag, || false)
            .await
            .expect("sync");
        assert_eq!((synced.indexed, synced.removed, synced.files), (0, 0, 2));

        let found = rag
            .read()
            .await
            .search_comprehensive("quiet hours evening", 10, Some(in_space("new")))
            .await
            .expect("search");
        assert!(!found.is_empty());
        assert!(found
            .iter()
            .all(|r| r.metadata.get("space_id").map(String::as_str) == Some("new")));
        let outside = rag
            .read()
            .await
            .search_comprehensive("quiet hours evening", 10, Some(in_space("old")))
            .await
            .expect("search");
        assert!(outside.is_empty(), "{outside:?}");
    }

    /// A file changed since it was indexed is indexed again; the others are
    /// adopted.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_changed_file_is_indexed_again_when_its_folder_is_added() {
        let dir = tempfile::tempdir().expect("temp dir");
        let rag = engine(dir.path()).await;
        let store = ManifestStore::in_dir(dir.path().join("sync"));
        let folder = folder_of_old_source(dir.path(), &rag, &store).await;
        let before = chunk_ids(&rag).await;
        touch(
            &folder.join("b.txt"),
            &format!("b.txt: {PASSAGE} The garden gate is locked at night."),
            60,
        );

        let added = add_folder(&rag, &store, &folder, "new", true, &BTreeSet::new()).await;
        assert_eq!(
            (added.files_processed, added.files_unchanged),
            (1, 1),
            "{added:?}"
        );
        let after = chunk_ids(&rag).await;
        assert_eq!(after["a.txt"], before["a.txt"]);
        assert_ne!(after["b.txt"], before["b.txt"]);
        assert_eq!(indexed(&rag, "new").await.len(), 2);
        assert!(indexed(&rag, "old").await.is_empty());
        let synced = sync_folder(&folder.display().to_string(), "new", &store, &rag, || false)
            .await
            .expect("sync");
        assert_eq!((synced.indexed, synced.removed), (0, 0));
    }

    /// Saves a manifest for `source_id` recording the files of `folder` as
    /// they are on disk now.
    fn record_as_on_disk(store: &ManifestStore, source_id: &str, folder: &Path) {
        let files: BTreeMap<String, FileStamp> = scan_folder(&canonical_path(folder))
            .into_iter()
            .map(|(key, (_, stamp))| (key, stamp))
            .collect();
        store
            .save(
                source_id,
                &ManifestRef {
                    folder: &folder.display().to_string(),
                    files: &files,
                    failures: &BTreeMap::new(),
                    chunker_versions: &BTreeMap::new(),
                    added_baseline: true,
                    reread: &BTreeSet::new(),
                    pending_added: &[],
                },
            )
            .expect("manifest");
    }

    /// A file of an older index format is indexed again, not adopted, even
    /// when its manifest shows it unchanged; its current neighbour is adopted.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_file_of_an_older_format_is_not_adopted() {
        let dir = tempfile::tempdir().expect("temp dir");
        let rag = engine(dir.path()).await;
        let store = ManifestStore::in_dir(dir.path().join("sync"));
        let folder = dir.path().join("docs");
        std::fs::create_dir_all(&folder).expect("folder");
        std::fs::write(folder.join("a.txt"), format!("a.txt: {PASSAGE}")).expect("file");
        std::fs::write(folder.join("b.txt"), format!("b.txt: {PASSAGE}")).expect("file");
        index_as_format_one(&rag, &folder.join("a.txt"), "old").await;
        crate::indexing::process_file_with_options(
            &canonical_path(&folder.join("b.txt")),
            "old",
            &rag,
            None,
        )
        .await
        .expect("indexed");
        record_as_on_disk(&store, "old", &folder);
        let before = chunk_ids(&rag).await;

        let added = add_folder(&rag, &store, &folder, "new", true, &BTreeSet::new()).await;
        assert_eq!(
            (added.files_processed, added.files_unchanged),
            (1, 1),
            "{added:?}"
        );
        let after = chunk_ids(&rag).await;
        assert_ne!(after["a.txt"], before["a.txt"], "indexed again");
        assert_eq!(after["b.txt"], before["b.txt"], "adopted");
        assert_eq!(stale_count(&rag).await, 0);
        assert_eq!(indexed(&rag, "new").await.len(), 2);
        assert!(indexed(&rag, "old").await.is_empty());
    }

    /// Without a manifest nothing shows that indexed files are current (a
    /// single-file source, a file added in a chat, a source whose manifest
    /// is gone): they are indexed again, a changed one with its new content,
    /// exactly as before adoption existed.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn files_of_a_source_without_a_manifest_are_indexed_again() {
        let dir = tempfile::tempdir().expect("temp dir");
        let rag = engine(dir.path()).await;
        let store = ManifestStore::in_dir(dir.path().join("sync"));
        let folder = dir.path().join("docs");
        std::fs::create_dir_all(&folder).expect("folder");
        std::fs::write(folder.join("a.txt"), format!("a.txt: {PASSAGE}")).expect("file");
        std::fs::write(
            folder.join("b.txt"),
            "The lease notice period is sixty days for either party. Rent is reviewed every spring, and the landlord repairs the roof and the heating when they fail.",
        )
        .expect("file");
        for (name, owner) in [("a.txt", "file-a"), ("b.txt", "")] {
            crate::indexing::process_file_with_options(
                &canonical_path(&folder.join(name)),
                owner,
                &rag,
                None,
            )
            .await
            .expect("indexed");
        }
        // Changed after it was indexed.
        touch(
            &folder.join("b.txt"),
            "The lease notice period is ninety days for either party. Rent is reviewed every spring, and the landlord repairs the roof and the heating when they fail.",
            60,
        );
        let before = chunk_ids(&rag).await;

        let added = add_folder(&rag, &store, &folder, "new", true, &BTreeSet::new()).await;
        assert_eq!(
            (added.files_processed, added.files_unchanged),
            (2, 0),
            "{added:?}"
        );
        let after = chunk_ids(&rag).await;
        for name in ["a.txt", "b.txt"] {
            assert!(
                after[name].is_disjoint(&before[name]),
                "{name} indexed again"
            );
        }
        assert_eq!(indexed(&rag, "new").await.len(), 2);
        let lease = texts(&rag, "lease notice period").await;
        assert!(lease.iter().any(|t| t.contains("ninety")), "{lease:?}");
        assert!(!lease.iter().any(|t| t.contains("sixty")), "{lease:?}");
        let synced = sync_folder(&folder.display().to_string(), "new", &store, &rag, || false)
            .await
            .expect("sync");
        assert_eq!((synced.indexed, synced.removed), (0, 0));
    }

    /// A source the Library lists keeps its files, and indexing a source
    /// again (without `skip_indexed`) indexes every file and leaves the
    /// manifests alone.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn listed_sources_and_forced_runs_adopt_nothing() {
        let dir = tempfile::tempdir().expect("temp dir");
        let rag = engine(dir.path()).await;
        let store = ManifestStore::in_dir(dir.path().join("sync"));
        let folder = folder_of_old_source(dir.path(), &rag, &store).await;

        let listed = BTreeSet::from(["old".to_string()]);
        let kept = add_folder(&rag, &store, &folder, "new", true, &listed).await;
        assert_eq!((kept.files_processed, kept.files_unchanged), (2, 0));
        assert_eq!(
            store.load("old").expect("manifest").files.len(),
            2,
            "a listed source's manifest is left as it is"
        );
        assert_eq!(
            store.load("new").expect("manifest").files.len(),
            2,
            "the files indexed are recorded"
        );
        let synced = sync_folder(&folder.display().to_string(), "new", &store, &rag, || false)
            .await
            .expect("sync");
        assert_eq!(synced.indexed, 0);

        let before = chunk_ids(&rag).await;
        let forced = add_folder(&rag, &store, &folder, "other", false, &BTreeSet::new()).await;
        assert_eq!((forced.files_processed, forced.files_unchanged), (2, 0));
        let after = chunk_ids(&rag).await;
        for name in ["a.txt", "b.txt"] {
            assert!(
                after[name].is_disjoint(&before[name]),
                "{name} indexed again"
            );
        }
        assert!(store.load("other").is_none(), "no manifest written");
        assert_eq!(store.load("new").expect("manifest").files.len(), 2);
        assert_eq!(indexed(&rag, "other").await.len(), 2);
    }
}
