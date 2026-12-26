//! Bringing the Library in line with Zotero.
//!
//! - **All or nothing to decide.** Everything is read from Zotero first. When anything
//!   fails (Zotero closes, times out, answers oddly, is another person's) nothing changes.
//!   Only an item missing from a complete list is taken out of the Library.
//! - **Only its own.** Documents in the space [`SPACE`] are this connector's. A PDF that
//!   another source holds, or another copy of a paper the Library has, is pointed at and
//!   never read again, moved or removed. The person's files are only ever read.
//! - **Small steps.** The plan is saved before the work, and the work as it goes, so a sync
//!   that is stopped goes on where it was.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;

use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::sync::RwLock;

use super::api::{Key, Library, Listed, ZoteroApi, ZoteroError};
use super::kept::{FileState, Kept, KeptFile, KeptLibrary, KeptPaper};
use super::paper::{self, Paper, Part};
use super::{record, SPACE};
use crate::folder_sync::FileStamp;
use crate::indexing::{folder_file_metadata, index_file_in_run, IndexingRun};
use crate::rag_engine::{normalize_source_path, RAGEngine};
use crate::types::Citation;

/// Steps between two saves of what was done.
const SAVE_EVERY: usize = 20;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[serde(rename_all = "camelCase", tag = "kind", content = "detail")]
pub enum SyncError {
    #[error("{0}")]
    Zotero(ZoteroError),
    #[error("This is not the Zotero library Shodh was connected to.")]
    AnotherLibrary,
    #[error("The search models are not installed yet.")]
    NoSearchModels,
    #[error("The sync was stopped.")]
    Stopped,
    #[error("The Library could not be updated: {0}")]
    Index(String),
}

impl From<ZoteroError> for SyncError {
    fn from(error: ZoteroError) -> Self {
        Self::Zotero(error)
    }
}

/// How far a sync is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    pub done: usize,
    pub total: usize,
    /// The paper being read.
    pub title: String,
}

/// What a sync did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    pub records: usize,
    pub files: usize,
    pub removed: usize,
    /// Zotero's data about a PDF in the Library changed: the citation graph is behind.
    pub citations: bool,
}

pub struct Sync<'a> {
    pub api: &'a ZoteroApi,
    pub rag: &'a RwLock<RAGEngine>,
    pub run: &'a IndexingRun<'a>,
    /// Where [`Kept`] is.
    pub file: &'a Path,
    /// What the person chose, per library.
    pub choice: &'a BTreeMap<Library, Part>,
    /// DOIs of the PDFs that were read for the citation graph, each with its PDF's identity
    /// in the index. Several may share a DOI, and some may have left the Library since.
    pub dois: Vec<(String, String)>,
    /// Try files again that failed before and have not changed.
    pub retry: bool,
    pub progress: &'a (dyn Fn(Progress) + Send + std::marker::Sync),
}

/// The identity a file has in the index.
pub(super) fn source_of(path: &Path) -> String {
    normalize_source_path(path)
}

/// One library as Zotero has it now.
enum Found {
    /// As it was at the last sync.
    Same(KeptLibrary),
    Now {
        library: KeptLibrary,
        papers: HashMap<Key, Paper>,
    },
}

/// Something to put in the Library.
enum Step {
    Record(Library, Key),
    File(Library, Key, usize),
}

impl Sync<'_> {
    pub async fn run(&self) -> Result<Report, SyncError> {
        if !self.rag.read().await.has_search_models() {
            return Err(SyncError::NoSearchModels);
        }
        let file = self.file.to_path_buf();
        let before = blocking(move || Kept::load(&file)).await?;
        let holdings = self.holdings().await?;
        // Whether anything is to be done with Zotero as it was: then its version alone
        // does not settle it.
        let settled = {
            let (before, holdings, retry) = (before.clone(), holdings.clone(), self.retry);
            blocking(move || {
                let mut now = before.libraries.clone();
                let plan = plan(&mut now, &before, holdings, retry);
                plan.steps.is_empty() && plan.remove.is_empty() && now == before.libraries
            })
            .await?
        };
        let (server, found) = self.read(&before, settled).await?;
        let mut papers: HashMap<(Library, Key), Paper> = HashMap::new();
        let mut now = BTreeMap::new();
        for (library, found) in found {
            let kept = match found {
                Found::Same(kept) => kept,
                Found::Now {
                    library: kept,
                    papers: read,
                } => {
                    papers.extend(read.into_iter().map(|(key, p)| ((library, key), p)));
                    kept
                }
            };
            now.insert(library, kept);
        }
        let versions: BTreeMap<Library, Option<u64>> =
            now.iter().map(|(l, k)| (*l, k.version)).collect();
        let retry = self.retry;
        let earlier = before.clone();
        let (libraries, plan) = blocking(move || {
            let plan = plan(&mut now, &earlier, holdings, retry);
            (now, plan)
        })
        .await?;
        let mut kept = Kept {
            server,
            updated: before.updated,
            libraries,
        };
        let mut report = Report {
            citations: kept.known_papers() != before.known_papers(),
            ..Report::default()
        };
        // Saved with no version until it is done: a sync that stops is not taken for whole.
        for library in kept.libraries.values_mut() {
            library.version = None;
        }
        self.save(&kept).await?;
        let done = self.work(&mut kept, &plan, &papers, &mut report).await;
        if done.is_ok() {
            for (library, version) in versions {
                if let Some(kept) = kept.libraries.get_mut(&library) {
                    kept.version = version;
                }
            }
            kept.updated = Some(Utc::now());
        }
        self.save(&kept).await?;
        if report.records + report.files + report.removed > 0 {
            let maintenance = self.rag.read().await.store_maintenance();
            if let Err(e) = maintenance.run().await {
                tracing::warn!(target: "shodh::zotero", error = %format!("{e:#}"), "chunk store not compacted after a Zotero sync");
            }
        }
        done.map(|()| report)
    }

    async fn save(&self, kept: &Kept) -> Result<(), SyncError> {
        let (kept, file) = (kept.clone(), self.file.to_path_buf());
        blocking(move || kept.save(&file))
            .await?
            .map_err(|e| SyncError::Index(e.to_string()))
    }

    async fn holdings(&self) -> Result<Holdings, SyncError> {
        let rows = self
            .rag
            .read()
            .await
            .document_sources()
            .await
            .map_err(|e| SyncError::Index(format!("{e:#}")))?;
        let mut holdings = Holdings::default();
        for row in rows {
            if row.space_id == SPACE {
                holdings.own.insert(row.source);
            } else {
                holdings.others.insert(row.source);
            }
        }
        // Only what another source holds now can stand for a paper: not a PDF that is gone,
        // and not Zotero's own.
        for (doi, source) in &self.dois {
            if holdings.others.contains(source) {
                holdings.dois.insert(doi.clone(), source.clone());
            }
        }
        Ok(holdings)
    }

    /// Everything chosen, from Zotero. Changes nothing.
    async fn read(
        &self,
        before: &Kept,
        settled: bool,
    ) -> Result<(Option<String>, Vec<(Library, Found)>), SyncError> {
        let has_groups = self.choice.keys().any(|l| matches!(l, Library::Group(_)));
        let groups: BTreeSet<u64> = if has_groups {
            self.api.groups().await?.into_iter().map(|g| g.id).collect()
        } else {
            BTreeSet::new()
        };
        let mut server = None;
        let mut named = false;
        let mut found = Vec::new();
        // How many of the known items this Zotero has, and how many it could have had.
        let (mut same, mut known) = (0, 0);
        for (library, part) in self.choice {
            // A group the person left is no longer in Zotero, and neither are its items.
            if matches!(library, Library::Group(id) if !groups.contains(id)) {
                continue;
            }
            let earlier = before.libraries.get(library).filter(|b| b.part == *part);
            let version = earlier.and_then(|b| b.version).filter(|_| settled);
            let listing = match self.api.items(*library, version).await? {
                Listed::Unchanged { server: id } => {
                    self.same_server(before, &mut server, id)?;
                    let earlier = earlier.ok_or(ZoteroError::Unreadable)?;
                    found.push((*library, Found::Same(earlier.clone())));
                    continue;
                }
                Listed::All(listing) => listing,
            };
            named |= listing.server.is_some();
            self.same_server(before, &mut server, listing.server.clone())?;
            if let Some(earlier) = before.libraries.get(library) {
                let keys: HashSet<&str> = listing
                    .items
                    .iter()
                    .filter_map(|i| i["key"].as_str())
                    .collect();
                known += earlier.papers.len();
                same += earlier
                    .papers
                    .keys()
                    .filter(|key| keys.contains(key.as_str()))
                    .count();
            }
            let collections = match part {
                Part::Whole => Vec::new(),
                Part::Collections(_) => self.api.collections(*library).await?,
            };
            found.push((
                *library,
                self.assemble(*library, part, listing.items, collections, listing.version)
                    .await?,
            ));
        }
        // Zotero before version 10 does not say which library it is. Not one known item in
        // it: it is another one, or an empty one, and nobody meant to empty this.
        if !named && known > 0 && same == 0 {
            return Err(SyncError::AnotherLibrary);
        }
        Ok((server, found))
    }

    fn same_server(
        &self,
        before: &Kept,
        server: &mut Option<String>,
        now: Option<String>,
    ) -> Result<(), SyncError> {
        let differs = |known: &Option<String>| known.is_some() && now.is_some() && *known != now;
        if differs(&before.server) || differs(server) {
            return Err(SyncError::AnotherLibrary);
        }
        *server = now.or_else(|| before.server.clone());
        Ok(())
    }

    async fn assemble(
        &self,
        library: Library,
        part: &Part,
        items: Vec<Value>,
        collections: Vec<super::api::Collection>,
        version: Option<u64>,
    ) -> Result<Found, SyncError> {
        let chosen = part.clone();
        let papers = blocking(move || paper::papers(&items, &chosen, &collections))
            .await?
            .ok_or(ZoteroError::Unreadable)?;
        let mut kept = BTreeMap::new();
        for paper in &papers {
            let mut entry = KeptPaper::new(paper);
            for pdf in &paper.pdfs {
                let path = match &pdf.place {
                    Some(place) => Some(place.clone()),
                    None => self.api.file(library, &pdf.key).await?,
                };
                entry.files.push(KeptFile {
                    key: pdf.key.clone(),
                    name: pdf.name.clone(),
                    linked: pdf.linked,
                    path,
                    stamp: None,
                    state: FileState::Waiting,
                });
            }
            kept.insert(paper.key.clone(), entry);
        }
        Ok(Found::Now {
            library: KeptLibrary {
                part: part.clone(),
                version,
                papers: kept,
            },
            papers: papers.into_iter().map(|p| (p.key.clone(), p)).collect(),
        })
    }

    async fn work(
        &self,
        kept: &mut Kept,
        plan: &Plan,
        papers: &HashMap<(Library, Key), Paper>,
        report: &mut Report,
    ) -> Result<(), SyncError> {
        for source in &plan.remove {
            if self.run.stopped() {
                return Err(SyncError::Stopped);
            }
            let mut engine = self.rag.write().await;
            // A folder added meanwhile may have taken the file over.
            let owner = engine.source_owner(source).await;
            if owner.map_err(index_error)?.as_deref() != Some(SPACE) {
                continue;
            }
            engine.delete_by_source(source).await.map_err(index_error)?;
            report.removed += 1;
        }
        let total = plan.steps.len();
        for (done, step) in plan.steps.iter().enumerate() {
            if self.run.wait_while_paused().await {
                return Err(SyncError::Stopped);
            }
            let (Step::Record(library, key) | Step::File(library, key, _)) = step;
            let entry = kept
                .libraries
                .get_mut(library)
                .and_then(|l| l.papers.get_mut(key));
            // Planned from the same papers. One that Zotero did not send again
            // (`Found::Same`) has no step, because then nothing was left to do.
            let (Some(entry), Some(paper)) = (entry, papers.get(&(*library, key.clone()))) else {
                continue;
            };
            (self.progress)(Progress {
                done,
                total,
                title: paper.title.clone(),
            });
            match step {
                Step::Record(..) => {
                    self.put_record(*library, paper).await?;
                    entry.fingerprint = paper.fingerprint();
                    report.records += 1;
                }
                Step::File(_, _, index) => {
                    let Some(file) = entry.files.get_mut(*index) else {
                        continue;
                    };
                    self.read_file(*library, paper, file).await?;
                    report.files += usize::from(file.state == FileState::Read);
                }
            }
            if (done + 1) % SAVE_EVERY == 0 {
                self.save(kept).await?;
            }
        }
        Ok(())
    }

    async fn put_record(&self, library: Library, paper: &Paper) -> Result<(), SyncError> {
        let source = library.link(&paper.key);
        let mut about = record::about(paper, library);
        about.insert("source_type".to_string(), "zotero".to_string());
        let citation = Citation {
            title: paper.title.clone(),
            source: source.clone(),
            ..Citation::default()
        };
        let text = record::text(paper);
        let preparer = self.rag.read().await.file_preparer().map_err(index_error)?;
        // Without the engine's lock, so searches go on.
        let prepared = blocking(move || preparer.prepare_text(&source, &text, about, &citation))
            .await?
            .map_err(index_error)?;
        self.rag
            .write()
            .await
            .commit_file(prepared)
            .await
            .map(|_| ())
            .map_err(index_error)
    }

    /// Reads the PDF where it is. A file that cannot be read is this file's trouble alone.
    async fn read_file(
        &self,
        library: Library,
        paper: &Paper,
        file: &mut KeptFile,
    ) -> Result<(), SyncError> {
        let Some(path) = file.path.clone() else {
            return Ok(());
        };
        let mut about = folder_file_metadata(&path, SPACE);
        about.extend(record::about(paper, library));
        file.stamp = FileStamp::of_file(&path);
        file.state = match index_file_in_run(self.run, self.rag, &path, about, None).await {
            Ok(_) => FileState::Read,
            Err(_) if self.run.stopped() => {
                return Err(SyncError::Stopped);
            }
            Err(reason) => {
                tracing::warn!(
                    target: "shodh::zotero",
                    file = %crate::log_safe::file(&path),
                    reason = %crate::log_safe::scrub(&reason, path.display().to_string()),
                    "a PDF of Zotero could not be read"
                );
                FileState::Failed { reason }
            }
        };
        Ok(())
    }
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

/// What the Library holds, by identity in the index.
#[derive(Debug, Clone, Default)]
struct Holdings {
    own: HashSet<String>,
    others: HashSet<String>,
    dois: HashMap<String, String>,
}

#[derive(Default)]
struct Plan {
    /// Own documents that no item in Zotero needs any more.
    remove: Vec<String>,
    steps: Vec<Step>,
}

/// Decides how every file of `now` stands and what is to be done. Reads the disk, changes
/// nothing on it.
fn plan(
    now: &mut BTreeMap<Library, KeptLibrary>,
    before: &Kept,
    holdings: Holdings,
    retry: bool,
) -> Plan {
    let mut plan = Plan::default();
    let mut files = Vec::new();
    let mut desk = Desk {
        copies: Copies::new(&holdings.others),
        holdings,
        retry,
        wanted: HashSet::new(),
        papers: HashMap::new(),
    };
    for (library, kept) in now {
        for (key, paper) in &mut kept.papers {
            let earlier = before
                .libraries
                .get(library)
                .and_then(|l| l.papers.get(key));
            let link = library.link(key);
            if paper.record {
                let there = desk.holdings.own.contains(&link)
                    && earlier.is_some_and(|e| e.fingerprint == paper.fingerprint);
                desk.wanted.insert(link);
                if !there || paper.fingerprint.is_empty() {
                    paper.fingerprint.clear();
                    plan.steps.push(Step::Record(*library, key.clone()));
                }
            }
            for index in 0..paper.files.len() {
                let (stamp, state) = desk.place(paper, index, earlier);
                if state == FileState::Waiting {
                    files.push(Step::File(*library, key.clone(), index));
                }
                paper.files[index].stamp = stamp;
                paper.files[index].state = state;
            }
        }
    }
    // Records first: they are quick, and make every paper findable.
    plan.steps.extend(files);
    let mut remove: Vec<String> = desk
        .holdings
        .own
        .difference(&desk.wanted)
        .cloned()
        .collect();
    remove.sort();
    plan.remove = remove;
    plan
}

struct Desk {
    holdings: Holdings,
    copies: Copies,
    retry: bool,
    /// Own documents that stay.
    wanted: HashSet<String>,
    /// DOIs of the papers placed so far, with the PDF each has.
    papers: HashMap<String, String>,
}

impl Desk {
    /// How the file `index` of `paper` stands now.
    fn place(
        &mut self,
        paper: &KeptPaper,
        index: usize,
        earlier: Option<&KeptPaper>,
    ) -> (Option<FileStamp>, FileState) {
        let file = &paper.files[index];
        let gone = if file.linked {
            FileState::Moved
        } else {
            FileState::NotDownloaded
        };
        let Some(path) = &file.path else {
            return (None, gone);
        };
        let source = source_of(path);
        let own = self.holdings.own.contains(&source);
        let Some(stamp) = FileStamp::of_file(path) else {
            // What was read of it stays as long as the item does.
            if own {
                self.wanted.insert(source);
            }
            return (None, gone);
        };
        if self.holdings.others.contains(&source) || self.wanted.contains(&source) {
            return (Some(stamp), FileState::InLibrary { source });
        }
        let known = earlier.and_then(|e| e.files.iter().find(|f| f.key == file.key));
        let unchanged = known.filter(|k| k.stamp == Some(stamp) && k.path == file.path);
        if let Some(copy) = self.copy_of(paper, index, path, stamp, unchanged) {
            return (Some(stamp), FileState::InLibrary { source: copy });
        }
        if let (0, Some(doi)) = (index, &paper.doi) {
            self.papers.insert(doi.clone(), source.clone());
        }
        self.wanted.insert(source);
        let state = match (unchanged.map(|k| &k.state), earlier) {
            // Read, and known by the same title, authors, year and DOI.
            (Some(FileState::Read), Some(earlier)) if own && earlier.cited_like(paper) => {
                FileState::Read
            }
            // In the index with no word of how: what was kept is lost, the document is not.
            (None, _) if own && known.is_none() => FileState::Read,
            (Some(failed @ FileState::Failed { .. }), _) if !self.retry => failed.clone(),
            _ => FileState::Waiting,
        };
        (Some(stamp), state)
    }

    /// The document the Library already has for this file, when it is one: the same paper by
    /// its DOI (a paper's first PDF only: the others are its supplements), or a file with
    /// the same bytes.
    fn copy_of(
        &mut self,
        paper: &KeptPaper,
        index: usize,
        path: &Path,
        stamp: FileStamp,
        unchanged: Option<&KeptFile>,
    ) -> Option<String> {
        if let (0, Some(doi)) = (index, &paper.doi) {
            if let Some(source) = self.holdings.dois.get(doi) {
                return Some(source.clone());
            }
            if let Some(source) = self.papers.get(doi) {
                return Some(source.clone());
            }
        }
        match unchanged.map(|k| &k.state) {
            Some(FileState::InLibrary { source }) if self.holdings.others.contains(source) => {
                Some(source.clone())
            }
            Some(FileState::Read) => None,
            _ => self.copies.of(path, stamp),
        }
    }
}

/// The other PDFs of the Library, to recognise a second copy of one by its bytes.
struct Copies {
    sources: Vec<String>,
    by_size: Option<HashMap<u64, Vec<String>>>,
}

impl Copies {
    fn new(sources: &HashSet<String>) -> Self {
        let pdfs = sources
            .iter()
            .filter(|s| !s.contains("://") && s.to_ascii_lowercase().ends_with(".pdf"));
        Self {
            sources: pdfs.cloned().collect(),
            by_size: None,
        }
    }

    fn of(&mut self, path: &Path, stamp: FileStamp) -> Option<String> {
        let sources = &self.sources;
        let by_size = self.by_size.get_or_insert_with(|| {
            let mut by_size: HashMap<u64, Vec<String>> = HashMap::new();
            for source in sources {
                if let Some(stamp) = FileStamp::of_file(Path::new(source)) {
                    by_size.entry(stamp.size).or_default().push(source.clone());
                }
            }
            by_size
        });
        let alike = by_size.get(&stamp.size)?;
        let bytes = digest(path)?;
        alike
            .iter()
            .find(|source| digest(Path::new(source)).as_ref() == Some(&bytes))
            .cloned()
    }
}

fn digest(path: &Path) -> Option<[u8; 32]> {
    let mut hasher = Sha256::new();
    std::io::copy(&mut std::fs::File::open(path).ok()?, &mut hasher).ok()?;
    Some(hasher.finalize().into())
}
