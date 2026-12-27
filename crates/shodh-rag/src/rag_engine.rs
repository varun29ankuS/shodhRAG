use anyhow::{Context, Result};
use regex::Regex;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, LazyLock};
use uuid::Uuid;

use crate::config::RAGConfig;
use crate::embeddings::e5::{E5Config, E5Embeddings, E5Variant, VariantRule};
use crate::embeddings::{index_model, EmbeddingModel, SearchModelsMissing};
use crate::harness::web::relevance::sigmoid;
use crate::lazy_model::LazyModel;
use crate::processing::chunker::{ContextualChunkResult, DocumentContext, TextChunker};
use crate::processing::ocr::SharedOcrModel;
use crate::processing::parser::{
    DocumentParser, OcrProgress, ParsedDocument, OCR_READER_MISSING_KEY, TABLE_CANDIDATES_KEY,
    TABLE_MODEL_KEY,
};
use crate::processing::structure_chunker::{StructureChunker, STRUCTURE_CHUNKER_VERSION};
use crate::reranking::CrossEncoderReranker;
use crate::search::hybrid::{score_aware_rrf, HybridSource};
use crate::search::TextSearch;
use crate::storage::LanceStore;
use crate::types::{
    ChunkRecord, Citation, ComprehensiveResult, DocumentFormat, MetadataFilter, SimpleSearchResult,
};

/// How many results, from how many source files, one stage of a search kept.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SearchStage {
    /// 0-based index of the sub-query the stage belongs to (0 when the query
    /// was not decomposed).
    pub sub_query: usize,
    /// `vector` (nearest chunks), `candidates` (fused vector and keyword
    /// candidates), `content` (bibliography entries dropped unless the query
    /// asks about citations), `thresholded` (score threshold and duplicates
    /// removed: what the reranker reads), `returned` (cut to `k`).
    pub stage: String,
    pub results: usize,
    pub unique_sources: usize,
}

/// What each stage of a search kept, for measuring where results from
/// different files are lost ([`RAGEngine::search_traced`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SearchTrace {
    /// Queries searched: 1, or the sub-queries of a decomposed query.
    pub sub_queries: usize,
    pub stages: Vec<SearchStage>,
}

impl SearchTrace {
    fn record<'a>(
        &mut self,
        sub_query: usize,
        stage: &str,
        sources: impl Iterator<Item = &'a str>,
    ) {
        let mut results = 0;
        let mut unique = std::collections::HashSet::new();
        for source in sources {
            results += 1;
            unique.insert(source);
        }
        self.stages.push(SearchStage {
            sub_query,
            stage: stage.to_string(),
            results,
            unique_sources: unique.len(),
        });
    }

    fn record_results(&mut self, sub_query: usize, stage: &str, results: &[ComprehensiveResult]) {
        self.record(
            sub_query,
            stage,
            results
                .iter()
                .map(|r| r.metadata.get("source_file").map_or("", String::as_str)),
        );
    }
}

/// One document's chunks, embedded and converted to storage records but not
/// yet written. Lets ingestion finish all fallible work before touching the index.
struct PreparedDocument {
    title: String,
    space_id: String,
    records: Vec<ChunkRecord>,
    fts_batch: Vec<(String, String, String, String)>,
    chunk_ids: Vec<Uuid>,
}

/// Parses, chunks and embeds files apart from the engine: copies of its parser,
/// chunkers and embedder (all cheap to clone). Indexing prepares files with it outside
/// the engine lock and takes the lock only to store them ([`RAGEngine::commit_file`]),
/// so searches are not blocked while files are parsed and embedded.
#[derive(Clone)]
pub struct FilePreparer {
    parser: DocumentParser,
    chunker: TextChunker,
    structure_chunker: StructureChunker,
    embeddings: Arc<dyn EmbeddingModel>,
}

/// The redactor of the Library's documents (Recall's rules, emails kept).
static DOCUMENT_REDACTOR: LazyLock<crate::recall::redact::Redactor> =
    LazyLock::new(crate::recall::redact::Redactor::for_documents);

/// Redacts secrets (keys, tokens, passwords, private key blocks) from what each chunk
/// stores, embeds, keyword-indexes and shows: its text, its context and its heading.
/// A chunk without one is left exactly as it was. Every way into the index goes
/// through it ([`prepare_chunks`], and [`FilePreparer::embed_all`]'s joint embedding):
/// files, chat uploads, Slack threads, calendar items, notes.
pub(crate) fn redact_chunks(chunks: &mut [ContextualChunkResult]) {
    for chunk in chunks.iter_mut() {
        let (text, found) = DOCUMENT_REDACTOR.redact_counted(&chunk.text);
        if found > 0 {
            chunk.text = text;
        }
        let (context, found) = DOCUMENT_REDACTOR.redact_counted(&chunk.context);
        if found > 0 {
            chunk.context = context;
        }
        if let Some(heading) = &chunk.heading {
            let (redacted, found) = DOCUMENT_REDACTOR.redact_counted(heading);
            if found > 0 {
                chunk.heading = Some(redacted);
            }
        }
    }
}

/// `text` as a document's chunk would be stored ([`redact_chunks`]): for what is read
/// from a file to a model outside the index (the open-document tool).
pub fn redact_document_text(text: &str) -> String {
    DOCUMENT_REDACTOR.redact(text)
}

/// The fingerprint of the documents' redactor: stored with every chunk
/// ([`REDACTOR_KEY`]), so chunks redacted under other rules are redacted again.
pub fn document_redactor_fingerprint() -> &'static str {
    DOCUMENT_REDACTOR.fingerprint()
}

/// Directory (under the data directory) of the OCR cache.
pub const OCR_CACHE_DIR: &str = "ocr_cache";

/// A scanned file the indexer read without the scan reader (the PP-OCRv6
/// model, not installed): the system OCR read it, or nothing could. Sent to
/// the queue set with [`RAGEngine::set_scan_reader_queue`] so the file can be
/// read again, with the metadata it was indexed with, once the reader is
/// installed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanReaderRequest {
    pub path: std::path::PathBuf,
    pub metadata: HashMap<String, String>,
}

/// A file parsed and chunked, not embedded yet
/// ([`FilePreparer::chunk_with_progress`]).
pub struct ChunkedFile {
    path: std::path::PathBuf,
    source: String,
    chunks: Vec<ContextualChunkResult>,
    title: String,
    metadata: HashMap<String, String>,
    citation: Citation,
    refine: bool,
    scan_reader_missing: bool,
    notice: Option<String>,
    parse_ms: u128,
    chunk_ms: u128,
}

impl ChunkedFile {
    /// The chunks to embed.
    pub fn chunk_count(&self) -> usize {
        self.chunks.len()
    }

    /// The file is a scan the system OCR read because the scan reader is not
    /// installed.
    pub fn scan_reader_missing(&self) -> bool {
        self.scan_reader_missing
    }

    /// What the user should know about how the file was read.
    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }
}

/// What a passing copy of a document stands for: a file fetched from somewhere else, read
/// and then deleted ([`FilePreparer::prepare_copy`]).
#[derive(Debug, Clone)]
pub struct CopyOf {
    /// The document's identity in the index, a `scheme://` id kept exactly as given.
    pub source: String,
    /// Its file name, as the person knows it.
    pub name: String,
    /// Stored on every chunk, with the link to the original.
    pub citation: Citation,
}

/// A file parsed, chunked and embedded, ready for [`RAGEngine::commit_file`].
pub struct PreparedFile {
    path: std::path::PathBuf,
    source: String,
    document: PreparedDocument,
    /// The file has table-candidate pages the table model has not read yet.
    refine: bool,
    /// The file is a scan the system OCR read because the scan reader is not
    /// installed.
    scan_reader_missing: bool,
    /// What the user should know about how the file was read (pages OCR
    /// could not read), when anything.
    notice: Option<String>,
    parse_ms: u128,
    chunk_ms: u128,
    embed_ms: u128,
}

impl PreparedFile {
    /// The file is a scan the system OCR read because the scan reader is not
    /// installed.
    pub fn scan_reader_missing(&self) -> bool {
        self.scan_reader_missing
    }

    /// What the user should know about how the file was read: "pages 4, 9
    /// could not be read" for a scan with pages OCR could not read.
    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }
}

impl FilePreparer {
    /// Parses, chunks and embeds the file at `path` (blocking).
    pub fn prepare(&self, path: &Path, metadata: HashMap<String, String>) -> Result<PreparedFile> {
        self.prepare_with_progress(path, metadata, &|_, _| {})
    }

    /// The text of the file at `path` as the indexer reads it (an image through
    /// OCR), without chunking, embedding or storing it (blocking): a photo a
    /// phone asks about is read, and indexed only if the user keeps it. A file
    /// that may hold secrets is never read.
    pub fn read_text(&self, path: &Path) -> Result<String> {
        if let Some(reason) = crate::indexing::secret_file_reason(path) {
            return Err(crate::indexing::SecretFileKeptBack { reason }.into());
        }
        Ok(self.parser.parse_file(path)?.content)
    }

    /// [`Self::prepare`], reporting OCR's progress through a scanned PDF.
    pub fn prepare_with_progress(
        &self,
        path: &Path,
        metadata: HashMap<String, String>,
        progress: OcrProgress<'_>,
    ) -> Result<PreparedFile> {
        self.embed(self.chunk_with_progress(path, metadata, progress)?)
    }

    /// Parses and chunks the file at `path` without embedding it (blocking),
    /// reporting OCR's progress through a scanned PDF. [`Self::embed_all`]
    /// embeds several such files together.
    pub fn chunk_with_progress(
        &self,
        path: &Path,
        metadata: HashMap<String, String>,
        progress: OcrProgress<'_>,
    ) -> Result<ChunkedFile> {
        // Every way a file reaches the index (a folder, a single file, an upload, a
        // sync) comes through here: a file that may hold secrets is never read.
        if let Some(reason) = crate::indexing::secret_file_reason(path) {
            return Err(crate::indexing::SecretFileKeptBack { reason }.into());
        }
        let parse_started = std::time::Instant::now();
        let parsed = self.parser.parse_file_with_progress(path, progress)?;
        let parse_ms = parse_started.elapsed().as_millis();
        self.chunk_parsed(path, parsed, metadata, parse_ms)
    }

    /// Parses, chunks and embeds the passing copy at `path` as the document it is `of`
    /// (blocking). Nothing of the copy is kept: neither its path, nor an entry in the OCR
    /// cache, nor a place in the table model's queue, which would look for it later.
    pub fn prepare_copy(
        &self,
        path: &Path,
        of: &CopyOf,
        metadata: HashMap<String, String>,
        progress: OcrProgress<'_>,
    ) -> Result<PreparedFile> {
        if let Some(reason) = crate::indexing::secret_file_reason(path) {
            return Err(crate::indexing::SecretFileKeptBack { reason }.into());
        }
        let parse_started = std::time::Instant::now();
        let parsed = self.parser.parse_passing_file(path, progress)?;
        let parse_ms = parse_started.elapsed().as_millis();
        let mut merged_metadata = parsed.metadata.clone();
        merged_metadata.extend(metadata);
        merged_metadata.insert("file_path".to_string(), of.source.clone());
        merged_metadata.remove(DISPLAY_PATH_KEY);
        let mut chunked = self.chunk_known(
            path,
            of.source.clone(),
            &of.name,
            parsed,
            merged_metadata,
            of.citation.clone(),
            parse_ms,
        )?;
        chunked.path = std::path::PathBuf::from(&of.source);
        chunked.refine = false;
        self.embed(chunked)
    }

    /// Chunks and embeds a parsed file (blocking).
    pub fn prepare_parsed(
        &self,
        path: &Path,
        parsed: ParsedDocument,
        metadata: HashMap<String, String>,
        parse_ms: u128,
    ) -> Result<PreparedFile> {
        if let Some(reason) = crate::indexing::secret_file_reason(path) {
            return Err(crate::indexing::SecretFileKeptBack { reason }.into());
        }
        self.embed(self.chunk_parsed(path, parsed, metadata, parse_ms)?)
    }

    /// Chunks a parsed file (blocking).
    fn chunk_parsed(
        &self,
        path: &Path,
        parsed: ParsedDocument,
        metadata: HashMap<String, String>,
        parse_ms: u128,
    ) -> Result<ChunkedFile> {
        let source = normalize_source_path(path);
        let mut merged_metadata = parsed.metadata.clone();
        merged_metadata.extend(metadata);
        // Ensure file_path in metadata matches the canonical source used for
        // deletion when the file is stored. This prevents mismatches if the
        // caller passes a differently-formatted path string.
        merged_metadata.insert("file_path".to_string(), source.clone());
        // The identity above is lowercased on Windows; what the user sees
        // keeps the file system's spelling. A spelling the caller kept from
        // an earlier index stands in when the file system gives none.
        let display = on_disk_spelling(path)
            .or_else(|| {
                merged_metadata
                    .get(DISPLAY_PATH_KEY)
                    .filter(|kept| normalize_source_path(Path::new(kept.as_str())) == source)
                    .cloned()
            })
            .unwrap_or_else(|| canonical_path(path).display().to_string());
        merged_metadata.insert(DISPLAY_PATH_KEY.to_string(), display);

        let citation = Citation {
            title: parsed.title.clone(),
            source: source.clone(),
            ..Citation::default()
        };
        let label = source_label(&source).to_string();
        self.chunk_known(
            path,
            source,
            &label,
            parsed,
            merged_metadata,
            citation,
            parse_ms,
        )
    }

    /// Chunks a parsed file whose identity, name and metadata are settled (blocking).
    #[allow(clippy::too_many_arguments)]
    fn chunk_known(
        &self,
        path: &Path,
        source: String,
        label: &str,
        parsed: ParsedDocument,
        mut merged_metadata: HashMap<String, String>,
        citation: Citation,
        parse_ms: u128,
    ) -> Result<ChunkedFile> {
        let refine = parsed.metadata.contains_key(TABLE_CANDIDATES_KEY)
            && !parsed.metadata.contains_key(TABLE_MODEL_KEY);
        let scan_reader_missing = parsed.metadata.contains_key(OCR_READER_MISSING_KEY);
        let notice = crate::processing::parser::ocr_failed_pages_notice(&parsed.metadata);
        // A title the caller gave is kept unless it is only the file's own
        // name: the parser titles a file named by an id by the title
        // printed in it ([`crate::processing::parser::is_identifier_stem`]).
        let stem = path.file_stem().and_then(|s| s.to_str());
        let title = match merged_metadata.get("title") {
            Some(given) if Some(given.as_str()) != stem => given.clone(),
            _ => parsed.title.clone(),
        };

        // Documents parsed into semantic blocks (PDF, LaTeX, Markdown) are
        // chunked by unit: sections, tables with headers, theorems with their
        // proofs, single references. Form fields and relationships extracted
        // from PDFs, and spreadsheet tables, use the section chunker; other
        // formats, and any document those chunkers find no unit in, fall
        // back to sliding windows over its text.
        let chunk_started = std::time::Instant::now();
        let embedder = self.embeddings.as_ref();
        let count = |text: &str| {
            embedder
                .count_tokens(text)
                .unwrap_or_else(|| crate::embeddings::estimate_tokens(text))
        };
        let structured = parsed.document.as_ref().filter(|d| !d.blocks.is_empty());
        let extension = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or_default()
            .to_lowercase();
        let tabular = crate::processing::tabular::is_spreadsheet_extension(&extension)
            || crate::processing::tabular::is_delimited_extension(&extension);
        let chunk_all = |context: &DocumentContext| {
            let mut chunks = Vec::new();
            if let Some(doc) = structured {
                chunks = self.structure_chunker.chunk(doc, context, &count);
            }
            if !parsed.structured_sections.is_empty() {
                chunks.extend(self.chunker.chunk_structured(
                    &parsed.structured_sections,
                    context,
                    label,
                    &count,
                ));
            }
            if chunks.is_empty() {
                chunks = self
                    .chunker
                    .chunk_with_context(&parsed.content, context, label, &count);
            }
            chunks
        };
        let mut chunks = chunk_in_context(&title, !tabular, &count, &chunk_all);
        if chunks.is_empty() && !parsed.content.trim().is_empty() {
            // Stored as it is, the file would replace its previous chunks
            // with none and count as indexed.
            anyhow::bail!("No chunks were made from the text of {}", path.display());
        }
        // Only structure chunks carry a layout; a document they found no
        // unit in was chunked in windows.
        if chunks.iter().any(|c| c.layout.is_some()) {
            merged_metadata.insert("chunker".to_string(), STRUCTURE_CHUNKER_VERSION.to_string());
        }
        for (index, chunk) in chunks.iter_mut().enumerate() {
            chunk.index = index;
        }
        let chunk_ms = chunk_started.elapsed().as_millis();

        Ok(ChunkedFile {
            path: path.to_path_buf(),
            source,
            chunks,
            title,
            metadata: merged_metadata,
            citation,
            refine,
            scan_reader_missing,
            notice,
            parse_ms,
            chunk_ms,
        })
    }

    /// Embeds a chunked file (blocking).
    pub fn embed(&self, file: ChunkedFile) -> Result<PreparedFile> {
        let embed_started = std::time::Instant::now();
        let document = prepare_chunks(
            self.embeddings.as_ref(),
            file.chunks,
            file.title,
            file.source.clone(),
            &file.metadata,
            &file.citation,
        )?;
        Ok(PreparedFile {
            path: file.path,
            source: file.source,
            document,
            refine: file.refine,
            scan_reader_missing: file.scan_reader_missing,
            notice: file.notice,
            parse_ms: file.parse_ms,
            chunk_ms: file.chunk_ms,
            embed_ms: embed_started.elapsed().as_millis(),
        })
    }

    /// Embeds several chunked files together (blocking): their chunks go to
    /// the model in one call, so small files fill its batches instead of
    /// running a few chunks at a time. Each file's result is in input order.
    /// When the joint call fails, each file is embedded on its own, so one
    /// file the model cannot read fails alone.
    pub fn embed_all(&self, files: Vec<ChunkedFile>) -> Vec<Result<PreparedFile>> {
        if files.len() < 2 {
            return files.into_iter().map(|file| self.embed(file)).collect();
        }
        // Embedded together, not through prepare_chunks: redacted here.
        let mut files = files;
        for file in &mut files {
            redact_chunks(&mut file.chunks);
        }
        let embed_started = std::time::Instant::now();
        let contextualized: Vec<Vec<String>> = files
            .iter()
            .map(|f| f.chunks.iter().map(|c| c.contextualized_text()).collect())
            .collect();
        let texts: Vec<&str> = contextualized
            .iter()
            .flatten()
            .map(String::as_str)
            .collect();
        let vectors = match self.embeddings.embed_documents(&texts) {
            Ok(vectors) if vectors.len() == texts.len() => vectors,
            Ok(vectors) => {
                tracing::warn!(
                    vectors = vectors.len(),
                    chunks = texts.len(),
                    "The embedding model returned a vector count that does not match; embedding each file on its own"
                );
                return files.into_iter().map(|file| self.embed(file)).collect();
            }
            Err(e) => {
                tracing::warn!(error = %format!("{e:#}"), files = files.len(), "Embedding files together failed; embedding each on its own");
                return files.into_iter().map(|file| self.embed(file)).collect();
            }
        };
        let embed_ms = embed_started.elapsed().as_millis();
        let mut vectors = vectors.into_iter();
        files
            .into_iter()
            .zip(contextualized)
            .map(|(file, contextualized)| {
                let own: Vec<Vec<f32>> = vectors.by_ref().take(file.chunks.len()).collect();
                let document = document_from_vectors(
                    file.chunks,
                    contextualized,
                    own,
                    file.title,
                    file.source.clone(),
                    &file.metadata,
                    &file.citation,
                )?;
                Ok(PreparedFile {
                    path: file.path,
                    source: file.source,
                    document,
                    refine: file.refine,
                    scan_reader_missing: file.scan_reader_missing,
                    notice: file.notice,
                    parse_ms: file.parse_ms,
                    chunk_ms: file.chunk_ms,
                    embed_ms,
                })
            })
            .collect()
    }

    /// Chunks and embeds `text`, a document that is no file (a Slack thread), as
    /// [`RAGEngine::add_document`] chunks it (blocking). `source` is kept exactly as
    /// given: a `scheme://` id is no path to normalize. `citation` (with its link) is
    /// stored on every chunk. [`RAGEngine::commit_file`] stores it, replacing whatever
    /// chunks `source` had, so storing the same source twice leaves one copy.
    pub fn prepare_text(
        &self,
        source: &str,
        text: &str,
        metadata: HashMap<String, String>,
        citation: &Citation,
    ) -> Result<PreparedFile> {
        let mut metadata = metadata;
        metadata.insert("file_path".to_string(), source.to_string());
        let title = metadata
            .get("title")
            .cloned()
            .unwrap_or_else(|| "Untitled".to_string());
        let chunk_started = std::time::Instant::now();
        let embedder = self.embeddings.as_ref();
        let count = |t: &str| {
            embedder
                .count_tokens(t)
                .unwrap_or_else(|| crate::embeddings::estimate_tokens(t))
        };
        let chunks = chunk_in_context(&title, true, &count, &|context| {
            self.chunker
                .chunk_with_context(text, context, source_label(source), &count)
        });
        if chunks.is_empty() && !text.trim().is_empty() {
            // Stored as it is, the document would replace its previous chunks with none.
            anyhow::bail!("No chunks were made from the text of {source}");
        }
        let chunk_ms = chunk_started.elapsed().as_millis();
        let embed_started = std::time::Instant::now();
        let document = prepare_chunks(
            embedder,
            chunks,
            title,
            source.to_string(),
            &metadata,
            citation,
        )?;
        Ok(PreparedFile {
            path: std::path::PathBuf::from(source),
            source: source.to_string(),
            document,
            refine: false,
            scan_reader_missing: false,
            notice: None,
            parse_ms: 0,
            chunk_ms,
            embed_ms: embed_started.elapsed().as_millis(),
        })
    }

    /// Embeds a document that is no file whose chunks the caller made (blocking): each
    /// [`GivenChunk`] is stored as one chunk, in order, with its own heading and the
    /// context it is embedded and keyword-indexed with. Used where the unit of a chunk
    /// is the caller's (a turn of a coding session), not the window chunker's. `source`
    /// is kept exactly as given; [`RAGEngine::commit_file`] stores it, replacing whatever
    /// chunks `source` had.
    pub fn prepare_given_chunks(
        &self,
        source: &str,
        title: &str,
        chunks: Vec<GivenChunk>,
        metadata: HashMap<String, String>,
        citation: &Citation,
    ) -> Result<PreparedFile> {
        let mut metadata = metadata;
        metadata.insert("file_path".to_string(), source.to_string());
        metadata.insert("title".to_string(), title.to_string());
        let embed_started = std::time::Instant::now();
        let chunks: Vec<ContextualChunkResult> = chunks
            .into_iter()
            .enumerate()
            .map(|(index, chunk)| {
                let length = chunk.text.len();
                ContextualChunkResult {
                    id: Uuid::new_v4(),
                    text: chunk.text,
                    context: chunk.context,
                    index,
                    heading: Some(chunk.heading),
                    start_offset: 0,
                    end_offset: length,
                    page: None,
                    page_end: None,
                    layout: None,
                }
            })
            .collect();
        let document = prepare_chunks(
            self.embeddings.as_ref(),
            chunks,
            title.to_string(),
            source.to_string(),
            &metadata,
            citation,
        )?;
        Ok(PreparedFile {
            path: std::path::PathBuf::from(source),
            source: source.to_string(),
            document,
            refine: false,
            scan_reader_missing: false,
            notice: None,
            parse_ms: 0,
            chunk_ms: 0,
            embed_ms: embed_started.elapsed().as_millis(),
        })
    }
}

/// One chunk a caller made itself ([`FilePreparer::prepare_given_chunks`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GivenChunk {
    /// What is shown and cited.
    pub text: String,
    /// What precedes the text where it is embedded, keyword-indexed and reranked
    /// (never shown); ends with a line break.
    pub context: String,
    /// The chunk's place in its document, in a few words.
    pub heading: String,
}

/// The chunks of one document, each with its context ([`DocumentContext`]).
/// `chunk` chunks the document under a given context. The document's
/// opening is taken from the start of its first chunk, as chunked under the
/// title alone; the document is then chunked again under title and opening
/// (the context shrinks what fits of the text). A document of one chunk keeps
/// the title alone: its text holds its opening. `with_opening` is false for
/// spreadsheets and delimited files, whose first words are a header row that
/// each of their chunks repeats already.
fn chunk_in_context(
    title: &str,
    with_opening: bool,
    count_tokens: &dyn Fn(&str) -> usize,
    chunk: &dyn Fn(&DocumentContext) -> Vec<ContextualChunkResult>,
) -> Vec<ContextualChunkResult> {
    let titled = DocumentContext::titled(title);
    let chunks = chunk(&titled);
    if !with_opening {
        return chunks;
    }
    let Some(first) = chunks.first().filter(|_| chunks.len() > 1) else {
        return chunks;
    };
    let context = titled.with_opening(&first.text, count_tokens);
    if context.opening.is_none() {
        return chunks;
    }
    chunk(&context)
}

/// Version of what is indexed for a chunk: its text, the context embedded
/// and keyword-indexed with it, and the metadata search reads. Stored with
/// every chunk (`index_format`); chunks without it are format 1. Raise it
/// whenever any of these change, so that what was indexed before is found
/// and indexed again instead of being ranked against chunks made the new way.
///
/// 2: chunks carry the document's opening in their context, and the context
/// is stored (`context`) for the reranker and for rebuilding the keyword index.
/// 3: contexts name a file by its name, never its folders ([`source_label`]),
/// and carry only the names in the document's opening, on every chunk.
///
/// A change to the chunk text itself (what is read from a file and how it
/// is cut) raises [`CHUNKER_VERSION`] instead: a chunk of an older format is
/// brought up to date from its stored text where it can be
/// ([`RAGEngine::upgrade_in_place`]), which a change of the text cannot be.
pub const INDEX_FORMAT: u32 = 3;

/// Chunk metadata key: the [`INDEX_FORMAT`] a chunk was indexed with.
pub const INDEX_FORMAT_KEY: &str = "index_format";

/// Version of how a file's text is read and cut into chunks (the parsers,
/// [`TextChunker`] and [`StructureChunker`]). Stored with every chunk
/// (`chunker_version`); chunks without it are version 1. Raise it whenever
/// the chunk text made from the same file changes: files whose chunks are of
/// an older version are read and chunked again in full
/// ([`RAGEngine::rechunk_sources`]), never upgraded in place from their old
/// text.
///
/// 1: the chunkers before the parsing fixes (labelled `structure-v1`).
/// 2: chunking always makes progress and never drops short text, CJK or
/// one-word units; a page too short for a chunk joins its neighbour; no
/// redundant tail chunks; HTML is read on byte offsets with comments, CDATA
/// and C1 references handled; `.htm` files are indexed.
/// 3: window chunks ([`TextChunker`]) are within the token budget of their
/// text under their context, so code and data are no longer cut off where
/// they are embedded. Structure chunks are as in 2, and those of 2 are
/// raised to 3 in place ([`STRUCTURE_CHUNKS_SINCE`]).
///
/// Redaction ([`redact_chunks`]) is not a chunker version: chunks redacted under
/// other rules are redacted again in place ([`RAGEngine::redact_stored_chunks`],
/// [`REDACTOR_KEY`]), without reading their files again.
pub const CHUNKER_VERSION: u32 = 3;

/// The oldest [`CHUNKER_VERSION`] whose structure chunks ([`StructureChunker`],
/// `unit_kind` set) are the text this build makes of the same file: a version
/// raised since changed only how other chunks are made. Structure chunks of
/// these versions are raised to [`CHUNKER_VERSION`] in place, with their
/// text, vectors and ids kept ([`RAGEngine::raise_current_structure_chunks`]),
/// so a document of structure chunks only is not read or embedded again.
/// Set it to [`CHUNKER_VERSION`] whenever a raise changes structure chunks
/// (their chunker, the parsers, or the token count that budgets them).
pub const STRUCTURE_CHUNKS_SINCE: u32 = 2;

/// Chunk metadata key: the fingerprint of the redactor a chunk was redacted with
/// ([`document_redactor_fingerprint`]). A chunk without it, or with another, is
/// redacted again in place.
pub const REDACTOR_KEY: &str = "redactor";

/// Chunk metadata key: the [`CHUNKER_VERSION`] a chunk was made with, or,
/// for a chunk kept on purpose ([`CHUNKS_KEPT_FROM_KEY`]), the version it was
/// last looked at under.
pub const CHUNKER_VERSION_KEY: &str = "chunker_version";

/// Chunk metadata key: on the chunks of a document kept from an older
/// chunker on purpose ([`RAGEngine::keep_chunks_of_older_chunker`]), the
/// [`CHUNKER_VERSION`] their text was made with. They are not re-read until
/// their file changes or the version is raised again.
pub const CHUNKS_KEPT_FROM_KEY: &str = "chunks_kept_from";

/// The file, in the data directory, that lists the replacements of files a
/// commit began and has not finished ([`RAGEngine::commit_file`]).
pub const REPLACED_CHUNKS_FILE: &str = "replaced_chunks.json";

/// File (in the data directory) keeping the search model's measured speed
/// between loads ([`crate::compute::calibration`]).
pub const SEARCH_SPEED_FILE: &str = "search-speed.json";

/// The file, in the data directory, that lists the files removed from the index
/// whose data the [`LibraryRemovalObserver`] has not confirmed forgetting
/// ([`RAGEngine::settle_forgotten`]).
pub const PENDING_FORGETS_FILE: &str = "pending_forgets.json";

/// Something that keeps data about indexed files and must lose it when a file leaves
/// the library (the evidence tables: their rows, cells and cached quotes). Every
/// removal from the index reports the files that are gone through
/// [`RAGEngine::set_removal_observer`], so no removal can skip it.
pub trait LibraryRemovalObserver: Send + Sync {
    /// Forgets everything kept about `sources`, given as the index spells them
    /// ([`normalize_source_path`]). Must be safe to repeat.
    fn forget_sources(&self, sources: &[String]) -> Result<()>;

    /// Forgets everything kept about every file (the index was reset). Must be safe
    /// to repeat.
    fn forget_all(&self) -> Result<()>;
}

/// The entry of [`PENDING_FORGETS_FILE`] that stands for "every file": a reset whose
/// files could not be listed first. `<` and `>` are not in a Windows file name.
const FORGET_ALL: &str = "<all>";

/// Whether `source` is a file path. A `scheme://` source (a calendar item, a note) is
/// not a paper and is never a row of an evidence table.
fn is_file_source(source: &str) -> bool {
    !source.contains("://")
}

/// The file sources among `sources`, each once.
fn file_sources(sources: impl IntoIterator<Item = String>) -> Vec<String> {
    sources
        .into_iter()
        .filter(|s| is_file_source(s) && s != FORGET_ALL)
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect()
}

/// The removals written down and not confirmed. A record that does not parse is not
/// dropped: it is moved to `pending_forgets.corrupt-<unix seconds>.json` and logged, so
/// nothing is overwritten and the entries can be read by hand. When it cannot be moved
/// the read fails, and nothing is written over it.
fn load_pending_forgets(path: &Path) -> Result<std::collections::BTreeSet<String>> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Default::default()),
        Err(e) => return Err(e.into()),
    };
    match serde_json::from_str(&text) {
        Ok(pending) => Ok(pending),
        Err(parse) => {
            let seconds = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let aside = path.with_file_name(format!("pending_forgets.corrupt-{seconds}.json"));
            std::fs::rename(path, &aside).with_context(|| {
                format!("the pending removals do not parse ({parse}) and could not be moved aside")
            })?;
            tracing::error!(
                error = %parse,
                moved_to = %aside.display(),
                "the pending removals did not parse; kept aside, and the record starts empty"
            );
            Ok(Default::default())
        }
    }
}

/// Writes `sources` as the removals not confirmed (none: the record goes), through a
/// temporary file renamed over the previous record.
fn write_pending_forgets(path: &Path, sources: &std::collections::BTreeSet<String>) -> Result<()> {
    if sources.is_empty() {
        return match std::fs::remove_file(path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        };
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("json.tmp");
    {
        use std::io::Write;
        let mut out = std::fs::File::create(&tmp)?;
        out.write_all(&serde_json::to_vec(sources)?)?;
        // On disk before the rename, so a power loss can't leave an empty record.
        out.sync_all()?;
    }
    std::fs::rename(&tmp, path)?;
    #[cfg(unix)]
    if let Some(parent) = path.parent() {
        std::fs::File::open(parent)?.sync_all()?;
    }
    Ok(())
}

/// A replacement of a file's chunks in progress: written down before the new
/// chunks are stored, dropped once the old ones are gone
/// ([`RAGEngine::settle_replaced`]).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct Replacement {
    /// The file (its index identity).
    source: String,
    /// The ids of the chunks it had before.
    previous_ids: Vec<String>,
}

/// Chunk metadata key: the context the chunk was embedded and keyword-indexed
/// with (see [`ContextualChunkResult::context`]).
pub const CHUNK_CONTEXT_KEY: &str = "context";

/// The context the cross-encoder reads a result's passage with: the context
/// the chunk was embedded with. A chunk indexed before the context was
/// stored ([`INDEX_FORMAT`] 1) is read with its document's title and section,
/// as it was embedded then, until it is indexed again.
fn rerank_context(result: &ComprehensiveResult) -> String {
    if let Some(context) = result.metadata.get(CHUNK_CONTEXT_KEY) {
        return context.clone();
    }
    format1_context(&result.citation.title, result.metadata.get("heading"))
}

/// The context a chunk of [`INDEX_FORMAT`] 1 was embedded with: its
/// document's title and section.
fn format1_context(title: &str, heading: Option<&String>) -> String {
    let mut context = format!("Document: \"{}\". ", title.trim());
    if let Some(heading) = heading.map(|h| h.trim()).filter(|h| !h.is_empty()) {
        context.push_str("Section: ");
        context.push_str(heading);
        context.push_str(". ");
    }
    context
}

/// The text a stored chunk's vector was embedded from (as a passage): the
/// context stored with it and its text, or, for a chunk of [`INDEX_FORMAT`]
/// 1, its document's title and section and its text. Used to embed stored
/// chunks again in another export ([`crate::embeddings::model_switch`]).
pub(crate) fn embedded_text(text: &str, title: &str, metadata_json: &str) -> Result<String> {
    let metadata: HashMap<String, String> = serde_json::from_str(metadata_json)
        .context("the chunk's metadata is not a map of strings")?;
    let context = match metadata.get(CHUNK_CONTEXT_KEY) {
        Some(context) => context.clone(),
        None => format1_context(title, metadata.get("heading")),
    };
    Ok(format!("{context}{text}"))
}

/// How a chunk's context names the file `source`: its file name. The folders
/// a file sits in are the user's, not the document's: in what is embedded,
/// keyword-indexed and reranked they would be words of every chunk of every
/// file there. A `scheme://` source (a calendar item) is kept as it is.
fn source_label(source: &str) -> &str {
    if source.contains("://") {
        return source;
    }
    source.rsplit(['/', '\\']).next().unwrap_or(source)
}

/// A LanceDB filter for the chunks of `source`.
fn source_predicate(source: &str) -> String {
    format!("source = '{}'", source.replace('\'', "''"))
}

/// A LanceDB filter for the chunks that name no OCR engine. serde_json writes
/// keys without spaces and escapes a quote inside a value, so only the key
/// itself matches.
fn no_ocr_engine_recorded() -> String {
    format!(
        "metadata_json NOT LIKE '%\"{}\":\"%'",
        crate::processing::parser::OCR_ENGINE_KEY
    )
}
/// A LanceDB filter for the chunks not indexed with [`INDEX_FORMAT`]. The
/// metadata is serialized by serde_json (no spaces), so the current format
/// appears verbatim as `"index_format":"<n>"`; inside a metadata value its
/// quotes would be escaped, so a value can never match.
fn current_format_excluded() -> String {
    format!("metadata_json NOT LIKE '%\"{INDEX_FORMAT_KEY}\":\"{INDEX_FORMAT}\"%'")
}

/// A LanceDB filter for the chunks not made with [`CHUNKER_VERSION`], matched
/// as [`current_format_excluded`] matches the format.
fn current_chunker_excluded() -> String {
    format!("metadata_json NOT LIKE '%\"{CHUNKER_VERSION_KEY}\":\"{CHUNKER_VERSION}\"%'")
}

/// Embed chunks and build the storage records for one document without
/// touching the stores. Fails (with nothing written) if embedding fails.
fn prepare_chunks(
    embedder: &dyn EmbeddingModel,
    chunks: Vec<ContextualChunkResult>,
    title: String,
    source: String,
    metadata: &HashMap<String, String>,
    citation: &Citation,
) -> Result<PreparedDocument> {
    // Every way into the index passes here: what is stored, embedded and
    // keyword-indexed is redacted first.
    let mut chunks = chunks;
    redact_chunks(&mut chunks);
    // Embed the contextualized text (with document context prefix) for better
    // vector representation
    let contextualized: Vec<String> = chunks.iter().map(|c| c.contextualized_text()).collect();
    let embeddings = if chunks.is_empty() {
        Vec::new()
    } else {
        let chunk_texts: Vec<&str> = contextualized.iter().map(String::as_str).collect();
        embedder.embed_documents(&chunk_texts)?
    };
    document_from_vectors(
        chunks,
        contextualized,
        embeddings,
        title,
        source,
        metadata,
        citation,
    )
}

/// The storage records of one document from its chunks, their contextualized
/// texts and their vectors (in chunk order).
fn document_from_vectors(
    chunks: Vec<ContextualChunkResult>,
    contextualized: Vec<String>,
    embeddings: Vec<Vec<f32>>,
    title: String,
    source: String,
    metadata: &HashMap<String, String>,
    citation: &Citation,
) -> Result<PreparedDocument> {
    let space_id = metadata.get("space_id").cloned().unwrap_or_default();
    if embeddings.len() != chunks.len() || contextualized.len() != chunks.len() {
        anyhow::bail!(
            "the embedding model returned {} vectors for {} chunks of {}",
            embeddings.len(),
            chunks.len(),
            source
        );
    }
    if chunks.is_empty() {
        return Ok(PreparedDocument {
            title,
            space_id,
            records: Vec::new(),
            fts_batch: Vec::new(),
            chunk_ids: Vec::new(),
        });
    }

    let doc_id = Uuid::new_v4();
    let metadata_json = serde_json::to_string(metadata).unwrap_or_else(|_| "{}".to_string());
    let now = chrono::Utc::now().timestamp();

    let mut records = Vec::with_capacity(chunks.len());
    let mut fts_batch = Vec::with_capacity(chunks.len());
    let mut chunk_ids = Vec::with_capacity(chunks.len());

    for (i, ((chunk, embedding), contextualized)) in chunks
        .iter()
        .zip(embeddings)
        .zip(contextualized)
        .enumerate()
    {
        let chunk_id = chunk.id;
        chunk_ids.push(chunk_id);

        let mut per_chunk_meta = metadata.clone();
        per_chunk_meta.insert(INDEX_FORMAT_KEY.to_string(), INDEX_FORMAT.to_string());
        per_chunk_meta.insert(CHUNKER_VERSION_KEY.to_string(), CHUNKER_VERSION.to_string());
        per_chunk_meta.insert(CHUNK_CONTEXT_KEY.to_string(), chunk.context.clone());
        per_chunk_meta.insert(
            REDACTOR_KEY.to_string(),
            document_redactor_fingerprint().to_string(),
        );
        if let Some(heading) = &chunk.heading {
            per_chunk_meta.insert("chunk_type".to_string(), heading.clone());
            per_chunk_meta.insert("heading".to_string(), heading.clone());
        }
        match &chunk.layout {
            Some(layout) => insert_layout_metadata(&mut per_chunk_meta, layout),
            None => insert_page_metadata(&mut per_chunk_meta, chunk.page, chunk.page_end),
        }
        // Extract structured fields (emails, phones, etc.) at ingest time
        for (k, v) in extract_structured_fields(&chunk.text) {
            per_chunk_meta.insert(k, v);
        }
        let per_chunk_meta_json =
            serde_json::to_string(&per_chunk_meta).unwrap_or_else(|_| metadata_json.clone());

        // Citation is stored per chunk so its page survives into search results.
        let chunk_citation = Citation {
            page_numbers: page_numbers_from_metadata(&per_chunk_meta),
            ..citation.clone()
        };
        let citation_json =
            serde_json::to_string(&chunk_citation).unwrap_or_else(|_| "{}".to_string());

        // Store the original text (without context prefix) for display
        records.push(ChunkRecord {
            id: chunk_id.to_string(),
            doc_id: doc_id.to_string(),
            chunk_index: i as u32,
            text: chunk.text.clone(),
            title: title.clone(),
            source: source.clone(),
            heading: chunk.heading.clone().unwrap_or_default(),
            vector: embedding,
            space_id: space_id.clone(),
            metadata_json: per_chunk_meta_json,
            citation_json,
            created_at: now,
        });

        // Index contextualized text in FTS for richer BM25 matching
        fts_batch.push((
            chunk_id.to_string(),
            contextualized,
            title.clone(),
            source.clone(),
        ));
    }

    Ok(PreparedDocument {
        title,
        space_id,
        records,
        fts_batch,
        chunk_ids,
    })
}

/// One native spelling of a path, applied where paths enter the indexer
/// (folder walks, single files, uploads): the platform separator throughout
/// (a folder typed as `C:/Papers` and walked to `C:/Papers\a.pdf` becomes
/// `C:\Papers\a.pdf`), no verbatim `\\?\` prefix, no `.` components,
/// `..` resolved lexically, no trailing separator. Case is preserved; the
/// file system is not consulted.
pub fn canonical_path(path: &Path) -> std::path::PathBuf {
    let raw = path.to_string_lossy();
    let mut text = raw.to_string();
    for (verbatim, replacement) in [
        ("\\\\?\\UNC\\", "\\\\"),
        ("//?/UNC/", "//"),
        ("\\\\?\\", ""),
        ("//?/", ""),
    ] {
        if let Some(rest) = text.strip_prefix(verbatim) {
            text = format!("{replacement}{rest}");
            break;
        }
    }
    if cfg!(windows) {
        text = text.replace('/', "\\");
    }
    let mut out = std::path::PathBuf::new();
    for component in Path::new(&text).components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                let ends_in_name = matches!(
                    out.components().next_back(),
                    Some(std::path::Component::Normal(_))
                );
                if ends_in_name {
                    out.pop();
                } else {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// The identity of an indexed file: its [`canonical_path`] with forward
/// slashes, lowercased on Windows (whose file systems are case-insensitive).
/// Stored as each chunk's `source`, so `delete_by_source` and re-indexing
/// match however the path was spelled. Rows written by older versions under
/// another spelling are removed on re-index (see `legacy_source_spellings`).
pub fn normalize_source_path(path: &Path) -> String {
    let s = canonical_path(path)
        .display()
        .to_string()
        .replace('\\', "/");
    if cfg!(windows) {
        s.to_lowercase()
    } else {
        s
    }
}

/// Chunk metadata key: the indexed file's path as the file system spells it
/// (see [`on_disk_spelling`]), for display. The chunk's `source` and
/// `file_path` stay the identity ([`normalize_source_path`]).
pub const DISPLAY_PATH_KEY: &str = "display_path";

/// The names of a document's file a chunk's metadata keeps
/// ([`RAGEngine::document_names`]); blank values read as absent.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Deserialize)]
pub struct DocumentNames {
    /// [`DISPLAY_PATH_KEY`]: the path as the file system spelled it at indexing.
    #[serde(default, deserialize_with = "non_blank")]
    pub display_path: Option<String>,
    /// The file name in its original case.
    #[serde(default, deserialize_with = "non_blank")]
    pub filename: Option<String>,
}

fn non_blank<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Option<String>, D::Error> {
    let value: Option<String> = serde::Deserialize::deserialize(deserializer)?;
    Ok(value.filter(|v| !v.trim().is_empty()))
}

/// The path of the file at `path` as the file system spells it, in its
/// [`canonical_path`] form: on Windows the case each folder and the file
/// have on disk, however `path` was cased; elsewhere `path` itself, whose
/// case is already the file's. `None` on Windows when the file cannot be
/// resolved (gone, unreadable), or when resolving it reaches the file under
/// another identity (a short `8.3` name expanded, a mapped drive or a
/// junction followed): only a spelling that differs from `path` in case is
/// returned, so it never names the file differently from the index.
pub fn on_disk_spelling(path: &Path) -> Option<String> {
    if !cfg!(windows) {
        return Some(canonical_path(path).display().to_string());
    }
    let resolved = canonical_path(&std::fs::canonicalize(path).ok()?);
    (normalize_source_path(&resolved) == normalize_source_path(path))
        .then(|| resolved.display().to_string())
}

// Compiled-once regex patterns for structured field extraction at ingest time.
// Extracting emails, phones, PAN, GSTIN, amounts, and dates from chunk text
// at zero query-time cost — no LLM needed for field-level extraction.
static RE_EMAIL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)[a-z0-9._%+\-]+@[a-z0-9.\-]+\.[a-z]{2,}").unwrap());
static RE_PHONE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:\+91[\s\-]?)?(?:\d[\s\-]?){10}").unwrap());
static RE_PAN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b[A-Z]{5}\d{4}[A-Z]\b").unwrap());
static RE_GSTIN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b\d{2}[A-Z]{5}\d{4}[A-Z]\d[Z][A-Z0-9]\b").unwrap());
static RE_AMOUNT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:Rs\.?|INR|₹)\s*[\d,]+(?:\.\d{1,2})?").unwrap());
static RE_DATE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b\d{1,2}[/\-\.]\d{1,2}[/\-\.]\d{2,4}\b").unwrap());
static RE_INVOICE_NO: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:invoice|inv|bill)[\s.#:_\-]*(?:no\.?|number)?[\s.#:_\-]*([A-Z0-9/\-]+)")
        .unwrap()
});

/// Extract structured fields from chunk text using regex.
/// Returns key-value pairs to merge into chunk metadata.
/// This runs once at ingest time — zero cost at query time.
/// Record a chunk's source pages in its metadata. Paged chunks get `page`,
/// `page_start` and `page_end`: equal for a chunk of one page, a range for a
/// chunk whose text runs onto a later page (a short page merged with its
/// neighbour, `page_end`); the range keys let consumers treat merged/expanded
/// results uniformly. Unpaged chunks get no page keys.
fn insert_page_metadata(
    meta: &mut HashMap<String, String>,
    page: Option<usize>,
    page_end: Option<usize>,
) {
    if let Some(page) = page {
        let start = page.to_string();
        let end = page_end
            .filter(|&end| end > page)
            .unwrap_or(page)
            .to_string();
        meta.insert("page".to_string(), start.clone());
        meta.insert("page_start".to_string(), start);
        meta.insert("page_end".to_string(), end);
    }
}

/// Record a structured chunk's provenance: page range, bounding boxes (JSON
/// `[{"page":3,"x0":..,"y0":..,"x1":..,"y1":..}]`, PDF points, bottom-left
/// origin), section path (`" > "`-joined), block kinds and unit kind.
fn insert_layout_metadata(
    meta: &mut HashMap<String, String>,
    layout: &crate::processing::structure_chunker::ChunkLayout,
) {
    if let Some(start) = layout.page_start {
        let end = layout.page_end.unwrap_or(start);
        meta.insert("page".to_string(), start.to_string());
        meta.insert("page_start".to_string(), start.to_string());
        meta.insert("page_end".to_string(), end.to_string());
    }
    if !layout.regions.is_empty() {
        let regions: Vec<_> = layout
            .regions
            .iter()
            .map(|r| crate::processing::structure_chunker::ChunkRegion {
                page: r.page,
                bbox: r.bbox.rounded(),
            })
            .collect();
        if let Ok(json) = serde_json::to_string(&regions) {
            meta.insert("bboxes".to_string(), json);
        }
    }
    if !layout.section_path.is_empty() {
        meta.insert("section_path".to_string(), layout.section_path.join(" > "));
    }
    meta.insert("block_kinds".to_string(), layout.block_kinds.join(","));
    meta.insert("unit_kind".to_string(), layout.unit.to_string());
    if layout.incomplete {
        meta.insert(TABLE_INCOMPLETE_KEY.to_string(), "true".to_string());
    }
}

/// Chunk metadata flag: the chunk holds a table whose cells missed part of its
/// region's text, or that region's raw text.
pub const TABLE_INCOMPLETE_KEY: &str = "table_incomplete";

/// Whether a search result should be widened with its neighbouring chunks.
/// Window chunks cut text mid-thought, so their neighbours restore context.
/// Structure chunks (`unit_kind` set) are complete units — a section's
/// paragraphs, a table, a theorem, one bibliography entry — and their page
/// and section labels describe exactly their own text; widening them would
/// cross headings and pages and merge adjacent references.
fn wants_neighbor_expansion(meta: &HashMap<String, String>) -> bool {
    !meta.contains_key("unit_kind")
}

/// Metadata key of a result widened with its neighbouring chunks: where the
/// chunk that matched and each neighbour lie in its snippet ([`SnippetParts`],
/// as JSON). Readers that cut the snippet use it to keep the matched chunk.
pub const SNIPPET_PARTS_KEY: &str = "snippet_parts";

/// A neighbouring chunk joined to a result's snippet: its byte range in the
/// snippet and the pages it covers (`None` for an unpaged chunk).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct NeighborPart {
    pub start: usize,
    pub end: usize,
    #[serde(default)]
    pub pages: Option<(u32, u32)>,
}

/// The parts of a snippet widened with neighbours, as byte ranges in it: the
/// chunk that matched, and the neighbours before and after it in reading order.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct SnippetParts {
    pub matched: (usize, usize),
    pub before: Vec<NeighborPart>,
    pub after: Vec<NeighborPart>,
}

impl SnippetParts {
    /// The parts `meta` records for `snippet`, when they describe it: every
    /// range on char boundaries inside it, in reading order, none overlapping.
    /// `None` for a snippet that was not widened.
    pub fn of(snippet: &str, meta: &HashMap<String, String>) -> Option<Self> {
        let parts: Self = serde_json::from_str(meta.get(SNIPPET_PARTS_KEY)?).ok()?;
        let ranges = parts
            .before
            .iter()
            .map(|p| (p.start, p.end))
            .chain(std::iter::once(parts.matched))
            .chain(parts.after.iter().map(|p| (p.start, p.end)));
        let mut reached = 0;
        for (start, end) in ranges {
            if start < reached
                || end < start
                || end > snippet.len()
                || !snippet.is_char_boundary(start)
                || !snippet.is_char_boundary(end)
            {
                return None;
            }
            reached = end;
        }
        Some(parts)
    }
}

/// The pages a chunk covers, from the metadata written at indexing time
/// (`page_start`/`page_end`, else `page`), lowest first. `None` for an
/// unpaged chunk.
pub fn page_range_from_metadata(meta: &HashMap<String, String>) -> Option<(u32, u32)> {
    let read = |key: &str| meta.get(key).and_then(|v| v.trim().parse::<u32>().ok());
    match (read("page_start"), read("page_end")) {
        (Some(start), Some(end)) => Some((start.min(end), start.max(end))),
        (Some(one), None) | (None, Some(one)) => Some((one, one)),
        (None, None) => read("page").map(|p| (p, p)),
    }
}

/// Appends `piece` to `text`, a line break after what is there, and returns
/// the byte range it took.
fn push_part(text: &mut String, piece: &str) -> (usize, usize) {
    if !text.is_empty() {
        text.push('\n');
    }
    let start = text.len();
    text.push_str(piece);
    (start, text.len())
}

/// Appends `piece`, the text of neighbour `hit` or part of it, to `text`
/// ([`push_part`]) and returns its part.
fn push_neighbor(text: &mut String, piece: &str, hit: &crate::storage::SearchHit) -> NeighborPart {
    let (start, end) = push_part(text, piece);
    let pages = serde_json::from_str::<HashMap<String, String>>(&hit.metadata_json)
        .ok()
        .and_then(|meta| page_range_from_metadata(&meta));
    NeighborPart { start, end, pages }
}

/// Shortest repeat of one chunk's end at the next one's start that is taken
/// for the window overlap, in characters: a shorter one ("the", a number) is
/// as likely a coincidence of two different sentences.
const MIN_OVERLAP_CHARS: usize = 12;

/// Length in bytes of the longest end of `first` that `second` starts with
/// (sliding windows repeat up to `chunk_overlap` bytes of a chunk at the start
/// of the next), when it is at least [`MIN_OVERLAP_CHARS`] long; else 0. On a
/// char boundary of both.
fn overlap_len(first: &str, second: &str) -> usize {
    let longest = first.len().min(second.len());
    (1..=longest)
        .rev()
        .filter(|&len| second.is_char_boundary(len))
        .find(|&len| first.ends_with(&second[..len]))
        .filter(|&len| second[..len].chars().count() >= MIN_OVERLAP_CHARS)
        .unwrap_or(0)
}

/// `core`, the text of chunk `chunk_index`, with the `neighbors` of the same
/// document joined around it in reading order, one line break apart, and
/// where each part lies in the joined text. Text a neighbour repeats of the
/// piece next to it (the windows' overlap) is left out of the neighbour.
fn join_neighbors(
    core: &str,
    chunk_index: u32,
    neighbors: &[crate::storage::SearchHit],
) -> (String, SnippetParts) {
    let mut ordered: Vec<&crate::storage::SearchHit> = neighbors
        .iter()
        .filter(|hit| hit.chunk_index != chunk_index)
        .collect();
    ordered.sort_by_key(|hit| hit.chunk_index);
    let before: Vec<&crate::storage::SearchHit> = ordered
        .iter()
        .copied()
        .filter(|hit| hit.chunk_index < chunk_index)
        .collect();
    let after: Vec<&crate::storage::SearchHit> = ordered
        .iter()
        .copied()
        .filter(|hit| hit.chunk_index > chunk_index)
        .collect();
    let mut text = String::new();
    let mut parts = SnippetParts::default();
    for (i, hit) in before.iter().enumerate() {
        let next = before.get(i + 1).map_or(core, |h| h.text.as_str());
        let piece = &hit.text[..hit.text.len() - overlap_len(&hit.text, next)];
        parts.before.push(push_neighbor(&mut text, piece, hit));
    }
    parts.matched = push_part(&mut text, core);
    for (i, hit) in after.iter().enumerate() {
        let previous = match i {
            0 => core,
            _ => after[i - 1].text.as_str(),
        };
        let piece = &hit.text[overlap_len(previous, &hit.text)..];
        parts.after.push(push_neighbor(&mut text, piece, hit));
    }
    (text, parts)
}

/// The sources holding at least `cap` of `hits`, in first-seen order.
fn crowded_sources(hits: &[crate::storage::SearchHit], cap: usize) -> Vec<String> {
    let mut counts: Vec<(&str, usize)> = Vec::new();
    for hit in hits {
        match counts.iter_mut().find(|(source, _)| *source == hit.source) {
            Some((_, n)) => *n += 1,
            None => counts.push((hit.source.as_str(), 1)),
        }
    }
    counts
        .into_iter()
        .filter(|(_, n)| *n >= cap)
        .map(|(source, _)| source.to_string())
        .collect()
}

/// A LanceDB predicate: `filter` (if any) and none of `sources`.
fn excluding_sources(filter: Option<&str>, sources: &[String]) -> String {
    let list = sources
        .iter()
        .map(|s| format!("'{}'", s.replace('\'', "''")))
        .collect::<Vec<_>>()
        .join(", ");
    let exclusion = format!("source NOT IN ({list})");
    match filter {
        Some(f) if !f.trim().is_empty() => format!("({f}) AND {exclusion}"),
        _ => exclusion,
    }
}

/// The vector hits with `extra` (the search that leaves out crowded files)
/// added, skipping chunks already there. The extra search only widens the
/// pool: when it fails, the query goes on with the first search's hits.
/// Whether the Jaccard similarity of two word sets exceeds `threshold`. It is at
/// most the smaller set's size over the larger's, so a pair whose sizes differ
/// enough is decided without counting the shared words.
fn jaccard_exceeds(
    a: &std::collections::HashSet<&str>,
    b: &std::collections::HashSet<&str>,
    threshold: f32,
) -> bool {
    let (small, large) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    if large.is_empty() || small.len() as f32 / large.len() as f32 <= threshold {
        return false;
    }
    let shared = small.iter().filter(|word| large.contains(*word)).count();
    let union = small.len() + large.len() - shared;
    shared as f32 / union as f32 > threshold
}

fn add_extra_hits(
    hits: &mut Vec<crate::storage::SearchHit>,
    extra: Result<Vec<crate::storage::SearchHit>>,
) {
    match extra {
        Ok(more) => {
            let known: std::collections::HashSet<String> =
                hits.iter().map(|h| h.id.clone()).collect();
            hits.extend(more.into_iter().filter(|h| !known.contains(&h.id)));
        }
        Err(e) => {
            tracing::warn!(error = %e, "The search beyond the crowded files failed; using the first candidates");
        }
    }
}

/// Cuts score-ordered `results` to `pool` candidates. The best
/// `open_share` of the pool is taken in score order, so the chunks a
/// question about one file needs keep their places; the rest of the pool
/// holds at most `cap` candidates of any one file (the open part counted);
/// when other files cannot fill it, the best of the remaining candidates do.
/// Order is kept.
fn limit_per_source(
    results: &mut Vec<ComprehensiveResult>,
    cap: usize,
    open_share: f32,
    pool: usize,
) {
    let open = ((pool as f32) * open_share.clamp(0.0, 1.0)).round() as usize;
    let mut per_source: HashMap<String, usize> = HashMap::new();
    let mut admitted = vec![false; results.len()];
    let mut count = 0;
    for (i, result) in results.iter().enumerate() {
        if count == pool {
            break;
        }
        let source = result
            .metadata
            .get("source_file")
            .cloned()
            .unwrap_or_default();
        let seen = per_source.entry(source).or_insert(0);
        if count < open || *seen < cap {
            *seen += 1;
            admitted[i] = true;
            count += 1;
        }
    }
    for flag in admitted.iter_mut() {
        if count == pool {
            break;
        }
        if !*flag {
            *flag = true;
            count += 1;
        }
    }
    let mut flags = admitted.into_iter();
    results.retain(|_| flags.next().unwrap_or(false));
}

/// Whether a chunk is one bibliography entry.
fn is_reference_entry(meta: &HashMap<String, String>) -> bool {
    meta.get("unit_kind").map(String::as_str) == Some("reference_entry")
}

/// Whether `query` asks about citations or the works behind an idea ("which paper
/// proposed ...", "what does X cite"). Only such queries are answered from
/// bibliography entries; any other query gets content chunks only.
pub fn seeks_references(query: &str) -> bool {
    let lower = query.to_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    let citation_word = words.iter().any(|w| {
        w.starts_with("cite")
            || w.starts_with("citing")
            || w.starts_with("citation")
            || w.starts_with("referenc")
            || w.starts_with("bibliograph")
    });
    let asks_for_origin = words.windows(2).any(|pair| {
        matches!(
            (pair[0], pair[1]),
            (
                "who",
                "proposed" | "introduced" | "invented" | "first" | "wrote" | "authored"
            ) | (
                "which" | "what",
                "paper" | "papers" | "work" | "works" | "article" | "articles"
            ) | ("original", "paper" | "work")
        )
    });
    citation_word || asks_for_origin
}

/// Other spellings under which older versions of the indexer may have stored
/// `path`: the verbatim string, its forward-slash form, and the previous
/// normalization (forward slashes, lowercased on Windows, `\\?\` prefixes and
/// `.` components left in place). Excludes `canonical` itself. A `scheme://` source (a
/// Slack thread) is no path and was never stored under another spelling: none.
fn legacy_source_spellings(path: &Path, canonical: &str) -> Vec<String> {
    if canonical.contains("://") {
        return Vec::new();
    }
    let verbatim = path.display().to_string();
    let slashed = verbatim.replace('\\', "/");
    let previous = if cfg!(windows) {
        slashed.to_lowercase()
    } else {
        slashed.clone()
    };
    let mut out = vec![verbatim, slashed, previous];
    out.retain(|s| s != canonical);
    out.sort();
    out.dedup();
    out
}

/// The owners (`space_id`) of files added in chats start with this: such
/// files belong to no Library folder, so removing a folder never removes
/// them, and to where they were added ([`chat_uploads_source`]), so a
/// workspace's chats see only their own.
pub const CHAT_UPLOADS_PREFIX: &str = "chat-uploads:";

/// The owner of files added in a chat outside every workspace (the main Ask).
pub const CHAT_UPLOADS_MAIN: &str = "chat-uploads:main";

/// The owner an earlier build of this change gave every chat upload; such
/// files are the main Ask's ([`RAGEngine::hand_over_chat_uploads`]).
#[cfg(test)]
const LEGACY_CHAT_UPLOADS: &str = "chat-uploads";

/// The owner of a file added in a chat of `workspace` (`None`: the main
/// Ask): `chat-uploads:<workspace id>`, or [`CHAT_UPLOADS_MAIN`]. `None` for
/// a workspace id that cannot be one (empty, too long, a character other
/// than letters, digits, `-` and `_`, or `main`, which names the main Ask).
pub fn chat_uploads_source(workspace: Option<&str>) -> Option<String> {
    let Some(id) = workspace else {
        return Some(CHAT_UPLOADS_MAIN.to_string());
    };
    let plain = !id.is_empty()
        && id.len() <= 200
        && id != "main"
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    plain.then(|| format!("{CHAT_UPLOADS_PREFIX}{id}"))
}

/// Whether `space_id` owns files added in chats rather than being a source
/// of the Library: such an owner is never removed or indexed as a folder.
pub fn is_chat_uploads(space_id: &str) -> bool {
    space_id == "chat-uploads" || space_id.starts_with(CHAT_UPLOADS_PREFIX)
}

/// Whether chunk metadata (`metadata_json`) is that of a file added in a
/// chat: only the chat upload records `uploaded_at`.
fn added_in_chat(metadata_json: &str) -> bool {
    serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(metadata_json)
        .is_ok_and(|metadata| metadata.contains_key("uploaded_at"))
}

/// The spellings under which an indexer may have stored the file or folder
/// `path` ([`normalize_source_path`] and [`legacy_source_spellings`]),
/// without a trailing separator.
fn source_spellings(path: &Path) -> Vec<String> {
    let canonical = normalize_source_path(path);
    let mut spellings = vec![canonical.clone()];
    spellings.extend(legacy_source_spellings(path, &canonical));
    spellings
        .into_iter()
        .map(|s| s.trim_end_matches(['/', '\\']).to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

/// Whether the stored `source` is one of `spellings` (a file) or lies under
/// one of them (a folder), across a separator: `c:/research/papers` holds
/// `c:/research/papers/a.pdf`, never `c:/research/papers 2024/a.pdf`. Plain
/// string comparison, so no character in a path acts as a wildcard.
fn lies_under(source: &str, spellings: &[String]) -> bool {
    spellings
        .iter()
        .any(|folder| match source.strip_prefix(folder.as_str()) {
            Some(rest) => rest.is_empty() || rest.starts_with('/') || rest.starts_with('\\'),
            None => false,
        })
}

/// Human-readable page label (`"3"` or `"3-5"`) from chunk metadata written by
/// [`insert_page_metadata`]. Returns `None` for unpaged chunks.
pub fn page_numbers_from_metadata(meta: &HashMap<String, String>) -> Option<String> {
    let non_empty = |key: &str| meta.get(key).map(|v| v.trim()).filter(|v| !v.is_empty());
    match (non_empty("page_start"), non_empty("page_end")) {
        (Some(start), Some(end)) if start != end => Some(format!("{}-{}", start, end)),
        (Some(start), _) => Some(start.to_string()),
        (None, Some(end)) => Some(end.to_string()),
        (None, None) => non_empty("page").map(str::to_string),
    }
}

fn extract_structured_fields(text: &str) -> HashMap<String, String> {
    let mut fields = HashMap::new();

    // Emails
    let emails: Vec<String> = RE_EMAIL
        .find_iter(text)
        .map(|m| m.as_str().to_string())
        .collect();
    if !emails.is_empty() {
        fields.insert("extracted_emails".to_string(), emails.join(", "));
    }

    // Phone numbers (basic cleanup: strip non-digit noise)
    let phones: Vec<String> = RE_PHONE
        .find_iter(text)
        .map(|m| {
            m.as_str()
                .chars()
                .filter(|c| c.is_ascii_digit() || *c == '+')
                .collect::<String>()
        })
        .filter(|p| p.len() >= 10)
        .collect();
    if !phones.is_empty() {
        fields.insert("extracted_phones".to_string(), phones.join(", "));
    }

    // PAN numbers
    let pans: Vec<String> = RE_PAN
        .find_iter(text)
        .map(|m| m.as_str().to_string())
        .collect();
    if !pans.is_empty() {
        fields.insert("extracted_pan".to_string(), pans.join(", "));
    }

    // GSTIN
    let gstins: Vec<String> = RE_GSTIN
        .find_iter(text)
        .map(|m| m.as_str().to_string())
        .collect();
    if !gstins.is_empty() {
        fields.insert("extracted_gstin".to_string(), gstins.join(", "));
    }

    // Amounts
    let amounts: Vec<String> = RE_AMOUNT
        .find_iter(text)
        .map(|m| m.as_str().to_string())
        .collect();
    if !amounts.is_empty() {
        fields.insert("extracted_amounts".to_string(), amounts.join("; "));
    }

    // Dates
    let dates: Vec<String> = RE_DATE
        .find_iter(text)
        .map(|m| m.as_str().to_string())
        .collect();
    if !dates.is_empty() {
        fields.insert("extracted_dates".to_string(), dates.join(", "));
    }

    // Invoice numbers
    if let Some(cap) = RE_INVOICE_NO.captures(text) {
        if let Some(inv) = cap.get(1) {
            fields.insert("extracted_invoice_no".to_string(), inv.as_str().to_string());
        }
    }

    fields
}

/// The ONNX models the engine searches with: the E5 embedder (required) and
/// the cross-encoder reranker (optional). Both are only located here (cheap);
/// they load on first use and are dropped again when idle (see
/// [`SharedEmbedder`], [`SharedReranker`]). The E5 model reads ~600 MB, so an
/// app that is only opened, or only browses its library, never holds it.
pub struct SearchModels {
    embeddings: EmbedderSource,
    reranker_dir: Option<std::path::PathBuf>,
    /// The PP-OCRv6 model directory, when the model is installed.
    ocr_dir: Option<std::path::PathBuf>,
}

enum EmbedderSource {
    /// The installed E5 model, loaded on first use.
    E5(E5Config),
    /// A model that is already loaded (tests).
    Loaded(Arc<dyn EmbeddingModel>),
}

impl SearchModels {
    /// Models over an embedder that is already loaded (the app's tests use
    /// a deterministic one), without a reranker or OCR model.
    pub fn from_embedder(embeddings: Arc<dyn EmbeddingModel>) -> Self {
        Self {
            embeddings: EmbedderSource::Loaded(embeddings),
            reranker_dir: None,
            ocr_dir: None,
        }
    }

    /// Whether the E5 files this index needs exist under
    /// `config.embedding.model_dir`: the export it was built with
    /// ([`index_model`]), or, for an index without vectors, fp16 (int8 only when chosen).
    pub fn available(config: &RAGConfig) -> bool {
        let Some(e5) = E5Config::auto_detect(&config.embedding.model_dir) else {
            return false;
        };
        match index_model::read(&config.data_dir) {
            Ok(Some(record)) => e5.with_rule(VariantRule::Index(record.variant)).can_load(),
            // A new library: the standard model (or int8 when chosen and exact).
            Ok(None) => e5
                .with_rule(VariantRule::New(config.embedding.new_library_variant))
                .can_load(),
            // Attached, so the load reports the damaged record.
            Err(_) => true,
        }
    }

    /// The E5 export the index under `config.data_dir` was built with, when
    /// recorded.
    pub fn index_variant(config: &RAGConfig) -> Option<E5Variant> {
        index_model::read(&config.data_dir)
            .ok()
            .flatten()
            .map(|r| r.variant)
    }

    /// Locate the models under `config.embedding.model_dir` (nothing is
    /// loaded). Fails with [`SearchModelsMissing`] when the E5 files are absent.
    pub fn load(config: &RAGConfig) -> Result<Self> {
        let e5_config = E5Config::auto_detect(&config.embedding.model_dir)
            .ok_or(SearchModelsMissing)?
            .with_compute(config.embedding.compute);

        let reranker_dir = if config.features.enable_reranking
            || config.features.enable_cross_encoder
        {
            let dir = config.embedding.model_dir.join("ms-marco-MiniLM-L6-v2");
            match CrossEncoderReranker::check_files(&dir) {
                Ok(()) => Some(dir),
                Err(e) => {
                    tracing::warn!("Reranker not available ({e}), continuing without reranking");
                    None
                }
            }
        } else {
            None
        };
        Ok(Self {
            embeddings: EmbedderSource::E5(e5_config),
            reranker_dir,
            ocr_dir: Self::locate_ocr(config),
        })
    }

    /// The installed OCR model's directory under `config.embedding.model_dir`
    /// (optional: without it scans go to the system OCR).
    fn locate_ocr(config: &RAGConfig) -> Option<std::path::PathBuf> {
        let dir = crate::processing::ocr::model_dir(&config.embedding.model_dir);
        crate::processing::ocr::is_installed(&dir).then_some(dir)
    }

    pub fn dimension(&self) -> usize {
        match &self.embeddings {
            EmbedderSource::E5(config) => config.dimension,
            EmbedderSource::Loaded(model) => model.dimension(),
        }
    }

    pub fn has_reranker(&self) -> bool {
        self.reranker_dir.is_some()
    }
}

/// What indexing says on a processor that cannot run an int8 library's model exactly.
pub const INT8_NOT_EXACT_HERE: &str = "This library uses the faster search model, which this processor can't run exactly, so nothing new is indexed. Use \"Re-index for standard search\" in System status to keep indexing here.";

/// The engine's E5 embedder, loaded on first use and dropped when idle;
/// shared so the idle unloader and the install check reach it without the
/// engine lock.
pub type SharedEmbedder = Arc<LazyModel<E5Embeddings>>;

/// [`EmbeddingModel`] over the lazily loaded E5 model: the first call loads
/// it (seconds, on the calling thread), later calls reuse it until it has
/// been idle long enough to be dropped.
struct LazyEmbeddings {
    model: SharedEmbedder,
    dimension: usize,
}

impl LazyEmbeddings {
    fn loaded(&self) -> Result<Arc<E5Embeddings>> {
        self.model.get().ok_or_else(|| {
            anyhow::anyhow!(
                "The search model could not be loaded (see the log); reinstall it in Settings → Search"
            )
        })
    }

    /// The model, for passages that will be stored: refused for an int8 library on a
    /// processor that cannot run int8 exactly, whose vectors would differ from the
    /// library's (queries still run). System status offers the way back.
    fn writable(&self) -> Result<Arc<E5Embeddings>> {
        let model = self.loaded()?;
        if model.variant() == E5Variant::Int8 && !crate::embeddings::e5::int8_exact() {
            anyhow::bail!(INT8_NOT_EXACT_HERE);
        }
        Ok(model)
    }
}

impl EmbeddingModel for LazyEmbeddings {
    fn embed_query(&self, text: &str) -> Result<Vec<f32>> {
        self.loaded()?.embed_query(text)
    }

    fn embed_document(&self, text: &str) -> Result<Vec<f32>> {
        self.writable()?.embed_document(text)
    }

    fn embed_documents(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
        // Text too short to chunk (a one-line calendar item) reaches here
        // with no passages: never load the model for nothing.
        if texts.is_empty() {
            return Ok(Vec::new());
        }
        self.writable()?.embed_documents(texts)
    }

    fn dimension(&self) -> usize {
        self.dimension
    }

    fn count_tokens(&self, text: &str) -> Option<usize> {
        self.model.get()?.count_tokens(text)
    }

    fn e5_variant(&self) -> Option<E5Variant> {
        self.model.get().map(|m| m.variant())
    }
}

/// Loads the E5 model in the export the index in `data_dir` was built with
/// ([`index_model`]): never another, so vectors are never mixed. With no
/// record yet (`settled`: the index was checked and holds no vectors), the
/// load builds it with `new_library` (fp16 unless the user chose int8) and records
/// it before any vector is stored; a record that cannot be written fails the load.
fn load_for_index(
    config: &E5Config,
    data_dir: &Path,
    settled: &std::sync::atomic::AtomicBool,
    new_library: E5Variant,
) -> Result<E5Embeddings> {
    match index_model::read(data_dir)? {
        Some(record) => {
            E5Embeddings::new(config.clone().with_rule(VariantRule::Index(record.variant)))
        }
        None => {
            if !settled.load(std::sync::atomic::Ordering::SeqCst) {
                anyhow::bail!(
                    "which search model built this library could not be checked at start (see the log); search waits for a restart"
                );
            }
            let model = E5Embeddings::new(config.clone().with_rule(VariantRule::New(new_library)))?;
            index_model::write(data_dir, model.variant(), "first vectors")?;
            Ok(model)
        }
    }
}

/// The E5 model of `variant` under the model root `model_dir`, on the CPU, for
/// a search model switch (it embeds beside the model search uses, and at
/// start before search runs).
pub fn switch_model(model_dir: &Path, variant: E5Variant) -> Result<Arc<dyn EmbeddingModel>> {
    let config = E5Config::auto_detect(model_dir)
        .ok_or(SearchModelsMissing)?
        .with_rule(VariantRule::Index(variant))
        .with_compute(crate::compute::provider::ComputePreference::Cpu);
    Ok(Arc::new(E5Embeddings::new(config)?))
}

/// Records fp16 for an index in `data_dir` that holds vectors (chunks in
/// `store`, or memory statements beside them) and has no record: it was
/// built before records existed, when fp16 was the only export. Returns
/// whether the index's export is known or it is empty (the first load may
/// then choose); `false` when it could not be checked.
async fn settle_index_model(data_dir: &Path, store: &LanceStore) -> bool {
    match index_model::read(data_dir) {
        Ok(Some(_)) => return true,
        Ok(None) => {}
        Err(e) => {
            // The load reports it; nothing is guessed.
            tracing::error!(error = %format!("{e:#}"), "The search index's model record is unreadable");
            return true;
        }
    }
    // A switch's tables with rows and no record: the record was lost, and the
    // library is in them. A new library is never started over it; the model
    // waits (the log says why) and nothing is dropped.
    match crate::embeddings::model_switch::unrecorded_vector_tables(data_dir).await {
        Ok(tables) if !tables.is_empty() => {
            tracing::error!(
                ?tables,
                "search-index-model.json is missing but the library is in these tables; search waits rather than start a new library over it"
            );
            return false;
        }
        Ok(_) => {}
        Err(e) => {
            tracing::error!(error = %format!("{e:#}"), "Checking for a lost search model record failed; the search model waits");
            return false;
        }
    }
    let counted = async {
        let chunks = store.count().await?;
        let statements = store
            .count_table(crate::statements::STATEMENTS_TABLE)
            .await?;
        anyhow::Ok(chunks + statements)
    }
    .await;
    match counted {
        Ok(0) => true,
        Ok(vectors) => {
            match index_model::write(data_dir, E5Variant::Fp16, "built before records") {
                Ok(_) => {
                    tracing::info!(vectors, "An index built before model records: fp16");
                    true
                }
                Err(e) => {
                    tracing::error!(error = %format!("{e:#}"), "Recording the search index's model failed");
                    false
                }
            }
        }
        Err(e) => {
            tracing::error!(error = %format!("{e:#}"), "Counting the indexed vectors failed; the search model waits");
            false
        }
    }
}

/// The engine's cross-encoder, shared so other rankers use the model without
/// taking the engine lock. Loaded on first use and dropped when idle; not
/// available until the search models are attached, or when reranking is off.
pub type SharedReranker = Arc<LazyModel<CrossEncoderReranker>>;

pub struct RAGEngine {
    store: LanceStore,
    text_search: TextSearch,
    /// `None` until the search models are installed and attached; search and
    /// indexing then fail with [`SearchModelsMissing`]. The installed E5 model
    /// sits behind [`Self::embedder`] and loads on first use.
    /// Shared (`Arc`) so other stores, such as the statement store, embed with the same
    /// model without holding the engine lock during inference.
    embeddings: Option<Arc<dyn EmbeddingModel>>,
    /// The E5 model behind `embeddings` (empty for a test embedder); its slot
    /// lives as long as the engine, so the idle unloader keeps one handle.
    embedder: SharedEmbedder,
    /// `embeddings` is the E5 model in [`Self::embedder`] (not a test embedder).
    embedder_e5: bool,
    /// The index's E5 export is recorded, or the index was checked and holds
    /// no vectors ([`settle_index_model`]); until then the model does not
    /// load without a record.
    index_model_settled: Arc<std::sync::atomic::AtomicBool>,
    /// What runs the search model and how fast ([`Self::compute_status`]).
    compute_status: Arc<crate::compute::status::ComputeStatus>,
    chunker: TextChunker,
    structure_chunker: StructureChunker,
    parser: DocumentParser,
    config: RAGConfig,
    /// The cross-encoder, shared with other rankers (web and paper results)
    /// through [`Self::reranker_handle`]; filled when models are attached.
    reranker: SharedReranker,
    /// The PP-OCRv6 model the parser reads scans with; filled when the models
    /// are attached and it is installed. Loaded on the first scanned page.
    ocr: SharedOcrModel,
    /// The OCR child process, when scans are read out of process
    /// ([`Self::use_ocr_worker`]); it reads with the model in `ocr`'s place.
    ocr_worker: Option<Arc<crate::processing::ocr::worker::OcrWorker>>,
    /// The child reading legacy Office files ([`Self::office_worker`]).
    office_worker: Option<Arc<crate::processing::ocr::worker::OcrWorker>>,
    /// What OCR read from indexed scans (see [`crate::processing::ocr::cache`]),
    /// emptied of files as they leave the index.
    ocr_cache: Arc<crate::processing::ocr::cache::OcrCache>,
    /// PDFs indexed by the fast parser that have table-candidate pages are sent
    /// here, for the table model to refine in the background (see
    /// [`crate::table_refinement`]).
    refinement_queue: Option<tokio::sync::mpsc::UnboundedSender<std::path::PathBuf>>,
    /// Scans read without the scan reader are reported here (see
    /// [`ScanReaderRequest`]).
    scan_reader_queue: Option<tokio::sync::mpsc::UnboundedSender<ScanReaderRequest>>,
    /// Ranks library files by the citation graph for queries about papers, methods or
    /// citations: a third list fused into search (see [`crate::search::graph_fusion`]).
    source_ranker: Option<Arc<dyn crate::search::graph_fusion::SourceRanker>>,
    /// [`Self::stale_sources`] found every chunk in the current [`INDEX_FORMAT`].
    no_stale_chunks: Arc<std::sync::atomic::AtomicBool>,
    /// [`Self::rechunk_sources`] found every chunk of the current [`CHUNKER_VERSION`].
    no_rechunk_chunks: Arc<std::sync::atomic::AtomicBool>,
    /// [`Self::raise_current_structure_chunks`] raised every structure chunk
    /// of a version since [`STRUCTURE_CHUNKS_SINCE`] to [`CHUNKER_VERSION`].
    structure_chunks_raised: Arc<std::sync::atomic::AtomicBool>,
    /// Told which files left the index, after every removal (see
    /// [`LibraryRemovalObserver`]).
    removal_observer: Option<Arc<dyn LibraryRemovalObserver>>,
    /// Tests: the next listing of the index in [`Self::clear_all_data`] fails.
    #[cfg(test)]
    fail_source_listing: std::sync::atomic::AtomicBool,
    /// Tests: the next keyword-index removal in [`Self::delete_by_source`] fails.
    #[cfg(test)]
    fail_text_removal: std::sync::atomic::AtomicBool,
    /// Tests: the next [`Self::commit_file`] fails before it stores anything.
    #[cfg(test)]
    fail_next_store: std::sync::atomic::AtomicBool,
    /// Tests: the next keyword-index write of a commit fails (after LanceDB took the chunks).
    #[cfg(test)]
    fail_next_keyword_index: std::sync::atomic::AtomicBool,
    /// Tests: removing replaced chunks fails while set.
    #[cfg(test)]
    fail_replaced_removal: std::sync::atomic::AtomicBool,
}

impl RAGEngine {
    /// Open the stores and, when the model files are present, attach the
    /// search models (located, not loaded: they load on first search or
    /// indexing). Without them (first run) the engine starts in a degraded
    /// state: stores, listing and deletion work; search and indexing return
    /// [`SearchModelsMissing`] until [`Self::attach_search_models`]. A model
    /// that is present but fails to load is logged when first used and then
    /// treated the same way, so a damaged model never prevents the app from
    /// starting.
    pub async fn new(config: RAGConfig) -> Result<Self> {
        std::fs::create_dir_all(&config.data_dir).ok();

        // A switch to another search model whose tables are built completes
        // before anything opens them (see `model_switch`).
        let model_dir = config.embedding.model_dir.clone();
        match crate::embeddings::model_switch::finish_pending(&config.data_dir, move |variant| {
            switch_model(&model_dir, variant)
        })
        .await
        {
            Ok(Some(record)) => tracing::info!(
                variant = record.variant.label(),
                "The library now searches with the new search model"
            ),
            Ok(None) => {}
            Err(e) => tracing::error!(
                error = %format!("{e:#}"),
                "The search model switch did not complete; the library keeps its current model"
            ),
        }
        let documents_table = match index_model::tables(&config.data_dir) {
            Ok((documents, _)) => documents,
            Err(e) => {
                // The model refuses to load on such a record, so nothing is
                // embedded; the chunks stay listable.
                tracing::error!(error = %format!("{e:#}"), "The search index's model record is unreadable");
                index_model::DOCUMENTS_TABLE.to_string()
            }
        };

        let lance_path = config
            .data_dir
            .join(crate::embeddings::model_switch::LANCE_DIR);
        let store = LanceStore::open(
            lance_path.to_str().unwrap_or("./lance_data"),
            config.embedding.dimension,
            &documents_table,
        )
        .await
        .context("Failed to initialize LanceDB store")?;

        let text_search = TextSearch::new(config.data_dir.to_str().unwrap_or("./data"))
            .context("Failed to initialize Tantivy search")?;

        // Before any model is attached: which export built this index.
        let settled = settle_index_model(&config.data_dir, &store).await;

        let models = if config.embedding.use_e5 && SearchModels::available(&config) {
            match SearchModels::load(&config) {
                Ok(models) => Some(models),
                Err(e) => {
                    tracing::error!(
                        model_dir = %config.embedding.model_dir.display(),
                        error = %format!("{e:#}"),
                        "Search models failed to load; starting without search"
                    );
                    None
                }
            }
        } else {
            tracing::warn!(
                model_dir = %config.embedding.model_dir.display(),
                "Search models are not installed; starting without search"
            );
            None
        };

        let chunker = TextChunker::new(
            config.chunking.chunk_size,
            config.chunking.chunk_overlap,
            config.chunking.min_chunk_size,
        )
        .with_max_tokens(config.chunking.max_tokens);

        let structure_chunker = StructureChunker::new(config.chunking.max_tokens);
        let ocr = crate::processing::ocr::shared_ocr_model();
        let ocr_cache = Arc::new(crate::processing::ocr::cache::OcrCache::new(
            config.data_dir.join(OCR_CACHE_DIR),
        ));
        let parser = DocumentParser::new()
            .with_ocr(ocr.clone(), config.ocr.clone())
            .with_ocr_cache(ocr_cache.clone());
        let mut engine = Self {
            store,
            text_search,
            embeddings: None,
            embedder: Arc::new(
                // A Core ML session costs a compile to build again, and the
                // search it serves stalls on the CPU meanwhile.
                LazyModel::new("embedder").keep_loaded_while(E5Embeddings::holds_core_ml),
            ),
            embedder_e5: false,
            index_model_settled: Arc::new(std::sync::atomic::AtomicBool::new(settled)),
            compute_status: Default::default(),
            chunker,
            structure_chunker,
            parser,
            config,
            reranker: Arc::new(LazyModel::new("reranker")),
            ocr,
            ocr_worker: None,
            office_worker: None,
            ocr_cache,
            refinement_queue: None,
            scan_reader_queue: None,
            source_ranker: None,
            no_stale_chunks: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            no_rechunk_chunks: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            structure_chunks_raised: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            removal_observer: None,
            #[cfg(test)]
            fail_source_listing: std::sync::atomic::AtomicBool::new(false),
            #[cfg(test)]
            fail_text_removal: std::sync::atomic::AtomicBool::new(false),
            #[cfg(test)]
            fail_next_store: std::sync::atomic::AtomicBool::new(false),
            #[cfg(test)]
            fail_next_keyword_index: std::sync::atomic::AtomicBool::new(false),
            #[cfg(test)]
            fail_replaced_removal: std::sync::atomic::AtomicBool::new(false),
        };
        if let Some(models) = models {
            if let Err(e) = engine.attach_search_models(models) {
                tracing::error!(error = %e, "Search models rejected; starting without search");
            }
        }

        // After schema migration the Tantivy index is empty but LanceDB still
        // has all the chunks.  Rebuild the text index so searches work immediately.
        if engine.text_search.is_empty() {
            let lance_count = engine.store.count().await.unwrap_or(0);
            if lance_count > 0 {
                tracing::info!(
                    lance_chunks = lance_count,
                    "Tantivy index empty — rebuilding from LanceDB"
                );
                if let Err(e) = engine.rebuild_text_index().await {
                    tracing::error!(error = %e, "Failed to rebuild Tantivy index from LanceDB");
                }
            }
        }
        // Chunks a commit replaced just before the app last closed.
        if let Err(e) = engine.settle_replaced().await {
            tracing::warn!(error = %format!("{e:#}"), "replaced chunks not removed yet");
        }

        Ok(engine)
    }

    /// The shared slot holding the cross-encoder once it is loaded. The
    /// handle stays valid for the engine's life; read it at use time, since
    /// models attached later fill the same slot.
    pub fn reranker_handle(&self) -> SharedReranker {
        self.reranker.clone()
    }

    /// The slot holding the OCR model once it is loaded (for idle unloading).
    /// Valid for the engine's life; models attached later fill the same slot.
    pub fn ocr_handle(&self) -> SharedOcrModel {
        self.ocr.clone()
    }

    /// Points the OCR slot at the installed model under the model directory,
    /// or empties it when the model is not installed. Returns whether it is
    /// installed. Called on attach and after an install.
    pub fn attach_ocr_model(&self) -> bool {
        let dir = SearchModels::locate_ocr(&self.config);
        self.set_ocr_dir(dir.clone());
        dir.is_some()
    }

    /// Points OCR at the model in `dir` (`None`: not installed): the
    /// in-process slot and, when there is one, the OCR child.
    fn set_ocr_dir(&self, dir: Option<std::path::PathBuf>) {
        if let Some(worker) = &self.ocr_worker {
            worker.set_model_dir(dir.clone());
        }
        match dir {
            Some(dir) => self
                .ocr
                .set_loader(move || crate::processing::ocr::PpOcr::load(&dir)),
            None => self.ocr.uninstall(),
        }
    }

    /// Reads scans and images from now on in an OCR child process started
    /// with `command` ([`crate::processing::ocr::worker`]) instead of in this
    /// process. Returns the worker, for idle stopping. Call before the engine
    /// is shared.
    pub fn use_ocr_worker(
        &mut self,
        command: crate::processing::ocr::worker::WorkerCommand,
    ) -> Arc<crate::processing::ocr::worker::OcrWorker> {
        let worker = Arc::new(crate::processing::ocr::worker::OcrWorker::new(
            command.clone(),
        ));
        if self.ocr.available() {
            worker.set_model_dir(SearchModels::locate_ocr(&self.config));
        }
        // Legacy Word and PowerPoint files are read in a child of their own, with
        // a memory cap, so one that makes the reader hang or exhaust memory stops
        // only that child.
        let office = Arc::new(
            crate::processing::ocr::worker::OcrWorker::new(command)
                .with_memory_limit(crate::processing::ocr::worker::OFFICE_MEMORY_LIMIT),
        );
        self.parser = std::mem::take(&mut self.parser)
            .with_ocr_worker(worker.clone())
            .with_office_worker(office.clone());
        self.ocr_worker = Some(worker.clone());
        self.office_worker = Some(office);
        worker
    }

    /// The child reading legacy Word and PowerPoint files, when
    /// [`Self::use_ocr_worker`] set one up (for idle stopping).
    pub fn office_worker(&self) -> Option<Arc<crate::processing::ocr::worker::OcrWorker>> {
        self.office_worker.clone()
    }

    /// The directory of the PP-OCRv6 model scans are read with (`None`: not
    /// installed, or the models are not attached): the OCR child's when there
    /// is one ([`Self::use_ocr_worker`]). The app starts its screen OCR worker
    /// ([`crate::processing::ocr::worker::screen_ocr_worker`]) with it.
    pub fn ocr_model_dir(&self) -> Option<std::path::PathBuf> {
        match &self.ocr_worker {
            Some(worker) => worker.model_dir(),
            None if self.ocr.available() => SearchModels::locate_ocr(&self.config),
            None => None,
        }
    }

    /// The slot holding the E5 model once it is loaded (for idle unloading and
    /// the install check). Valid for the engine's life; models attached later
    /// fill the same slot.
    pub fn embedder_handle(&self) -> SharedEmbedder {
        self.embedder.clone()
    }

    /// Loads the E5 model ahead of a question and runs it at the lengths questions have, so
    /// the question's own does not wait for the load or for a graphics card to compile the
    /// model (indexing loads it, but runs other lengths). Returns whether the model is ready:
    /// `false` when it is not installed or did not run. Blocking (seconds): call from a
    /// blocking thread, without the engine lock.
    pub fn warm_up(embedder: &SharedEmbedder) -> bool {
        let Some(model) = embedder.get() else {
            return false;
        };
        if let Err(e) = model.prepare_for_questions() {
            tracing::warn!(error = %format!("{e:#}"), "The search model did not run ahead of a question");
            return false;
        }
        true
    }

    /// Whether the search models are attached (search and indexing work). The
    /// E5 model may not be in memory yet: it loads on first use. A model that
    /// failed to load counts as missing, so setup is offered again.
    pub fn has_search_models(&self) -> bool {
        self.embeddings.is_some() && (!self.embedder_e5 || self.embedder.available())
    }

    /// Whether the reranker is installed (it loads on first use and runs on
    /// the CPU).
    pub fn reranker_installed(&self) -> bool {
        self.reranker.available()
    }

    /// Whether the PP-OCRv6 scan reader is installed (it runs on the CPU;
    /// without it scans go to the system OCR).
    pub fn scan_reader_installed(&self) -> bool {
        self.ocr.available()
    }

    /// What runs the search model and how fast; shared, so the app reads it
    /// without the engine lock.
    pub fn compute_status(&self) -> Arc<crate::compute::status::ComputeStatus> {
        self.compute_status.clone()
    }

    /// Whether the search model may use a graphics card. A change drops the
    /// loaded model: the next use loads it on the new target. Returns
    /// whether anything changed.
    pub fn set_compute_preference(
        &mut self,
        preference: crate::compute::provider::ComputePreference,
    ) -> Result<bool> {
        if self.config.embedding.compute == preference {
            return Ok(false);
        }
        // The cards are tried again: a card that failed under the old
        // setting gets another chance.
        crate::compute::calibration::forget(&self.config.data_dir.join(SEARCH_SPEED_FILE));
        let previous = self.config.embedding.compute;
        self.config.embedding.compute = preference;
        if self.embedder_e5 {
            // Only the embedder: the reranker and OCR do not depend on it.
            match E5Config::auto_detect(&self.config.embedding.model_dir) {
                Some(config) => self.set_embedder_loader(config),
                None => {
                    self.config.embedding.compute = previous;
                    return Err(SearchModelsMissing.into());
                }
            }
        }
        Ok(true)
    }

    /// The E5 model of `config` loads on first use, on this engine's compute
    /// setting, reporting to its status and calibration file.
    fn set_embedder_loader(&mut self, mut config: E5Config) {
        config.compute = self.config.embedding.compute;
        config.status = Some(self.compute_status.clone());
        config.calibration_file = Some(self.config.data_dir.join(SEARCH_SPEED_FILE));
        let data_dir = self.config.data_dir.clone();
        let settled = self.index_model_settled.clone();
        let new_library = self.config.embedding.new_library_variant;
        self.embedder
            .set_loader(move || load_for_index(&config, &data_dir, &settled, new_library));
        self.embedder_e5 = true;
    }

    /// The search model export a library without vectors is built with
    /// (fp16 unless the user opted in to int8). A library that has vectors
    /// keeps its own export; the loader is replaced only while this one has
    /// none yet.
    pub fn set_new_library_variant(&mut self, variant: E5Variant) -> Result<()> {
        if self.config.embedding.new_library_variant == variant {
            return Ok(());
        }
        self.config.embedding.new_library_variant = variant;
        if self.embedder_e5 && index_model::read(&self.config.data_dir)?.is_none() {
            match E5Config::auto_detect(&self.config.embedding.model_dir) {
                Some(config) => self.set_embedder_loader(config),
                None => return Err(SearchModelsMissing.into()),
            }
        }
        Ok(())
    }

    /// Attach models loaded with [`SearchModels::load`]. Fails when the
    /// embedding dimension differs from the vector store's.
    pub fn attach_search_models(&mut self, models: SearchModels) -> Result<()> {
        let dimension = models.dimension();
        if dimension != self.config.embedding.dimension {
            anyhow::bail!(
                "embedding model produces {dimension}-dimensional vectors but the index uses {}",
                self.config.embedding.dimension
            );
        }
        self.embeddings = Some(match models.embeddings {
            EmbedderSource::E5(config) => {
                self.set_embedder_loader(config);
                Arc::new(LazyEmbeddings {
                    model: self.embedder.clone(),
                    dimension,
                })
            }
            EmbedderSource::Loaded(model) => {
                self.embedder.uninstall();
                self.embedder_e5 = false;
                model
            }
        });
        match models.reranker_dir {
            Some(dir) => self
                .reranker
                .set_loader(move || CrossEncoderReranker::new(&dir)),
            None => self.reranker.uninstall(),
        }
        self.set_ocr_dir(models.ocr_dir);
        tracing::info!(
            dimension,
            reranker = self.reranker.available(),
            ocr = self.ocr.available(),
            "Search models attached"
        );
        Ok(())
    }

    fn require_embeddings(&self) -> Result<&dyn EmbeddingModel> {
        self.embeddings
            .as_deref()
            .ok_or_else(|| SearchModelsMissing.into())
    }

    /// Ingest a document from raw content
    pub async fn add_document(
        &mut self,
        content: &str,
        _format: DocumentFormat,
        metadata: HashMap<String, String>,
        citation: Citation,
    ) -> Result<Vec<Uuid>> {
        self.require_embeddings()?;
        let title = metadata
            .get("title")
            .cloned()
            .unwrap_or_else(|| "Untitled".to_string());
        let source = metadata
            .get("file_path")
            .or_else(|| metadata.get("source"))
            .cloned()
            .unwrap_or_default();

        // Contextual chunking: prepend document-level context to each chunk
        // before embedding for better retrieval (Anthropic's contextual retrieval approach)
        let embedder = self.require_embeddings()?;
        let count = |text: &str| {
            embedder
                .count_tokens(text)
                .unwrap_or_else(|| crate::embeddings::estimate_tokens(text))
        };
        let chunks = chunk_in_context(&title, true, &count, &|context| {
            self.chunker
                .chunk_with_context(content, context, source_label(&source), &count)
        });
        let prepared = prepare_chunks(embedder, chunks, title, source, &metadata, &citation)?;
        self.store_prepared(prepared).await
    }

    /// Ingest a document from a file path.
    ///
    /// The file is parsed, chunked and embedded *before* any previously indexed
    /// chunks for the same source are touched, so a file that fails to parse or
    /// embed leaves its existing index entries intact. The replacement is then
    /// stored as [`Self::commit_file`] stores it: the new chunks first, the old
    /// ones removed after, so the file never has no chunks in between.
    ///
    /// This parses and embeds while the caller holds the engine. Indexing that
    /// shares the engine prepares with [`Self::file_preparer`] instead and stores
    /// with [`Self::commit_file`].
    pub async fn add_document_from_file(
        &mut self,
        path: &Path,
        metadata: HashMap<String, String>,
    ) -> Result<Vec<Uuid>> {
        let file = self.file_preparer()?.prepare(path, metadata)?;
        self.commit_file(file).await
    }

    /// What prepares files apart from the engine. Fails with [`SearchModelsMissing`]
    /// until the search models are attached.
    pub fn file_preparer(&self) -> Result<FilePreparer> {
        let embeddings = self
            .embeddings
            .clone()
            .ok_or_else(|| anyhow::Error::from(SearchModelsMissing))?;
        Ok(FilePreparer {
            parser: self.parser.clone(),
            chunker: self.chunker.clone(),
            structure_chunker: self.structure_chunker.clone(),
            embeddings,
        })
    }

    /// Stores a prepared file, replacing its previous chunks, and queues it for the
    /// table model when it has table-candidate pages.
    ///
    /// The new chunks are stored first; only then are the previous ones
    /// removed (by id, in LanceDB and the keyword index), so a failure or a
    /// quit at any point never leaves the file without chunks. A failure
    /// while storing leaves the previous chunks as they were. The file and
    /// its previous chunk ids are written down before anything is stored
    /// ([`REPLACED_CHUNKS_FILE`]): a quit or a failure before the old chunks
    /// are gone leaves both copies until the next commit or the next start
    /// removes the old ones ([`Self::settle_replaced`]), or keeps them when
    /// nothing new was stored. Rows
    /// written before paths were canonicalized may carry another spelling of
    /// the same file; they are replaced too, so nothing duplicates.
    pub async fn commit_file(&mut self, file: PreparedFile) -> Result<Vec<Uuid>> {
        let store_started = std::time::Instant::now();
        if let Err(e) = self.settle_replaced().await {
            tracing::warn!(error = %format!("{e:#}"), "replaced chunks not removed yet");
        }
        let mut previous = self.chunk_ids_of(&file.source).await?;
        for legacy in legacy_source_spellings(&file.path, &file.source) {
            previous.extend(self.chunk_ids_of(&legacy).await?);
        }
        // Written down before anything is stored, so a quit or a failure at
        // any later point is finished by `settle_replaced`.
        let written = !previous.is_empty() && self.begin_replacement(&file.source, &previous);
        if !previous.is_empty() && !written {
            // Without the record a quit after storing would leave both copies
            // for good: keep the previous chunks and let the file be retried.
            anyhow::bail!(
                "could not record the replacement of {}'s chunks; its index entries are unchanged",
                file.source
            );
        }
        let before: std::collections::HashSet<String> = previous.iter().cloned().collect();
        let ids = match self.store_document(&file.document, &before).await {
            Ok(ids) => ids,
            Err(e) => {
                // Nothing was stored: the previous chunks are the file's still.
                if written {
                    self.end_replacement(&file.source);
                }
                return Err(e);
            }
        };
        let kept: std::collections::HashSet<String> = ids.iter().map(Uuid::to_string).collect();
        previous.retain(|id| !kept.contains(id));
        let removed = if previous.is_empty() {
            true
        } else {
            match self.delete_chunk_ids(&previous).await {
                Ok(()) => true,
                Err(e) if written => {
                    tracing::warn!(
                        error = %format!("{e:#}"),
                        chunks = previous.len(),
                        "replaced chunks not removed yet; they are removed at the next commit or start"
                    );
                    false
                }
                Err(e) => return Err(e.context("the replaced chunks could not be removed")),
            }
        };
        if written && removed {
            self.end_replacement(&file.source);
        }
        tracing::info!(
            source = %crate::log_safe::file(&file.source),
            chunks = ids.len(),
            parse_ms = file.parse_ms,
            chunk_ms = file.chunk_ms,
            embed_ms = file.embed_ms,
            store_ms = store_started.elapsed().as_millis(),
            "Indexed file"
        );
        if file.refine {
            if let Some(queue) = &self.refinement_queue {
                // A closed queue only means no refinement runs; the index is complete.
                let _ = queue.send(file.path);
            }
        }
        Ok(ids)
    }

    /// [`Self::commit_file`] for several files at once, with the same
    /// guarantees for each: their previous chunks are looked up in one query,
    /// their replacements written down in one record, their new chunks
    /// stored in one write to LanceDB and one keyword-index commit, and the
    /// replaced chunks removed in one more. A file is stored only when the
    /// whole write is. When the lookup, the record or the write fails, each
    /// file is committed on its own instead, so a file the store rejects
    /// fails alone. A write that LanceDB took and the keyword index did not is
    /// undone ([`Self::write_chunks`]). Results are in input order.
    pub async fn commit_files(&mut self, files: Vec<PreparedFile>) -> Vec<Result<Vec<Uuid>>> {
        if files.len() < 2 {
            let mut results = Vec::with_capacity(files.len());
            for file in files {
                results.push(self.commit_file(file).await);
            }
            return results;
        }
        let store_started = std::time::Instant::now();
        if let Err(e) = self.settle_replaced().await {
            tracing::warn!(error = %format!("{e:#}"), "replaced chunks not removed yet");
        }
        let spellings: Vec<Vec<String>> = files
            .iter()
            .map(|f| {
                let mut all = vec![f.source.clone()];
                all.extend(legacy_source_spellings(&f.path, &f.source));
                all
            })
            .collect();
        let wanted: Vec<String> = spellings.iter().flatten().cloned().collect();
        let previous_by_source = match self.chunk_ids_by_source(&wanted).await {
            Ok(found) => found,
            Err(e) => {
                tracing::warn!(error = %format!("{e:#}"), "previous chunks not looked up together; committing each file on its own");
                return self.commit_each(files).await;
            }
        };
        let previous: Vec<Vec<String>> = spellings
            .iter()
            .map(|names| {
                names
                    .iter()
                    .filter_map(|name| previous_by_source.get(name))
                    .flatten()
                    .cloned()
                    .collect()
            })
            .collect();
        let replacing: Vec<(String, Vec<String>)> = files
            .iter()
            .zip(&previous)
            .filter(|(_, previous)| !previous.is_empty())
            .map(|(file, previous)| (file.source.clone(), previous.clone()))
            .collect();
        // Written down before anything is stored, as for one file.
        if !replacing.is_empty() && !self.begin_replacements(&replacing) {
            return self.commit_each(files).await;
        }
        let replaced_sources: Vec<String> = replacing.into_iter().map(|(s, _)| s).collect();
        let before: std::collections::HashSet<String> =
            previous.iter().flatten().cloned().collect();
        let written = {
            let documents: Vec<&PreparedDocument> = files.iter().map(|f| &f.document).collect();
            self.store_documents(&documents, &before).await
        };
        let stored = match written {
            Ok(stored) => stored,
            Err(e) => {
                // Nothing was stored. One file the store rejects must not fail
                // the others: each is committed on its own.
                tracing::warn!(error = %format!("{e:#}"), files = files.len(), "storing files together failed; committing each on its own");
                self.end_replacements(&replaced_sources);
                return self.commit_each(files).await;
            }
        };
        let mut rest = Vec::with_capacity(files.len());
        for file in files {
            rest.push((
                file.path,
                file.source,
                file.refine,
                file.parse_ms,
                file.chunk_ms,
                file.embed_ms,
            ));
        }
        let mut obsolete = Vec::new();
        for (ids, previous) in stored.iter().zip(previous) {
            let kept: std::collections::HashSet<String> = ids.iter().map(Uuid::to_string).collect();
            obsolete.extend(previous.into_iter().filter(|id| !kept.contains(id)));
        }
        let removed = obsolete.is_empty()
            || match self.delete_chunk_ids(&obsolete).await {
                Ok(()) => true,
                Err(e) => {
                    tracing::warn!(
                        error = %format!("{e:#}"),
                        chunks = obsolete.len(),
                        "replaced chunks not removed yet; they are removed at the next commit or start"
                    );
                    false
                }
            };
        if removed {
            self.end_replacements(&replaced_sources);
        }
        let store_ms = store_started.elapsed().as_millis();
        let mut results = Vec::with_capacity(stored.len());
        for (ids, (path, source, refine, parse_ms, chunk_ms, embed_ms)) in
            stored.into_iter().zip(rest)
        {
            tracing::info!(
                source = %crate::log_safe::file(&source),
                chunks = ids.len(),
                parse_ms,
                chunk_ms,
                embed_ms,
                batch_store_ms = store_ms,
                "Indexed file"
            );
            if refine {
                if let Some(queue) = &self.refinement_queue {
                    // A closed queue only means no refinement runs; the index is complete.
                    let _ = queue.send(path);
                }
            }
            results.push(Ok(ids));
        }
        results
    }

    /// [`Self::commit_file`] for each of `files` in turn.
    async fn commit_each(&mut self, files: Vec<PreparedFile>) -> Vec<Result<Vec<Uuid>>> {
        let mut results = Vec::with_capacity(files.len());
        for file in files {
            results.push(self.commit_file(file).await);
        }
        results
    }

    /// Reports every scan indexed from now on without the scan reader to
    /// `queue` ([`ScanReaderRequest`]).
    pub fn set_scan_reader_queue(
        &mut self,
        queue: tokio::sync::mpsc::UnboundedSender<ScanReaderRequest>,
    ) {
        self.scan_reader_queue = Some(queue);
    }

    /// Reports a scan read without the scan reader (see
    /// [`Self::set_scan_reader_queue`]); nothing happens without a queue.
    pub fn report_scan_reader_missing(&self, path: &Path, metadata: HashMap<String, String>) {
        if let Some(queue) = &self.scan_reader_queue {
            // A closed queue only means nobody offers the reader.
            let _ = queue.send(ScanReaderRequest {
                path: path.to_path_buf(),
                metadata,
            });
        }
    }

    /// The parser the indexer reads files with (its OCR included), for
    /// readers of indexed files that must see what the index saw.
    pub fn parser(&self) -> DocumentParser {
        self.parser.clone()
    }

    /// Sends every PDF indexed from now on that has table-candidate pages to `queue`.
    pub fn set_refinement_queue(
        &mut self,
        queue: tokio::sync::mpsc::UnboundedSender<std::path::PathBuf>,
    ) {
        self.refinement_queue = Some(queue);
    }

    /// Fuses the citation graph's ranking of library files into every search from now
    /// on (`None` removes it).
    pub fn set_source_ranker(
        &mut self,
        ranker: Option<Arc<dyn crate::search::graph_fusion::SourceRanker>>,
    ) {
        self.source_ranker = ranker;
    }

    /// Reports every file that leaves the index from now on to `observer` (`None`
    /// stops). Call [`Self::settle_forgotten`] after setting it, to finish what an
    /// earlier run could not.
    pub fn set_removal_observer(&mut self, observer: Option<Arc<dyn LibraryRemovalObserver>>) {
        self.removal_observer = observer;
    }

    /// Where the removals the observer has not confirmed are written down.
    fn pending_forgets_path(&self) -> std::path::PathBuf {
        self.config.data_dir.join(PENDING_FORGETS_FILE)
    }

    /// Writes down, before they are removed, the files about to leave the index (or
    /// [`FORGET_ALL`]), so a quit or a failure between the removal and the report cannot
    /// lose them: the next report (or [`Self::settle_forgotten`]) drops the ones that are
    /// still indexed. The file work runs on the blocking pool.
    async fn begin_forget(&self, entries: Vec<String>) {
        if self.removal_observer.is_none() || entries.is_empty() {
            return;
        }
        let path = self.pending_forgets_path();
        let written = tokio::task::spawn_blocking(move || -> Result<()> {
            let mut pending = load_pending_forgets(&path)?;
            let known = pending.len();
            pending.extend(entries);
            if pending.len() == known {
                return Ok(());
            }
            write_pending_forgets(&path, &pending)
        })
        .await;
        match written {
            Ok(Ok(())) => {}
            Ok(Err(e)) => tracing::error!(
                error = %format!("{e:#}"),
                "pending removals not written down; they are reported only while the app runs"
            ),
            Err(e) => tracing::error!(error = %e, "writing the pending removals failed"),
        }
    }

    /// The files of `sources` that still have chunks in the index. Reads only the
    /// files asked for, 500 at a time.
    async fn still_indexed(&self, sources: &[String]) -> Result<std::collections::HashSet<String>> {
        let mut indexed = std::collections::HashSet::new();
        for batch in sources.chunks(500) {
            let quoted: Vec<String> = batch
                .iter()
                .map(|s| format!("'{}'", s.replace('\'', "''")))
                .collect();
            let predicate = format!("source IN ({})", quoted.join(", "));
            for row in self.store.document_sources_where(Some(&predicate)).await? {
                indexed.insert(row.source);
            }
        }
        Ok(indexed)
    }

    /// Tells the removal observer that `removed` left the index, together with the
    /// files an earlier removal could not report. `removed_for_sure` says the removal
    /// of `removed` succeeded (nothing is listed to check it); otherwise, and for the
    /// recorded files, the index is asked which files still have chunks, and those are
    /// not reported (a file added back, or only partly removed, is still in the
    /// library; it is dropped from the record). Called whatever the removal's outcome
    /// was, so a removal that failed halfway still forgets what it did remove.
    ///
    /// A report that fails is logged and kept in [`PENDING_FORGETS_FILE`], and tried
    /// again by the next removal and by [`Self::settle_forgotten`]. The observer and the
    /// record run on the blocking pool; the engine lock is held meanwhile, because the
    /// index is read under it and the report must not outlive an answer the caller is
    /// still waiting for. Returns the files the observer confirmed.
    async fn forget_removed(&self, removed: &[String], removed_for_sure: bool) -> usize {
        let Some(observer) = self.removal_observer.clone() else {
            return 0;
        };
        let removed: Vec<String> = file_sources(removed.iter().cloned());
        let path = self.pending_forgets_path();
        let load_path = path.clone();
        let loaded = tokio::task::spawn_blocking(move || load_pending_forgets(&load_path)).await;
        let (recorded, can_record) = match loaded {
            Ok(Ok(recorded)) => (recorded, true),
            Ok(Err(e)) => {
                tracing::error!(error = %format!("{e:#}"), "pending removals unreadable");
                (Default::default(), false)
            }
            Err(e) => {
                tracing::error!(error = %e, "reading the pending removals failed");
                (Default::default(), false)
            }
        };
        if removed.is_empty() && recorded.is_empty() {
            return 0;
        }
        let wants_all = recorded.contains(FORGET_ALL);
        let mut to_check: Vec<String> = file_sources(recorded.iter().cloned());
        let mut gone = std::collections::BTreeSet::new();
        let mut pending = std::collections::BTreeSet::new();
        if removed_for_sure {
            gone.extend(removed.iter().cloned());
        } else {
            to_check.extend(removed.iter().cloned());
        }
        if !to_check.is_empty() {
            match self.still_indexed(&to_check).await {
                Ok(indexed) => gone.extend(to_check.into_iter().filter(|s| !indexed.contains(s))),
                Err(e) => {
                    tracing::error!(
                        error = %format!("{e:#}"),
                        "could not tell which removed files are back in the index"
                    );
                    pending.extend(to_check);
                }
            }
        }
        let mut forget_all = false;
        if wants_all {
            match self.store.count().await {
                Ok(0) => forget_all = true,
                Ok(_) => tracing::warn!(
                    "a reset was recorded but the index has files; they are not forgotten"
                ),
                Err(e) => {
                    tracing::error!(error = %format!("{e:#}"), "could not tell whether the index is empty");
                    pending.insert(FORGET_ALL.to_string());
                }
            }
        }
        let gone: Vec<String> = gone.into_iter().collect();
        let reported = tokio::task::spawn_blocking(move || {
            let mut confirmed = 0;
            if forget_all {
                if let Err(e) = observer.forget_all() {
                    tracing::error!(
                        error = %format!("{e:#}"),
                        "the evidence tables did not forget everything; will retry"
                    );
                    pending.insert(FORGET_ALL.to_string());
                }
            }
            if !gone.is_empty() {
                match observer.forget_sources(&gone) {
                    Ok(()) => confirmed = gone.len(),
                    Err(e) => {
                        tracing::error!(
                            files = gone.len(),
                            error = %format!("{e:#}"),
                            "removed files were not forgotten by the evidence tables; will retry"
                        );
                        pending.extend(gone);
                    }
                }
            }
            if can_record && pending != recorded {
                if let Err(e) = write_pending_forgets(&path, &pending) {
                    tracing::error!(
                        error = %format!("{e:#}"),
                        "pending removals not written down; they are retried only while the app runs"
                    );
                }
            }
            confirmed
        })
        .await;
        reported.unwrap_or_else(|e| {
            tracing::error!(error = %e, "reporting removed files failed; they stay recorded");
            0
        })
    }

    /// Reports again the removals the observer did not confirm (a failure or a quit
    /// came first). Run after [`Self::set_removal_observer`] at start. Returns the files
    /// the observer confirmed.
    pub async fn settle_forgotten(&self) -> usize {
        self.forget_removed(&[], false).await
    }

    /// The graph's ranks of library files for `query`, when it is about the graph.
    fn graph_ranks(&self, query: &str) -> Option<HashMap<String, usize>> {
        let files = self.source_ranker.as_ref()?.rank_sources(query)?;
        let ranks = crate::search::graph_fusion::rank_map(&files);
        tracing::info!(
            query_chars = crate::log_safe::text(query),
            graph_files = ranks.len(),
            "Citation graph ranks fused into search"
        );
        (!ranks.is_empty()).then_some(ranks)
    }

    /// Replaces the indexed chunks of a file with those of `refined` (the file
    /// re-parsed with the table model), keeping the document-level metadata the
    /// file was indexed with. Nothing is written when the file changed since it was
    /// re-parsed or is no longer indexed.
    ///
    /// This embeds while the caller holds the engine; the refinement worker uses
    /// [`Self::refined_metadata`], [`FilePreparer::prepare_parsed`] and
    /// [`Self::commit_refined`] to embed without it.
    pub async fn apply_refined_tables(
        &mut self,
        refined: crate::table_refinement::RefinedTables,
    ) -> Result<crate::table_refinement::RefineOutcome> {
        let metadata = match self.refined_metadata(&refined).await? {
            Ok(metadata) => metadata,
            Err(outcome) => return Ok(outcome),
        };
        let file = self.file_preparer()?.prepare_parsed(
            &refined.path,
            refined.parsed,
            metadata,
            refined.parse_ms,
        )?;
        self.commit_refined(file, refined.stamp, refined.model_tables)
            .await
    }

    /// The document-level metadata a refinement of `refined.path` keeps, or why it is
    /// not applied (the file changed since it was re-parsed, or is no longer indexed).
    pub async fn refined_metadata(
        &self,
        refined: &crate::table_refinement::RefinedTables,
    ) -> Result<std::result::Result<HashMap<String, String>, crate::table_refinement::RefineOutcome>>
    {
        use crate::table_refinement::{document_metadata, FileStamp, RefineOutcome};
        self.require_embeddings()?;
        match FileStamp::of(&refined.path) {
            Ok(stamp) if stamp == refined.stamp => {}
            _ => return Ok(Err(RefineOutcome::FileChanged)),
        }
        let source = normalize_source_path(&refined.path);
        let predicate = format!("source = '{}'", source.replace('\'', "''"));
        let Some(existing) = self
            .store
            .list_chunks(Some(&predicate), 1)
            .await?
            .into_iter()
            .next()
        else {
            return Ok(Err(RefineOutcome::NotIndexed));
        };
        let stored: HashMap<String, String> =
            serde_json::from_str(&existing.metadata_json).unwrap_or_default();
        Ok(Ok(document_metadata(&stored, &existing.space_id)))
    }

    /// Stores a refinement prepared from a re-parse of the file at `stamp`, unless the
    /// file changed or was removed from the index meanwhile.
    pub async fn commit_refined(
        &mut self,
        mut file: PreparedFile,
        stamp: crate::table_refinement::FileStamp,
        model_tables: usize,
    ) -> Result<crate::table_refinement::RefineOutcome> {
        use crate::table_refinement::{FileStamp, RefineOutcome};
        match FileStamp::of(&file.path) {
            Ok(now) if now == stamp => {}
            _ => return Ok(RefineOutcome::FileChanged),
        }
        let predicate = format!("source = '{}'", file.source.replace('\'', "''"));
        if self
            .store
            .list_chunks(Some(&predicate), 1)
            .await?
            .is_empty()
        {
            return Ok(RefineOutcome::NotIndexed);
        }
        // A refinement is never queued for refinement again.
        file.refine = false;
        let ids = self.commit_file(file).await?;
        Ok(RefineOutcome::Replaced {
            chunks: ids.len(),
            model_tables,
        })
    }

    /// The ids of the chunks stored under `source`.
    async fn chunk_ids_of(&self, source: &str) -> Result<Vec<String>> {
        self.store.ids_where(&source_predicate(source)).await
    }

    /// Where the replacements in progress are written down until their old
    /// chunks are removed ([`Self::commit_file`]).
    fn replaced_chunks_path(&self) -> std::path::PathBuf {
        self.config.data_dir.join(REPLACED_CHUNKS_FILE)
    }

    /// The replacements written down and not finished yet.
    fn replaced_chunks(&self) -> Result<Vec<Replacement>> {
        match std::fs::read_to_string(self.replaced_chunks_path()) {
            Ok(text) => Ok(serde_json::from_str(&text)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(e.into()),
        }
    }

    /// Writes `replacements` as the replacements not finished yet (none: the
    /// record goes): to a temporary file, renamed over the previous record.
    fn write_replaced(&self, replacements: &[Replacement]) -> Result<()> {
        let path = self.replaced_chunks_path();
        if replacements.is_empty() {
            return match std::fs::remove_file(&path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
                _ => Ok(()),
            };
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("json.tmp");
        {
            use std::io::Write;
            let mut out = std::fs::File::create(&tmp)?;
            out.write_all(&serde_json::to_vec(replacements)?)?;
            // On disk before the rename, so a power loss can't leave an empty record.
            out.sync_all()?;
        }
        std::fs::rename(&tmp, &path)?;
        #[cfg(unix)]
        if let Some(parent) = path.parent() {
            std::fs::File::open(parent)?.sync_all()?;
        }
        Ok(())
    }

    /// Writes down that `source` is about to be replaced and that `previous`
    /// are its chunks now, before anything is stored. Returns whether it was
    /// written.
    fn begin_replacement(&self, source: &str, previous: &[String]) -> bool {
        let mut pending = self.replaced_chunks().unwrap_or_else(|e| {
            tracing::warn!(error = %format!("{e:#}"), "replacements record unreadable");
            Vec::new()
        });
        pending.retain(|r| r.source != source);
        pending.push(Replacement {
            source: source.to_string(),
            previous_ids: previous.to_vec(),
        });
        match self.write_replaced(&pending) {
            Ok(()) => true,
            Err(e) => {
                tracing::warn!(error = %format!("{e:#}"), "replacement not written down");
                false
            }
        }
    }

    /// The replacement of `source` is finished (its old chunks are gone) or
    /// was given up (nothing was stored): its record goes.
    fn end_replacement(&self, source: &str) {
        let ended = self.replaced_chunks().and_then(|mut pending| {
            let before = pending.len();
            pending.retain(|r| r.source != source);
            if pending.len() == before {
                return Ok(());
            }
            self.write_replaced(&pending)
        });
        if let Err(e) = ended {
            tracing::warn!(error = %format!("{e:#}"), "replacements record not updated");
        }
    }

    /// Removes the chunks `ids` from the keyword index and LanceDB. Ids that
    /// are gone already are no matter.
    async fn delete_chunk_ids(&mut self, ids: &[String]) -> Result<()> {
        #[cfg(test)]
        if self
            .fail_replaced_removal
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            anyhow::bail!("removing the replaced chunks failed (injected)");
        }
        for id in ids {
            self.text_search.delete_by_id(id)?;
        }
        self.text_search.commit()?;
        for batch in ids.chunks(500) {
            let quoted: Vec<String> = batch
                .iter()
                .map(|id| format!("'{}'", id.replace('\'', "''")))
                .collect();
            self.store
                .delete_where(&format!("id IN ({})", quoted.join(", ")))
                .await?;
        }
        Ok(())
    }

    /// Finishes the replacements written down and not finished (a quit or a
    /// failure came first). Where the source has chunks other than its
    /// previous ones, the new ones were stored: the previous ones are
    /// removed. Where it has none, nothing was stored: the previous ones are
    /// its chunks still, and the record is dropped. Runs at the start of
    /// every commit and when the engine opens. Returns the chunks removed.
    pub async fn settle_replaced(&mut self) -> Result<usize> {
        let pending = self.replaced_chunks()?;
        if pending.is_empty() {
            return Ok(0);
        }
        let mut removed = 0;
        for replacement in &pending {
            let previous: std::collections::HashSet<&String> =
                replacement.previous_ids.iter().collect();
            let stored = self.chunk_ids_of(&replacement.source).await?;
            if stored.iter().any(|id| !previous.contains(id)) {
                self.delete_chunk_ids(&replacement.previous_ids).await?;
                removed += replacement.previous_ids.len();
            }
        }
        self.write_replaced(&[])?;
        if removed > 0 {
            tracing::info!(chunks = removed, "replaced chunks removed");
        }
        Ok(removed)
    }

    /// Remove every stored chunk for `source` from both LanceDB and Tantivy.
    async fn remove_source_chunks(&mut self, source: &str) -> Result<()> {
        if let Err(e) = self.store.delete_by_source(source).await {
            tracing::warn!(
                source = %crate::log_safe::file(source),
                error = %crate::log_safe::scrub(&e.to_string(), source),
                "Failed to delete previous chunks from LanceDB before re-indexing"
            );
        }
        self.text_search.delete_by_source(source)?;
        self.text_search.commit()?;
        Ok(())
    }

    /// Stores several prepared documents with one LanceDB write and one
    /// keyword-index commit (tests can make it fail). The ids of each
    /// document's chunks, in input order.
    async fn store_documents(
        &mut self,
        prepared: &[&PreparedDocument],
        previous: &std::collections::HashSet<String>,
    ) -> Result<Vec<Vec<Uuid>>> {
        #[cfg(test)]
        if self
            .fail_next_store
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            anyhow::bail!("storing the chunks failed (injected)");
        }
        let mut records = Vec::new();
        let mut fts_batch = Vec::new();
        let mut ids = Vec::with_capacity(prepared.len());
        for document in prepared {
            records.extend(document.records.iter().cloned());
            fts_batch.extend(document.fts_batch.iter().cloned());
            ids.push(document.chunk_ids.clone());
        }
        if records.is_empty() {
            return Ok(ids);
        }
        let chunks = records.len();
        let fresh: Vec<String> = ids
            .iter()
            .flatten()
            .map(Uuid::to_string)
            .filter(|id| !previous.contains(id))
            .collect();
        self.write_chunks(records, &fts_batch, &fresh).await?;
        tracing::info!(chunks, documents = ids.len(), "Ingested documents");
        Ok(ids)
    }

    /// Writes `records` to LanceDB, then their keyword entries. When the
    /// keyword index fails after LanceDB took the records, the keyword
    /// changes are rolled back and the records of `fresh` (chunks that did
    /// not exist before) are removed from LanceDB again: nothing stays half
    /// stored, so the file keeps its previous chunks and no copy is left.
    async fn write_chunks(
        &mut self,
        records: Vec<crate::types::ChunkRecord>,
        fts_batch: &[(String, String, String, String)],
        fresh: &[String],
    ) -> Result<()> {
        self.store
            .upsert_chunks(records)
            .await
            .context("Failed to store chunks in LanceDB")?;
        if let Err(e) = self.index_keywords(fts_batch) {
            if let Err(rollback) = self.text_search.rollback() {
                tracing::warn!(error = %format!("{rollback:#}"), "keyword index changes not rolled back");
            }
            for batch in fresh.chunks(500) {
                let quoted: Vec<String> = batch
                    .iter()
                    .map(|id| format!("'{}'", id.replace('\x27', "''")))
                    .collect();
                if let Err(undo) = self
                    .store
                    .delete_where(&format!("id IN ({})", quoted.join(", ")))
                    .await
                {
                    tracing::warn!(error = %format!("{undo:#}"), "chunks written before the keyword index failed were not removed");
                }
            }
            return Err(e);
        }
        Ok(())
    }

    /// Adds keyword entries and commits them (tests can make it fail).
    fn index_keywords(&mut self, fts_batch: &[(String, String, String, String)]) -> Result<()> {
        #[cfg(test)]
        if self
            .fail_next_keyword_index
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            anyhow::bail!("the keyword index failed (injected)");
        }
        self.text_search.index_chunks_batch(fts_batch)?;
        self.text_search.commit()
    }

    /// The ids of the chunks stored under each of `sources`, in one query.
    async fn chunk_ids_by_source(
        &self,
        sources: &[String],
    ) -> Result<HashMap<String, Vec<String>>> {
        let mut found: HashMap<String, Vec<String>> = HashMap::new();
        for batch in sources.chunks(200) {
            let quoted: Vec<String> = batch
                .iter()
                .map(|s| format!("'{}'", s.replace('\'', "''")))
                .collect();
            let predicate = format!("source IN ({})", quoted.join(", "));
            for (id, source) in self.store.ids_and_sources_where(&predicate).await? {
                found.entry(source).or_default().push(id);
            }
        }
        Ok(found)
    }

    /// [`Self::begin_replacement`] for several sources, in one write.
    fn begin_replacements(&self, replacing: &[(String, Vec<String>)]) -> bool {
        let mut pending = self.replaced_chunks().unwrap_or_else(|e| {
            tracing::warn!(error = %format!("{e:#}"), "replacements record unreadable");
            Vec::new()
        });
        pending.retain(|r| !replacing.iter().any(|(source, _)| *source == r.source));
        pending.extend(replacing.iter().map(|(source, previous)| Replacement {
            source: source.clone(),
            previous_ids: previous.clone(),
        }));
        match self.write_replaced(&pending) {
            Ok(()) => true,
            Err(e) => {
                tracing::warn!(error = %format!("{e:#}"), "replacements not written down");
                false
            }
        }
    }

    /// [`Self::end_replacement`] for several sources, in one write.
    fn end_replacements(&self, sources: &[String]) {
        if sources.is_empty() {
            return;
        }
        let ended = self.replaced_chunks().and_then(|mut pending| {
            let before = pending.len();
            pending.retain(|r| !sources.contains(&r.source));
            if pending.len() == before {
                return Ok(());
            }
            self.write_replaced(&pending)
        });
        if let Err(e) = ended {
            tracing::warn!(error = %format!("{e:#}"), "replacements record not updated");
        }
    }

    /// [`Self::store_prepared`] for a commit (tests can make it fail).
    async fn store_document(
        &mut self,
        prepared: &PreparedDocument,
        previous: &std::collections::HashSet<String>,
    ) -> Result<Vec<Uuid>> {
        let mut ids = self.store_documents(&[prepared], previous).await?;
        Ok(ids.pop().unwrap_or_default())
    }

    /// Write prepared records to LanceDB and Tantivy.
    async fn store_prepared(&mut self, prepared: PreparedDocument) -> Result<Vec<Uuid>> {
        if prepared.chunk_ids.is_empty() {
            return Ok(Vec::new());
        }

        self.store
            .upsert_chunks(prepared.records)
            .await
            .context("Failed to store chunks in LanceDB")?;
        self.text_search.index_chunks_batch(&prepared.fts_batch)?;
        self.text_search.commit()?;

        tracing::info!(
            chunks = prepared.chunk_ids.len(),
            space = %prepared.space_id,
            "Ingested a document"
        );

        Ok(prepared.chunk_ids)
    }

    /// Search with hybrid vector + FTS fusion
    pub async fn search(&self, query: &str, k: usize) -> Result<Vec<SimpleSearchResult>> {
        let results = self.search_comprehensive(query, k, None).await?;

        Ok(results
            .into_iter()
            .map(|r| {
                let doc_id = r
                    .metadata
                    .get("doc_id")
                    .and_then(|s| Uuid::parse_str(s).ok())
                    .unwrap_or_default();
                let chunk_id = r
                    .metadata
                    .get("chunk_index")
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(0);

                let title = r.citation.title.clone();
                let source = r.citation.source.clone();
                let heading = r
                    .metadata
                    .get("heading")
                    .filter(|h| !h.trim().is_empty())
                    .cloned();
                SimpleSearchResult {
                    id: r.id,
                    score: r.score,
                    text: r.snippet.clone(),
                    metadata: r.metadata,
                    title,
                    source,
                    heading,
                    citation: Some(r.citation),
                    doc_id,
                    chunk_id,
                }
            })
            .collect())
    }

    /// Full search with filters, reranking, and source tracking.
    /// Automatically decomposes multi-part queries into sub-queries for parallel retrieval.
    pub async fn search_comprehensive(
        &self,
        query: &str,
        k: usize,
        filter: Option<MetadataFilter>,
    ) -> Result<Vec<ComprehensiveResult>> {
        Ok(self.search_traced(query, k, filter).await?.0)
    }

    /// [`Self::search_comprehensive`], also returning how many results from how
    /// many files each stage of the search kept.
    pub async fn search_traced(
        &self,
        query: &str,
        k: usize,
        filter: Option<MetadataFilter>,
    ) -> Result<(Vec<ComprehensiveResult>, SearchTrace)> {
        let mut trace = SearchTrace::default();
        // Checked before decomposition: sub-query failures are swallowed
        // there, which would turn "not installed" into "no results".
        self.require_embeddings()?;
        // The graph is asked about the whole query, also when it is decomposed.
        let graph_ranks = self.graph_ranks(query);
        // Likewise the intent: a sub-query may lose the words that asked for references.
        let keep_references = seeks_references(query);
        // Decompose complex queries into independent sub-queries
        let decomposed = crate::rag::query_decomposer::decompose_query(query);

        trace.sub_queries = decomposed.sub_queries.len();
        if decomposed.sub_queries.len() > 1 {
            tracing::debug!(
                original = query,
                sub_queries = ?decomposed.sub_queries,
                strategy = ?decomposed.strategy,
                "Query decomposed"
            );

            // Search each sub-query independently
            let mut result_sets = Vec::new();
            for (index, sub_query) in decomposed.sub_queries.iter().enumerate() {
                match self
                    .search_single_query(
                        sub_query,
                        k,
                        filter.clone(),
                        graph_ranks.as_ref(),
                        keep_references,
                        (index, &mut trace),
                    )
                    .await
                {
                    Ok(results) => result_sets.push(results),
                    Err(e) => {
                        tracing::warn!(sub_query_chars = crate::log_safe::text(sub_query), error = %e, "Sub-query search failed");
                    }
                }
            }

            if result_sets.is_empty() {
                return Ok((Vec::new(), trace));
            }

            // Merge with round-robin interleaving and deduplication
            let mut merged = crate::rag::query_decomposer::merge_results(result_sets, k);

            // Expand with neighbors on the merged set
            self.expand_with_neighbors(&mut merged, 1).await;

            return Ok((merged, trace));
        }

        let mut results = self
            .search_single_query(
                query,
                k,
                filter,
                graph_ranks.as_ref(),
                keep_references,
                (0, &mut trace),
            )
            .await?;
        self.expand_with_neighbors(&mut results, 1).await;
        Ok((results, trace))
    }

    /// Execute a single search query through the full pipeline.
    async fn search_single_query(
        &self,
        query: &str,
        k: usize,
        filter: Option<MetadataFilter>,
        graph_ranks: Option<&HashMap<String, usize>>,
        keep_references: bool,
        (sub_query, trace): (usize, &mut SearchTrace),
    ) -> Result<Vec<ComprehensiveResult>> {
        // Use same candidate count for both vector and FTS for balanced fusion
        let candidate_count = k * self.config.search.candidate_multiplier;

        // Generate query embedding
        let query_embedding = self.require_embeddings()?.embed_query(query)?;

        // Build filter predicate for LanceDB
        let lance_filter = filter.as_ref().and_then(|f| f.to_lance_predicate());

        // Extract source filter for FTS consistency
        let source_filter = filter.as_ref().and_then(|f| f.source_path.as_deref());

        // Vector search via LanceDB
        let mut vector_hits = self
            .store
            .vector_search(&query_embedding, candidate_count, lance_filter.as_deref())
            .await?;

        // A few long files (surveys, theses, books) can hold every nearest chunk of a
        // broad query, and then no other file reaches the reranker at all. With a
        // per-file pool limit, the files that already fill it are excluded from one
        // more vector search, so the pool can be filled from the next files.
        let pool_source_cap = self.config.search.pool_source_cap;
        if pool_source_cap > 0 {
            let crowded = crowded_sources(&vector_hits, pool_source_cap);
            if !crowded.is_empty() {
                let predicate = excluding_sources(lance_filter.as_deref(), &crowded);
                let more = self
                    .store
                    .vector_search(&query_embedding, candidate_count, Some(&predicate))
                    .await;
                add_extra_hits(&mut vector_hits, more);
            }
        }

        let vector_results: Vec<(String, f32)> = vector_hits
            .iter()
            .map(|h| (h.id.clone(), h.score))
            .collect();

        // Full-text search via Tantivy — use SAME candidate count for balanced fusion.
        // The keyword index has no space field, so under a space or workspace limit it
        // ranks the whole library: it is asked for more, and its candidates outside the
        // limit are dropped here, before the fusion, so the in-scope keyword hits keep
        // their places (exact terms, names, clause numbers).
        let scoped = filter
            .as_ref()
            .is_some_and(|f| f.any_of.is_some() || f.space_id.is_some());
        let keyword_fetch = if scoped {
            (candidate_count * KEYWORD_SCOPE_OVERFETCH)
                .min(MAX_KEYWORD_FETCH)
                .max(candidate_count)
        } else {
            candidate_count
        };
        let mut fts_results =
            self.text_search
                .search_filtered(query, keyword_fetch, source_filter)?;
        let mut prefetched: Option<Vec<crate::storage::SearchHit>> = None;
        if let (true, Some(limit)) = (scoped, filter.as_ref()) {
            let in_vector: std::collections::HashSet<&str> =
                vector_hits.iter().map(|h| h.id.as_str()).collect();
            let unknown: Vec<String> = fts_results
                .iter()
                .filter(|(id, _)| !in_vector.contains(id.as_str()))
                .map(|(id, _)| id.clone())
                .collect();
            let fetched = if unknown.is_empty() {
                Vec::new()
            } else {
                self.store.get_by_ids(&unknown).await?
            };
            fts_results = admitted_keyword_candidates(
                fts_results,
                &in_vector,
                &fetched,
                limit,
                candidate_count,
            );
            prefetched = Some(fetched);
        }

        // Log source diversity at each stage for diagnostics
        trace.record(
            sub_query,
            "vector",
            vector_hits.iter().map(|h| h.source.as_str()),
        );
        let vector_sources: std::collections::HashSet<&str> =
            vector_hits.iter().map(|h| h.source.as_str()).collect();
        tracing::info!(
            query_chars = crate::log_safe::text(query),
            candidate_count = candidate_count,
            vector_hits = vector_hits.len(),
            vector_unique_sources = vector_sources.len(),
            fts_hits = fts_results.len(),
            vector_sources = ?crate::log_safe::files(vector_sources.iter()),
            "Hybrid search candidates"
        );

        // Score-aware Reciprocal Rank Fusion — preserves original quality signals.
        // With a per-file pool limit every fused candidate is kept, so the pool
        // can be filled from deeper candidates of other files.
        let fused_depth = if pool_source_cap > 0 {
            vector_results.len() + fts_results.len()
        } else {
            candidate_count
        };
        let fused = score_aware_rrf(
            vector_results,
            fts_results,
            self.config.search.rrf_k,
            fused_depth,
            self.config.search.score_weight,
        );

        tracing::info!(
            fused_count = fused.len(),
            threshold = self.config.search.min_score_threshold,
            "RRF fusion complete"
        );

        // Build hit_map from vector results for fast lookup
        let hit_map: HashMap<String, &crate::storage::SearchHit> =
            vector_hits.iter().map(|h| (h.id.clone(), h)).collect();

        // Collect IDs that are FTS-only (not in vector results)
        let fts_only_ids: Vec<String> = fused
            .iter()
            .filter(|(id, _, _)| !hit_map.contains_key(id))
            .map(|(id, _, _)| id.clone())
            .collect();

        // Fetch full data for FTS-only results from LanceDB (already fetched when the
        // keyword candidates were checked against the limit)
        let fts_only_hits = match prefetched {
            Some(fetched) => {
                let wanted: std::collections::HashSet<&str> =
                    fts_only_ids.iter().map(String::as_str).collect();
                fetched
                    .into_iter()
                    .filter(|h| wanted.contains(h.id.as_str()))
                    .collect()
            }
            None if !fts_only_ids.is_empty() => self.store.get_by_ids(&fts_only_ids).await?,
            None => Vec::new(),
        };
        let fts_only_map: HashMap<String, &crate::storage::SearchHit> =
            fts_only_hits.iter().map(|h| (h.id.clone(), h)).collect();

        // Log top fused scores for diagnostics
        if let Some((top_id, top_score, _)) = fused.first() {
            tracing::info!(
                top_fused_id = top_id,
                top_fused_score = top_score,
                hit_map_size = hit_map.len(),
                fts_only_map_size = fts_only_map.len(),
                "Fused score diagnostics"
            );
        }

        // Build result objects
        let mut results = Vec::with_capacity(fused.len());

        for (id, score, source) in &fused {
            let source_label = match source {
                HybridSource::Vector => "lance",
                HybridSource::TextSearch => "tantivy",
                HybridSource::Both => "hybrid",
            };

            // Look up in vector hits first, then FTS-only hits
            let hit = hit_map.get(id).or_else(|| fts_only_map.get(id));

            if let Some(hit) = hit {
                let metadata: HashMap<String, String> =
                    serde_json::from_str(&hit.metadata_json).unwrap_or_default();
                let mut citation: Citation =
                    serde_json::from_str(&hit.citation_json).unwrap_or_default();

                let mut full_metadata = metadata;
                full_metadata.insert("doc_id".to_string(), hit.doc_id.clone());
                full_metadata.insert("chunk_index".to_string(), hit.chunk_index.to_string());
                full_metadata.insert("source_file".to_string(), hit.source.clone());
                full_metadata.insert("space_id".to_string(), hit.space_id.clone());
                if !hit.heading.trim().is_empty() {
                    full_metadata
                        .entry("heading".to_string())
                        .or_insert_with(|| hit.heading.clone());
                }
                if citation.page_numbers.is_none() {
                    citation.page_numbers = page_numbers_from_metadata(&full_metadata);
                }

                results.push(ComprehensiveResult {
                    id: Uuid::parse_str(&hit.id).unwrap_or_default(),
                    score: *score,
                    metadata: full_metadata,
                    citation,
                    snippet: hit.text.clone(),
                    source_index: source_label.to_string(),
                });
            }
            // Skip results where we can't find full data (shouldn't happen now)
        }

        // Every result honours the filter's source limits: keyword-only candidates were
        // fetched by id without the vector store's predicate.
        if let Some(filter) = &filter {
            let before = results.len();
            results.retain(|r| {
                filter.admits(
                    r.metadata.get("space_id").map_or("", String::as_str),
                    r.metadata.get("source_file").map_or("", String::as_str),
                )
            });
            if results.len() < before {
                tracing::debug!(
                    dropped = before - results.len(),
                    "results outside the search's sources removed"
                );
            }
        }

        trace.record_results(sub_query, "candidates", &results);

        // Bibliography entries are short and dense in names and topics, so they score
        // well on almost any query and pushed real content down. They answer only
        // queries about citations; dropped before the threshold, reranking and the
        // cut to `k`, so the k results returned are content.
        if !keep_references {
            results.retain(|r| !is_reference_entry(&r.metadata));
        }
        trace.record_results(sub_query, "content", &results);

        // Log source diversity of built results
        {
            let built_sources: std::collections::HashSet<&str> = results
                .iter()
                .filter_map(|r| r.metadata.get("source_file").map(|s| s.as_str()))
                .collect();
            tracing::info!(
                built_results = results.len(),
                unique_sources = built_sources.len(),
                sources = ?crate::log_safe::files(built_sources.iter()),
                "Results built from fused candidates"
            );
        }

        // The citation graph as a third RRF list, before the threshold decides.
        if let Some(ranks) = graph_ranks {
            let boosted = crate::search::graph_fusion::boost_scores(
                &mut results,
                ranks,
                self.config.search.rrf_k,
            );
            tracing::info!(boosted, "Graph list fused");
        }

        // Filter by minimum score threshold
        let threshold = self.config.search.min_score_threshold;
        let pre_filter_count = results.len();
        results.retain(|r| r.score >= threshold);
        tracing::info!(
            pre_filter = pre_filter_count,
            post_filter = results.len(),
            threshold = threshold,
            top_score = results.first().map(|r| r.score).unwrap_or(0.0),
            "Score threshold filter"
        );

        // Deduplicate near-identical chunks (from overlapping windows)
        Self::deduplicate_results(&mut results, 0.75);
        trace.record_results(sub_query, "thresholded", &results);

        // The per-file pool limit, on candidates that passed the threshold, so no
        // pool slot goes to a candidate the threshold would drop.
        if pool_source_cap > 0 {
            limit_per_source(
                &mut results,
                pool_source_cap,
                self.config.search.pool_open_share,
                candidate_count,
            );
            trace.record_results(sub_query, "pooled", &results);
        }

        // Apply cross-encoder reranking if available (before MMR so diversity uses final scores)
        let reranker = if self.config.features.enable_reranking {
            self.reranker.get()
        } else {
            None
        };
        if let Some(reranker) = &reranker {
            let cap = self.config.search.rerank_candidates;
            if cap > 0 && results.len() > cap {
                // Only the best fused candidates are read; the rest would rank below
                // them on a scale the cross-encoder's scores do not share.
                results.sort_by(|a, b| b.score.total_cmp(&a.score));
                results.truncate(cap);
                trace.record_results(sub_query, "rerank_capped", &results);
            }
            if results.len() > 1 {
                // The cross-encoder reads each passage with the context it was
                // embedded with: which document, its opening, which section.
                let candidates: Vec<(String, String, String)> = results
                    .iter()
                    .map(|r| (r.id.to_string(), rerank_context(r), r.snippet.clone()))
                    .collect();

                match reranker.rerank_in_context(query, &candidates, candidates.len()) {
                    Ok(reranked) => {
                        let logits: HashMap<String, f32> = reranked.into_iter().collect();
                        Self::apply_rerank_scores(&mut results, &logits);
                        // The cross-encoder replaced every score; fuse the graph's order
                        // again so its vote survives (scores keep their scale).
                        if let Some(ranks) = graph_ranks {
                            crate::search::graph_fusion::fuse_ranks(
                                &mut results,
                                ranks,
                                self.config.search.rrf_k,
                            );
                        }
                    }
                    Err(e) => {
                        tracing::warn!("Reranking failed, using fusion scores: {}", e);
                    }
                }
            }
        }

        // MMR diversity: penalize repeated source files to spread results across documents.
        // Each additional chunk from the same source gets score *= lambda^count.
        // This naturally balances depth vs diversity without an artificial hard cap.
        Self::apply_mmr_diversity(&mut results, self.config.search.source_decay);
        Self::demote_reference_entries(&mut results);

        // Log final diversity before truncation
        {
            let final_sources: std::collections::HashSet<&str> = results
                .iter()
                .filter_map(|r| r.metadata.get("source_file").map(|s| s.as_str()))
                .collect();
            tracing::info!(
                post_mmr_results = results.len(),
                unique_sources = final_sources.len(),
                scores = ?results.iter().map(|r| score_label(r.score)).collect::<Vec<_>>(),
                sources = ?crate::log_safe::files(results.iter().filter_map(|r| r.metadata.get("source_file"))),
                "Post-MMR+cap diversity"
            );
        }

        // Final truncation to requested k
        results.truncate(k);
        trace.record_results(sub_query, "returned", &results);

        Ok(results)
    }

    /// Expand top-k results with neighboring chunks from the same document.
    /// For each result, fetches ±window adjacent chunks by chunk_index and
    /// concatenates them in reading order (prev + current + next), recording
    /// where each part lies under [`SNIPPET_PARTS_KEY`] so a reader that cuts
    /// the snippet keeps the chunk that matched. Structure chunks are left as
    /// they are (see [`wants_neighbor_expansion`]).
    async fn expand_with_neighbors(&self, results: &mut [ComprehensiveResult], window: u32) {
        let chunks: Vec<(usize, (String, u32))> = results
            .iter()
            .enumerate()
            .filter(|(_, result)| wants_neighbor_expansion(&result.metadata))
            .filter_map(|(at, result)| {
                let doc_id = result.metadata.get("doc_id").filter(|id| !id.is_empty())?;
                let chunk_index: u32 = result
                    .metadata
                    .get("chunk_index")
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(0);
                Some((at, (doc_id.clone(), chunk_index)))
            })
            .collect();
        if chunks.is_empty() {
            return;
        }
        let wanted: Vec<(String, u32)> = chunks.iter().map(|(_, chunk)| chunk.clone()).collect();
        let hits = match self.store.get_neighbors(&wanted, window).await {
            Ok(hits) => hits,
            Err(e) => {
                tracing::debug!("Neighbor expansion failed: {}", e);
                return;
            }
        };
        let mut by_doc: HashMap<&str, Vec<&crate::storage::SearchHit>> = HashMap::new();
        for hit in &hits {
            by_doc.entry(hit.doc_id.as_str()).or_default().push(hit);
        }

        for (at, (doc_id, chunk_index)) in chunks {
            let range = chunk_index.saturating_sub(window)..=chunk_index.saturating_add(window);
            let neighbors: Vec<crate::storage::SearchHit> = by_doc
                .get(doc_id.as_str())
                .into_iter()
                .flatten()
                .filter(|hit| hit.chunk_index != chunk_index && range.contains(&hit.chunk_index))
                .map(|hit| (*hit).clone())
                .collect();
            if neighbors.is_empty() {
                continue;
            }
            let result = &mut results[at];
            let (expanded, parts) = join_neighbors(&result.snippet, chunk_index, &neighbors);
            // Without its parts a cut would keep the snippet's start, the
            // chunk before the match: the result stays unexpanded then.
            match serde_json::to_string(&parts) {
                Ok(json) => {
                    result.metadata.insert(SNIPPET_PARTS_KEY.to_string(), json);
                    result.snippet = expanded;
                }
                Err(e) => {
                    tracing::debug!("Neighbor expansion failed for doc {}: {}", doc_id, e);
                }
            }
        }
    }

    /// Delete all chunks belonging to a specific document (by doc_id).
    /// Removes from both LanceDB and Tantivy.
    pub async fn delete_by_doc_id(&mut self, doc_id: &str) -> Result<usize> {
        self.forget_cached_scans(|row| row.doc_id == doc_id).await;
        // Get all chunk IDs for this doc so we can remove from Tantivy
        let predicate = format!("doc_id = '{}'", doc_id.replace('\'', "''"));
        let chunks = self.store.list_chunks(Some(&predicate), 100_000).await?;
        let sources = file_sources(
            self.store
                .document_sources_where(Some(&predicate))
                .await?
                .into_iter()
                .map(|row| row.source),
        );
        self.begin_forget(sources.clone()).await;

        let outcome: Result<usize> = async {
            for chunk in &chunks {
                let _ = self.text_search.delete_by_id(&chunk.id);
            }
            if !chunks.is_empty() {
                self.text_search.commit()?;
            }
            let deleted = self.store.delete_by_doc_id(doc_id).await?;
            tracing::info!(doc_id = %doc_id, deleted = deleted, "Deleted document by doc_id");
            Ok(deleted)
        }
        .await;
        self.forget_removed(&sources, false).await;
        outcome
    }

    /// Removes every indexed file that may hold secrets
    /// ([`crate::indexing::secret_file_reason`]), whatever source it belongs to (a
    /// folder, a single file, a chat upload), and then its text from disk
    /// ([`Self::purge_deleted_text`]). For an index built before such files were
    /// kept out. Returns the chunks removed. `files` as for
    /// [`Self::purge_deleted_text`].
    pub async fn purge_secret_files(
        &mut self,
        files: &crate::storage::StoreFiles,
    ) -> Result<usize> {
        let rows = self.store.document_sources().await?;
        let mut sources: Vec<String> = rows
            .into_iter()
            .map(|row| row.source)
            .filter(|source| is_file_source(source))
            .filter(|source| crate::indexing::secret_file_reason(Path::new(source)).is_some())
            .collect();
        sources.sort();
        sources.dedup();
        let mut removed = 0;
        for source in &sources {
            removed += self.delete_by_source(source).await?;
        }
        if !sources.is_empty() {
            self.purge_deleted_text(files).await?;
        }
        Ok(removed)
    }

    /// Removes the text of deleted and replaced chunks from disk now: LanceDB's
    /// older versions (kept for a week otherwise) and Tantivy's deleted documents
    /// (kept until a merge otherwise). `files` are the chunk store's, from
    /// [`Self::files_for_purge`], taken before the engine's write lock.
    pub async fn purge_deleted_text(&mut self, files: &crate::storage::StoreFiles) -> Result<()> {
        self.store.purge_history(files).await?;
        self.text_search.expunge_deletes()
    }

    /// The chunk store's files for a purge, taken without holding the engine:
    /// it waits for a maintenance pass or index build running now (minutes on
    /// a large library), and searches go on meanwhile. Take it before the
    /// engine's write lock, never while holding the engine.
    pub async fn files_for_purge(rag: &tokio::sync::RwLock<Self>) -> crate::storage::StoreFiles {
        let maintenance = rag.read().await.store_maintenance();
        maintenance.purge_lock().await
    }

    /// Delete all documents from a specific source/folder.
    /// The source path is normalized the same way as during indexing so that
    /// Windows backslash / mixed-case paths always match.
    pub async fn delete_by_source(&mut self, source: &str) -> Result<usize> {
        // A pseudo-source (`calendar://…`, `note://…`, `slack://…`) is an id, not a path:
        // stored as given, so it is matched as given (the path normaliser would turn its
        // slashes and case into another string on Windows).
        let normalized = if is_file_source(source) {
            normalize_source_path(Path::new(source))
        } else {
            source.to_string()
        };
        // A calendar item or a note is not a paper: nothing to forget, and no cost.
        let tracked = is_file_source(source) && is_file_source(&normalized);
        if tracked {
            self.begin_forget(vec![normalized.clone()]).await;
        }
        let outcome: Result<usize> = async {
            let deleted = self.store.delete_by_source(&normalized).await?;
            #[cfg(test)]
            if self
                .fail_text_removal
                .swap(false, std::sync::atomic::Ordering::SeqCst)
            {
                anyhow::bail!("removing from the keyword index failed (injected)");
            }
            self.text_search.delete_by_source(&normalized)?;
            self.text_search.commit()?;
            self.ocr_cache.remove(&normalized);
            Ok(deleted)
        }
        .await;
        if tracked {
            // After a successful removal the file is gone by construction; after a
            // failed one the index is asked what is left of it.
            self.forget_removed(&[normalized], outcome.is_ok()).await;
        }
        outcome
    }

    /// Removes the OCR cache entries of the indexed files `leaving` selects
    /// (called before they are deleted from the index).
    async fn forget_cached_scans(
        &self,
        leaving: impl Fn(&crate::storage::DocumentSourceRow) -> bool,
    ) {
        match self.store.document_sources().await {
            Ok(rows) => {
                for row in rows.iter().filter(|row| leaving(row)) {
                    self.ocr_cache.remove(&row.source);
                }
            }
            Err(e) => tracing::warn!(error = %format!("{e:#}"), "OCR cache not cleaned"),
        }
    }

    /// Deletes the Library source `space_id` from the index: every chunk it
    /// owns and, under `path` (the source's folder, or its file), the chunks
    /// that no source owns because they were indexed before chunks recorded
    /// their source (an empty `space_id`), except those under `keep` (the
    /// folders of the other Library sources). Files added in a chat
    /// (`uploaded_at` in their metadata) stay: older versions gave them the
    /// id of the Library source selected at the time, and those are handed
    /// to [`CHAT_UPLOADS_MAIN`] instead of deleted (they were added before
    /// workspaces owned their uploads, and nothing records the chat). The
    /// chunks of every other source stay too: a folder whose path merely
    /// starts with `path` ("Papers 2024" for "Papers"), or a source listed
    /// inside it.
    ///
    /// Everything is read before anything changes, so a failure while
    /// reading leaves the index as it was. Returns the chunks deleted.
    pub async fn delete_library_source(
        &mut self,
        space_id: &str,
        path: Option<&str>,
        keep: &[String],
    ) -> Result<usize> {
        if space_id.trim().is_empty() {
            anyhow::bail!("a Library source is removed by its id, and none was given");
        }
        if is_chat_uploads(space_id) {
            anyhow::bail!("files added in chats are not a Library source");
        }
        let predicate = format!("space_id = '{}'", space_id.replace('\'', "''"));
        let uploads: std::collections::BTreeSet<String> = self
            .store
            .list_chunks(Some(&predicate), 1_000_000)
            .await?
            .into_iter()
            .filter(|chunk| added_in_chat(&chunk.metadata_json))
            .map(|chunk| chunk.source)
            .collect();
        let unowned = match path.map(str::trim).filter(|p| !p.is_empty()) {
            Some(path) => self.unowned_under(Path::new(path), keep, space_id).await?,
            None => Vec::new(),
        };
        for source in &uploads {
            self.move_source_to_space(source, space_id, CHAT_UPLOADS_MAIN)
                .await?;
        }
        let mut deleted = self.delete_by_space_id(space_id).await?;
        deleted += self.delete_chunks(&unowned).await?;
        Ok(deleted)
    }

    /// The chunks no source owns of the file `path` or of the files under
    /// the folder `path` ([`lies_under`]), except files added in a chat,
    /// files under any of `keep`, and files a source other than `removing`
    /// has chunks of (a listed single-file source, say, whose path is known
    /// only from its chunks). Matched by plain string comparison: no `LIKE`
    /// pattern is involved.
    async fn unowned_under(
        &self,
        path: &Path,
        keep: &[String],
        removing: &str,
    ) -> Result<Vec<crate::storage::SearchHit>> {
        let spellings = source_spellings(path);
        let kept: Vec<Vec<String>> = keep
            .iter()
            .map(|folder| source_spellings(Path::new(folder)))
            .collect();
        let owned_elsewhere: std::collections::HashSet<String> = self
            .store
            .document_sources()
            .await?
            .into_iter()
            .filter(|row| !row.space_id.is_empty() && row.space_id != removing)
            .map(|row| row.source)
            .collect();
        Ok(self
            .store
            .list_chunks(Some("space_id = '' OR space_id IS NULL"), 1_000_000)
            .await?
            .into_iter()
            .filter(|chunk| {
                lies_under(&chunk.source, &spellings)
                    && !kept.iter().any(|k| lies_under(&chunk.source, k))
                    && !owned_elsewhere.contains(&chunk.source)
                    && !added_in_chat(&chunk.metadata_json)
            })
            .collect())
    }

    /// Deletes `chunks` by id from LanceDB and the keyword index, with their
    /// files' OCR cache entries. Returns the chunks deleted.
    async fn delete_chunks(&mut self, chunks: &[crate::storage::SearchHit]) -> Result<usize> {
        if chunks.is_empty() {
            return Ok(0);
        }
        let sources: std::collections::BTreeSet<String> =
            chunks.iter().map(|chunk| chunk.source.clone()).collect();
        let tracked = file_sources(sources.iter().cloned());
        self.begin_forget(tracked.clone()).await;
        let outcome: Result<usize> = async {
            for source in &sources {
                self.ocr_cache.remove(source);
            }
            for chunk in chunks {
                self.text_search.delete_by_id(&chunk.id)?;
            }
            self.text_search.commit()?;
            let mut deleted = 0;
            for batch in chunks.chunks(500) {
                let ids: Vec<String> = batch
                    .iter()
                    .map(|chunk| format!("'{}'", chunk.id.replace('\'', "''")))
                    .collect();
                deleted += self
                    .store
                    .delete_where(&format!("id IN ({})", ids.join(", ")))
                    .await?;
            }
            tracing::info!(
                deleted,
                "Deleted chunks without a source under a removed Library source"
            );
            Ok(deleted)
        }
        .await;
        self.forget_removed(&tracked, false).await;
        outcome
    }

    /// Delete all chunks belonging to a specific space.
    /// Removes from both the vector store (LanceDB) and the text search index (Tantivy).
    pub async fn delete_by_space_id(&mut self, space_id: &str) -> Result<usize> {
        self.forget_cached_scans(|row| row.space_id == space_id)
            .await;
        // First, get all chunk IDs for this space so we can remove them from Tantivy
        let predicate = format!("space_id = '{}'", space_id.replace('\'', "''"));
        let chunks = self.store.list_chunks(Some(&predicate), 1_000_000).await?;
        // The files to forget come from the space's document listing, which has no cap:
        // the chunk listing above stops at a million chunks, the deletion below does not.
        let sources = file_sources(
            self.store
                .document_sources_where(Some(&predicate))
                .await?
                .into_iter()
                .map(|row| row.source),
        );
        self.begin_forget(sources.clone()).await;

        let outcome: Result<usize> = async {
            // Delete each chunk from the Tantivy text search index by ID
            for chunk in &chunks {
                let _ = self.text_search.delete_by_id(&chunk.id);
            }
            self.text_search.commit()?;

            // Delete from LanceDB by space_id
            let deleted = self.store.delete_by_space_id(space_id).await?;

            tracing::info!(
                space_id = %space_id,
                deleted_chunks = deleted,
                "Deleted space data from vector store and text index"
            );
            Ok(deleted)
        }
        .await;
        // A file with chunks in another space is still in the library; the index says so.
        self.forget_removed(&sources, false).await;
        outcome
    }

    /// Gives the indexed file `source` of the space `from` to the space `to`
    /// without indexing it again: its chunks keep their ids, text, vectors
    /// and keyword entries, and only their owner changes, in the `space_id`
    /// column and in their metadata (so [`Self::document_metadata`] and
    /// [`Self::upgrade_in_place`] see the same owner). All chunks move in one
    /// LanceDB update, or none do. The keyword index stores no space: its
    /// hits are scoped by the LanceDB rows they are read from. Returns the
    /// chunks moved (0 when `source` has none in `from`).
    pub async fn move_source_to_space(
        &mut self,
        source: &str,
        from: &str,
        to: &str,
    ) -> Result<u64> {
        let moved = self.store.move_source_to_space(source, from, to).await?;
        tracing::info!(
            source = %crate::log_safe::file(source),
            from,
            to,
            chunks = moved,
            "indexed file given to another source"
        );
        Ok(moved)
    }

    /// Gives every file of the space `from` to the space `to`
    /// ([`Self::move_source_to_space`], one file at a time). Returns the
    /// chunks moved.
    pub async fn move_space(&mut self, from: &str, to: &str) -> Result<u64> {
        let sources: std::collections::BTreeSet<String> = self
            .store
            .document_sources()
            .await?
            .into_iter()
            .filter(|row| row.space_id == from)
            .map(|row| row.source)
            .collect();
        let mut moved = 0;
        for source in &sources {
            moved += self.move_source_to_space(source, from, to).await?;
        }
        Ok(moved)
    }

    /// Gives every file added in a chat that is not owned where it was added
    /// to the main Ask ([`CHAT_UPLOADS_MAIN`]), once per run, before a folder
    /// sync could take it for one of its own: files older versions filed
    /// under the Library source selected at the time (or under no source),
    /// those an earlier build filed under a single `chat-uploads` owner, and,
    /// when `workspaces` (the workspaces that exist) is known, those of a
    /// workspace that was deleted. Nothing records the chat an older upload
    /// came from, so the main Ask is where it can still be found. Only the
    /// chat upload records `uploaded_at`. Returns the chunks moved.
    pub async fn hand_over_chat_uploads(
        &mut self,
        workspaces: Option<&std::collections::HashSet<String>>,
    ) -> Result<u64> {
        // `_` matches itself too: the filter only narrows what is read; the
        // metadata is checked exactly below.
        let candidates = self
            .store
            .list_chunks(Some("metadata_json LIKE '%uploaded_at%'"), 1_000_000)
            .await?;
        let strays: std::collections::BTreeSet<(String, String)> = candidates
            .into_iter()
            .filter(|chunk| added_in_chat(&chunk.metadata_json))
            .filter(
                |chunk| match chunk.space_id.strip_prefix(CHAT_UPLOADS_PREFIX) {
                    Some("main") => false,
                    Some(workspace) => workspaces.is_some_and(|live| !live.contains(workspace)),
                    None => true,
                },
            )
            .map(|chunk| (chunk.source, chunk.space_id))
            .collect();
        let mut moved = 0;
        for (source, owner) in &strays {
            moved += self
                .move_source_to_space(source, owner, CHAT_UPLOADS_MAIN)
                .await?;
        }
        Ok(moved)
    }

    /// Clear all data
    pub async fn clear_all_data(&mut self) -> Result<()> {
        // A reset must work on an index that cannot be read: when the files cannot be
        // listed, the clear goes on and the tables are told to forget everything.
        let listed: Result<Vec<String>> = async {
            #[cfg(test)]
            if self
                .fail_source_listing
                .swap(false, std::sync::atomic::Ordering::SeqCst)
            {
                anyhow::bail!("listing the index failed (injected)");
            }
            Ok(self
                .store
                .document_sources()
                .await?
                .into_iter()
                .map(|row| row.source)
                .collect())
        }
        .await;
        let (sources, entries) = match listed {
            Ok(sources) => {
                let sources = file_sources(sources);
                (sources.clone(), sources)
            }
            Err(e) => {
                tracing::error!(
                    error = %format!("{e:#}"),
                    "the index could not be listed before it was cleared"
                );
                (Vec::new(), vec![FORGET_ALL.to_string()])
            }
        };
        self.begin_forget(entries).await;
        let outcome: Result<()> = async {
            self.store.clear().await?;
            self.text_search.clear()?;
            self.ocr_cache.clear();
            Ok(())
        }
        .await;
        self.forget_removed(&sources, outcome.is_ok()).await;
        outcome
    }

    /// Get statistics about the current state
    pub async fn get_statistics(&self) -> Result<HashMap<String, String>> {
        let mut stats = HashMap::new();
        let chunk_count = self.store.count().await?;
        let doc_count = self.store.count_documents().await.unwrap_or(0);
        let fts_count = self.text_search.count()?;

        stats.insert("total_chunks".to_string(), chunk_count.to_string());
        stats.insert("total_documents".to_string(), doc_count.to_string());
        stats.insert("fts_indexed".to_string(), fts_count.to_string());
        stats.insert(
            "embedding_dimension".to_string(),
            self.config.embedding.dimension.to_string(),
        );
        stats.insert(
            "search_models_loaded".to_string(),
            self.has_search_models().to_string(),
        );
        stats.insert(
            "data_dir".to_string(),
            self.config.data_dir.display().to_string(),
        );

        Ok(stats)
    }

    /// Whether at least one indexed chunk was produced from `path`.
    ///
    /// The path is compared after the same normalization applied at ingest
    /// time (forward slashes; lower-cased on Windows), and also verbatim for
    /// documents added through `add_document` with a caller-supplied
    /// `file_path`. Used to gate file access: only files the user indexed may
    /// be read back for display.
    pub async fn is_indexed_source(&self, path: &Path) -> Result<bool> {
        let normalized = normalize_source_path(path);
        let verbatim = path.display().to_string();
        let mut candidates = vec![normalized];
        if !candidates.contains(&verbatim) {
            candidates.push(verbatim);
        }
        for candidate in candidates {
            let predicate = format!("source = '{}'", candidate.replace('\'', "''"));
            if !self
                .store
                .list_chunks(Some(&predicate), 1)
                .await?
                .is_empty()
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Count distinct documents in the index
    pub async fn count_documents(&self) -> Result<usize> {
        self.store.count_documents().await
    }

    /// Get document metadata for corpus stats: (doc_id, title, source)
    pub async fn get_document_info(&self) -> Result<Vec<(String, String, String)>> {
        self.store.get_document_info().await
    }

    /// How each document's file is named in the index, by `doc_id`: its
    /// stored [`DISPLAY_PATH_KEY`] and its `filename`, read from its first
    /// chunk (other metadata is skipped, not decoded). Documents indexed
    /// before the display path was stored have none; their spelling is
    /// resolved where it is shown ([`crate::path_case::PathSpellings`]).
    pub async fn document_names(&self) -> Result<HashMap<String, DocumentNames>> {
        Ok(self
            .store
            .first_chunk_metadata()
            .await?
            .into_iter()
            .filter_map(|(doc_id, json)| {
                let names: DocumentNames = serde_json::from_str(&json).ok()?;
                Some((doc_id, names))
            })
            .collect())
    }

    /// The indexed documents with chunks of an older [`INDEX_FORMAT`] than
    /// this build writes: they were embedded and keyword-indexed with another
    /// context than the chunks indexed now, so they rank on other terms. Each
    /// is indexed again by whatever indexed it (folder sync, the Library's
    /// file sources, the calendar), which replaces its chunks.
    pub async fn stale_sources(&self) -> Result<Vec<crate::storage::DocumentSourceRow>> {
        // Nothing writes an older format, so once none is left none comes
        // back: the scan over every chunk's metadata is skipped from then on.
        if self
            .no_stale_chunks
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            return Ok(Vec::new());
        }
        let stale = self
            .store
            .document_sources_where(Some(&current_format_excluded()))
            .await?;
        if stale.is_empty() {
            self.no_stale_chunks
                .store(true, std::sync::atomic::Ordering::Relaxed);
        }
        Ok(stale)
    }

    /// The indexed documents with chunks of an older [`CHUNKER_VERSION`]
    /// than this build makes: their text was read or cut another way, so
    /// each is read and chunked again in full by whatever indexed it (folder
    /// sync, the Library's file sources, the calendar). An upgrade in place
    /// cannot help them ([`Self::upgrade_in_place`]). Structure chunks whose
    /// text this build makes the same are raised in place first
    /// ([`Self::raise_current_structure_chunks`]), so only documents with
    /// other chunks of an older version are listed.
    pub async fn rechunk_sources(&self) -> Result<Vec<crate::storage::DocumentSourceRow>> {
        // Nothing writes an older version, so once none is left none comes back.
        if self
            .no_rechunk_chunks
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            return Ok(Vec::new());
        }
        self.raise_current_structure_chunks().await?;
        let outdated = self
            .store
            .document_sources_where(Some(&current_chunker_excluded()))
            .await?;
        if outdated.is_empty() {
            self.no_rechunk_chunks
                .store(true, std::sync::atomic::Ordering::Relaxed);
        }
        Ok(outdated)
    }

    /// Raises the structure chunks (`unit_kind` set) of a [`CHUNKER_VERSION`]
    /// from [`STRUCTURE_CHUNKS_SINCE`] on to the current one in place: this
    /// build would make the same text of their files, so only their metadata
    /// changes, and their text, vectors and ids stay. Other chunks keep their
    /// version, so a document with any of an older version is still listed by
    /// [`Self::rechunk_sources`] and read and chunked again in full. Chunks
    /// kept on purpose ([`CHUNKS_KEPT_FROM_KEY`]) keep theirs too: a raise is
    /// when they are looked at again. Each version is one update, all its
    /// chunks or none, so an update a quit cut short is made by the next call.
    /// Done once per engine, before anything compares a chunk's version with
    /// [`CHUNKER_VERSION`]; nothing writes an older version, so none comes back.
    async fn raise_current_structure_chunks(&self) -> Result<()> {
        if self
            .structure_chunks_raised
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            return Ok(());
        }
        // serde_json writes keys without spaces and escapes a quote inside a
        // value, so an entry appears verbatim and only as an entry.
        let quote = |text: &str| format!("'{}'", text.replace('\'', "''"));
        let current = format!("\"{CHUNKER_VERSION_KEY}\":\"{CHUNKER_VERSION}\"");
        for older in STRUCTURE_CHUNKS_SINCE..CHUNKER_VERSION {
            let entry = format!("\"{CHUNKER_VERSION_KEY}\":\"{older}\"");
            let predicate = format!(
                "metadata_json LIKE {} AND metadata_json LIKE {} AND metadata_json NOT LIKE {}",
                quote(&format!("%{entry}%")),
                quote("%\"unit_kind\":\"%"),
                quote(&format!("%\"{CHUNKS_KEPT_FROM_KEY}\":\"%")),
            );
            // Listed first: an update that matches nothing would still write.
            if self
                .store
                .document_sources_where(Some(&predicate))
                .await?
                .is_empty()
            {
                continue;
            }
            let raised = self
                .store
                .update_metadata_where(
                    &predicate,
                    &format!(
                        "replace(metadata_json, {}, {})",
                        quote(&entry),
                        quote(&current)
                    ),
                )
                .await?;
            tracing::info!(
                chunks = raised,
                from = older,
                to = CHUNKER_VERSION,
                "structure chunks raised to the current chunker in place, not embedded again"
            );
        }
        self.structure_chunks_raised
            .store(true, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }

    /// The indexed documents to index again: those of [`Self::stale_sources`]
    /// and of [`Self::rechunk_sources`], each once.
    pub async fn outdated_sources(&self) -> Result<Vec<crate::storage::DocumentSourceRow>> {
        let mut rows = self.stale_sources().await?;
        let mut seen: std::collections::HashSet<String> =
            rows.iter().map(|row| row.doc_id.clone()).collect();
        for row in self.rechunk_sources().await? {
            if seen.insert(row.doc_id.clone()) {
                rows.push(row);
            }
        }
        Ok(rows)
    }

    /// The indexed documents with chunks that name no OCR engine
    /// ([`crate::processing::parser::OCR_ENGINE_KEY`]): every document that
    /// was not read by OCR, and scans indexed before the engine was recorded.
    pub async fn documents_without_ocr_engine(
        &self,
    ) -> Result<Vec<crate::storage::DocumentSourceRow>> {
        self.store
            .document_sources_where(Some(&no_ocr_engine_recorded()))
            .await
    }
    /// The metadata stored with the first chunk of `source` (empty when it
    /// has none).
    pub async fn document_metadata(&self, source: &str) -> Result<HashMap<String, String>> {
        let first = self
            .store
            .list_chunks(Some(&source_predicate(source)), 1)
            .await?;
        Ok(first
            .first()
            .and_then(|hit| serde_json::from_str(&hit.metadata_json).ok())
            .unwrap_or_default())
    }

    /// The first chunk of `source` (a paper's title and abstract), or `None` when it has
    /// no chunks. `source` is read as [`crate::research::path_key`] reads it (trimmed, then
    /// normalised as the index stores it), the one spelling the per-paper search filters
    /// by, so any spelling of the path finds it. Reads only.
    pub async fn first_chunk(&self, source: &str) -> Result<Option<crate::storage::SearchHit>> {
        let source = normalize_source_path(Path::new(source.trim()));
        let predicate = format!("{} AND chunk_index = 0", source_predicate(&source));
        Ok(self
            .store
            .list_chunks(Some(&predicate), 1)
            .await?
            .into_iter()
            .next())
    }

    /// Brings the stored chunks of `source` to the current [`INDEX_FORMAT`]
    /// without reading its file: each chunk's context is made again from
    /// what was stored with it (title, section, unit kind; the opening from
    /// the document's first chunk), and the chunks are embedded and
    /// keyword-indexed again with it. Text, ids, pages, citations and refined
    /// tables stay as they are, and nothing is parsed: scans indexed before
    /// their OCR was cached are not read by OCR again. Possible for structure
    /// chunks only, whose context depends on nothing else; returns false,
    /// changing nothing, when a chunk is of another kind or there are none.
    /// Also false when a chunk is of an older [`CHUNKER_VERSION`]: its text
    /// is what the file is to be read and chunked again for, not kept.
    pub async fn upgrade_in_place(&mut self, source: &str) -> Result<bool> {
        self.upgrade_in_place_with(source, false).await
    }

    /// Records the chunks of `source` that are of an older [`CHUNKER_VERSION`]
    /// as kept on purpose (a scan that could be chunked again only by reading
    /// it with OCR again): their version becomes the current one, so they are
    /// no longer listed by [`Self::rechunk_sources`], and
    /// [`CHUNKS_KEPT_FROM_KEY`] records the version their text was made with
    /// (kept from an earlier keep when they have it). Only the metadata
    /// changes: text, vectors and ids stay. Returns the chunks marked.
    pub async fn keep_chunks_of_older_chunker(&mut self, source: &str) -> Result<u64> {
        // serde_json writes keys without spaces and escapes a quote inside a
        // value, so an entry appears verbatim and only as an entry. The
        // entries of version 1 go in front of the first one: the object's
        // opening `{` is replaced by the new entries (it is the first
        // character; one that is empty, `{}`, is never marked).
        let quote = |text: &str| format!("'{}'", text.replace('\'', "''"));
        let of_source = source_predicate(source);
        let current = format!("\"{CHUNKER_VERSION_KEY}\":\"{CHUNKER_VERSION}\"");
        let kept_marker = format!("%\"{CHUNKS_KEPT_FROM_KEY}\":\"%");
        let version_one = format!(
            "{{\"{CHUNKER_VERSION_KEY}\":\"{CHUNKER_VERSION}\",\"{CHUNKS_KEPT_FROM_KEY}\":\"1\","
        );
        // Version 1: no version entry at all.
        let mut marked = self
            .store
            .update_metadata_where(
                &format!(
                    "{of_source} AND metadata_json NOT LIKE {} AND metadata_json LIKE {}",
                    quote(&format!("%\"{CHUNKER_VERSION_KEY}\":\"%")),
                    quote("{\"%"),
                ),
                &format!("concat({}, substr(metadata_json, 2))", quote(&version_one)),
            )
            .await?;
        for older in (1..CHUNKER_VERSION).skip(1) {
            let entry = format!("\"{CHUNKER_VERSION_KEY}\":\"{older}\"");
            let has_entry = format!(
                "{of_source} AND metadata_json LIKE {}",
                quote(&format!("%{entry}%"))
            );
            // Kept before: the version their text is from is recorded already.
            marked += self
                .store
                .update_metadata_where(
                    &format!("{has_entry} AND metadata_json LIKE {}", quote(&kept_marker)),
                    &format!(
                        "replace(metadata_json, {}, {})",
                        quote(&entry),
                        quote(&current)
                    ),
                )
                .await?;
            marked += self
                .store
                .update_metadata_where(
                    &format!(
                        "{has_entry} AND metadata_json NOT LIKE {}",
                        quote(&kept_marker)
                    ),
                    &format!(
                        "replace(metadata_json, {}, {})",
                        quote(&entry),
                        quote(&format!("{current},\"{CHUNKS_KEPT_FROM_KEY}\":\"{older}\""))
                    ),
                )
                .await?;
        }
        tracing::info!(
            source = %crate::log_safe::file(source),
            chunks = marked,
            "chunks of an older chunker kept: re-chunking would read the file with OCR again"
        );
        Ok(marked)
    }

    /// The source (`space_id`) the chunks of `source` belong to, from its
    /// first chunk; `None` when it has none.
    pub async fn source_owner(&self, source: &str) -> Result<Option<String>> {
        Ok(self
            .store
            .list_chunks(Some(&source_predicate(source)), 1)
            .await?
            .into_iter()
            .next()
            .map(|hit| hit.space_id))
    }

    /// [`Self::upgrade_in_place`] for a document whose chunks of an older
    /// [`CHUNKER_VERSION`] are kept on purpose: a scan that could be chunked
    /// again only by reading it with OCR again (its reading is not in the OCR
    /// cache). Their contexts are brought to the current [`INDEX_FORMAT`];
    /// their text and their chunker version stay as they are.
    pub async fn upgrade_format_keeping_chunks(&mut self, source: &str) -> Result<bool> {
        self.upgrade_in_place_with(source, true).await
    }

    async fn upgrade_in_place_with(
        &mut self,
        source: &str,
        older_chunks_kept: bool,
    ) -> Result<bool> {
        // A structure chunk of an older version whose text is current is not
        // a reason to read its file again.
        self.raise_current_structure_chunks().await?;
        let current_chunker = CHUNKER_VERSION.to_string();
        let embedder = self
            .embeddings
            .clone()
            .ok_or_else(|| anyhow::Error::from(SearchModelsMissing))?;
        let mut hits = self
            .store
            .list_chunks(Some(&source_predicate(source)), 1_000_000)
            .await?;
        if hits.is_empty() {
            return Ok(false);
        }
        hits.sort_by(|a, b| {
            (a.doc_id.as_str(), a.chunk_index).cmp(&(b.doc_id.as_str(), b.chunk_index))
        });
        let count = |text: &str| {
            embedder
                .count_tokens(text)
                .unwrap_or_else(|| crate::embeddings::estimate_tokens(text))
        };
        let mut contexts = Vec::with_capacity(hits.len());
        let mut metadata = Vec::with_capacity(hits.len());
        for document in hits.chunk_by(|a, b| a.doc_id == b.doc_id) {
            let titled = DocumentContext::titled(document[0].title.as_str());
            let context = if document.len() > 1 {
                titled.with_opening(&document[0].text, &count)
            } else {
                titled
            };
            for hit in document {
                let meta: HashMap<String, String> = serde_json::from_str(&hit.metadata_json)
                    .with_context(|| format!("chunk {} has unreadable metadata", hit.id))?;
                if !older_chunks_kept && meta.get(CHUNKER_VERSION_KEY) != Some(&current_chunker) {
                    return Ok(false);
                }
                let section_path: Vec<String> = meta
                    .get("section_path")
                    .map(|path| path.split(" > ").map(str::to_string).collect())
                    .unwrap_or_default();
                let Some(chunk_context) = meta.get("unit_kind").and_then(|unit| {
                    crate::processing::structure_chunker::unit_context(
                        &context,
                        &section_path,
                        unit,
                    )
                }) else {
                    return Ok(false);
                };
                contexts.push(chunk_context);
                metadata.push(meta);
            }
        }

        let contextualized: Vec<String> = hits
            .iter()
            .zip(&contexts)
            .map(|(hit, context)| format!("{context}{}", hit.text))
            .collect();
        let texts: Vec<&str> = contextualized.iter().map(String::as_str).collect();
        let vectors = embedder.embed_documents(&texts)?;
        let now = chrono::Utc::now().timestamp();
        let mut records = Vec::with_capacity(hits.len());
        let mut fts_batch = Vec::with_capacity(hits.len());
        let mut chunk_ids = Vec::with_capacity(hits.len());
        for (((hit, context), mut meta), (vector, text)) in hits
            .into_iter()
            .zip(contexts)
            .zip(metadata)
            .zip(vectors.into_iter().zip(contextualized))
        {
            meta.insert(INDEX_FORMAT_KEY.to_string(), INDEX_FORMAT.to_string());
            meta.insert(CHUNK_CONTEXT_KEY.to_string(), context);
            chunk_ids.push(Uuid::parse_str(&hit.id).unwrap_or_else(|_| Uuid::new_v4()));
            fts_batch.push((hit.id.clone(), text, hit.title.clone(), hit.source.clone()));
            records.push(ChunkRecord {
                id: hit.id,
                doc_id: hit.doc_id,
                chunk_index: hit.chunk_index,
                text: hit.text,
                title: hit.title,
                source: hit.source,
                heading: hit.heading,
                vector,
                space_id: hit.space_id,
                metadata_json: serde_json::to_string(&meta)?,
                citation_json: hit.citation_json,
                created_at: now,
            });
        }
        let title = records[0].title.clone();
        let space_id = records[0].space_id.clone();
        self.remove_source_chunks(source).await?;
        self.store_prepared(PreparedDocument {
            title,
            space_id,
            records,
            fts_batch,
            chunk_ids,
        })
        .await?;
        tracing::info!(
            source = %crate::log_safe::file(source),
            "chunks brought to the current index format in place"
        );
        Ok(true)
    }

    /// The sources with a chunk not redacted by the current documents' redactor
    /// ([`REDACTOR_KEY`]): indexed before redaction, or under other rules.
    pub async fn sources_to_redact(&self) -> Result<Vec<String>> {
        let marker = format!(
            "%\"{REDACTOR_KEY}\":\"{}\"%",
            document_redactor_fingerprint()
        );
        let predicate = format!("metadata_json NOT LIKE '{}'", marker.replace('\'', "''"));
        let mut sources: Vec<String> = self
            .store
            .ids_and_sources_where(&predicate)
            .await?
            .into_iter()
            .map(|(_, source)| source)
            .collect();
        sources.sort();
        sources.dedup();
        Ok(sources)
    }

    /// Redacts the stored chunks of `source` with the current documents' redactor,
    /// in place, without reading its file: a scan is not read by OCR again. When a
    /// chunk's text, heading or context changes, the source's chunks are embedded
    /// and keyword-indexed again from the redacted text and replace the old ones;
    /// when none changes, only their [`REDACTOR_KEY`] is set. Returns whether any
    /// text changed (its old text is then to be purged from disk:
    /// [`Self::purge_deleted_text`]).
    pub async fn redact_stored_source(&mut self, source: &str) -> Result<bool> {
        let fingerprint = document_redactor_fingerprint().to_string();
        let hits = self
            .store
            .list_chunks(Some(&source_predicate(source)), 1_000_000)
            .await?;
        let mut changed = false;
        let mut rewritten = Vec::with_capacity(hits.len());
        let mut old_marks: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        for hit in hits {
            let mut meta: HashMap<String, String> = serde_json::from_str(&hit.metadata_json)
                .with_context(|| format!("chunk {} has unreadable metadata", hit.id))?;
            if let Some(old) = meta.get(REDACTOR_KEY).filter(|f| **f != fingerprint) {
                old_marks.insert(old.clone());
            }
            let (text, in_text) = DOCUMENT_REDACTOR.redact_counted(&hit.text);
            let (heading, in_heading) = DOCUMENT_REDACTOR.redact_counted(&hit.heading);
            let context = meta.get(CHUNK_CONTEXT_KEY).cloned().unwrap_or_default();
            let (context, in_context) = DOCUMENT_REDACTOR.redact_counted(&context);
            changed |= in_text + in_heading + in_context > 0;
            meta.insert(CHUNK_CONTEXT_KEY.to_string(), context.clone());
            meta.insert(REDACTOR_KEY.to_string(), fingerprint.clone());
            rewritten.push((hit, text, heading, context, meta));
        }
        if rewritten.is_empty() {
            return Ok(false);
        }
        if !changed {
            // Only the mark: in one update for chunks without one, one for each
            // older fingerprint.
            let quote = |text: &str| format!("'{}'", text.replace('\'', "''"));
            let of_source = source_predicate(source);
            let entry = format!("\"{REDACTOR_KEY}\":\"{fingerprint}\"");
            self.store
                .update_metadata_where(
                    &format!(
                        "{of_source} AND metadata_json NOT LIKE {} AND metadata_json LIKE {}",
                        quote(&format!("%\"{REDACTOR_KEY}\":\"%")),
                        quote("{\"%"),
                    ),
                    &format!(
                        "concat({}, substr(metadata_json, 2))",
                        quote(&format!("{{{entry},"))
                    ),
                )
                .await?;
            for old in old_marks {
                let old_entry = format!("\"{REDACTOR_KEY}\":\"{old}\"");
                self.store
                    .update_metadata_where(
                        &format!(
                            "{of_source} AND metadata_json LIKE {}",
                            quote(&format!("%{old_entry}%"))
                        ),
                        &format!(
                            "replace(metadata_json, {}, {})",
                            quote(&old_entry),
                            quote(&entry)
                        ),
                    )
                    .await?;
            }
            return Ok(false);
        }
        let embedder = self
            .embeddings
            .clone()
            .ok_or_else(|| anyhow::Error::from(SearchModelsMissing))?;
        let contextualized: Vec<String> = rewritten
            .iter()
            .map(|(_, text, _, context, _)| format!("{context}{text}"))
            .collect();
        let texts: Vec<&str> = contextualized.iter().map(String::as_str).collect();
        let vectors = embedder.embed_documents(&texts)?;
        let now = chrono::Utc::now().timestamp();
        let mut records = Vec::with_capacity(rewritten.len());
        let mut fts_batch = Vec::with_capacity(rewritten.len());
        let mut chunk_ids = Vec::with_capacity(rewritten.len());
        for ((hit, text, heading, _, meta), (vector, contextual)) in rewritten
            .into_iter()
            .zip(vectors.into_iter().zip(contextualized))
        {
            chunk_ids.push(Uuid::parse_str(&hit.id).unwrap_or_else(|_| Uuid::new_v4()));
            fts_batch.push((
                hit.id.clone(),
                contextual,
                hit.title.clone(),
                hit.source.clone(),
            ));
            records.push(ChunkRecord {
                id: hit.id,
                doc_id: hit.doc_id,
                chunk_index: hit.chunk_index,
                text,
                title: hit.title,
                source: hit.source,
                heading,
                vector,
                space_id: hit.space_id,
                metadata_json: serde_json::to_string(&meta)?,
                citation_json: hit.citation_json,
                created_at: now,
            });
        }
        let title = records[0].title.clone();
        let space_id = records[0].space_id.clone();
        self.remove_source_chunks(source).await?;
        self.store_prepared(PreparedDocument {
            title,
            space_id,
            records,
            fts_batch,
            chunk_ids,
        })
        .await?;
        tracing::info!(
            source = %crate::log_safe::file(source),
            "secrets in stored chunks redacted in place"
        );
        Ok(true)
    }

    /// [`Self::redact_stored_source`] for every source [`Self::sources_to_redact`]
    /// lists, then the old text purged from disk when any changed. Returns the
    /// sources whose text changed. `files` as for [`Self::purge_deleted_text`].
    pub async fn redact_stored_chunks(
        &mut self,
        files: &crate::storage::StoreFiles,
    ) -> Result<usize> {
        let mut changed = 0;
        for source in self.sources_to_redact().await? {
            if self.redact_stored_source(&source).await? {
                changed += 1;
            }
        }
        if changed > 0 {
            self.purge_deleted_text(files).await?;
        }
        Ok(changed)
    }

    /// One row per indexed document with its source path, space and chunk count.
    pub async fn document_sources(&self) -> Result<Vec<crate::storage::DocumentSourceRow>> {
        self.store.document_sources().await
    }

    /// Every stored chunk of one source, in chunk order: what the index holds
    /// for a document.
    pub async fn chunks_of_source(&self, source: &str) -> Result<Vec<crate::storage::SearchHit>> {
        let mut chunks = self
            .store
            .list_chunks(Some(&source_predicate(source)), 1_000_000)
            .await?;
        chunks.sort_by_key(|c| c.chunk_index);
        Ok(chunks)
    }

    /// One row per indexed source and space: its title.
    pub async fn document_titles(&self) -> Result<Vec<crate::storage::DocumentTitleRow>> {
        self.store.document_titles().await
    }

    /// Stored source paths that `path` refers to.
    ///
    /// A full path is normalised like the indexer normalises it and must match
    /// a stored source exactly. A bare file name (no directory separator)
    /// matches every indexed file with that name, so callers can detect
    /// ambiguity. Returns an empty list when nothing is indexed under `path`.
    pub async fn find_indexed_sources(&self, path: &str) -> Result<Vec<String>> {
        let trimmed = path.trim();
        if trimmed.is_empty() {
            return Ok(Vec::new());
        }
        let normalized = normalize_source_path(Path::new(trimmed));
        let predicate = format!("source = '{}'", normalized.replace('\'', "''"));
        let exact = self.store.list_chunks(Some(&predicate), 1).await?;
        if let Some(hit) = exact.into_iter().next() {
            return Ok(vec![hit.source]);
        }
        if normalized.contains('/') {
            return Ok(Vec::new());
        }
        let wanted = normalized.to_lowercase();
        let mut matches: Vec<String> = self
            .store
            .document_sources()
            .await?
            .into_iter()
            .map(|row| row.source)
            .filter(|source| {
                !source.contains("://")
                    && source
                        .rsplit('/')
                        .next()
                        .map(|name| name.to_lowercase() == wanted)
                        .unwrap_or(false)
            })
            .collect();
        matches.sort();
        matches.dedup();
        Ok(matches)
    }

    /// List all chunks matching an optional filter predicate (no vector search).
    /// This is the correct way to enumerate documents — NOT search_comprehensive("").
    /// Returns ComprehensiveResult for API compatibility.
    pub async fn list_documents(
        &self,
        filter: Option<MetadataFilter>,
        limit: usize,
    ) -> Result<Vec<ComprehensiveResult>> {
        let predicate = filter.as_ref().and_then(|f| f.to_lance_predicate());

        let hits = self.store.list_chunks(predicate.as_deref(), limit).await?;

        let mut results = Vec::with_capacity(hits.len());
        for hit in hits {
            let metadata: HashMap<String, String> =
                serde_json::from_str(&hit.metadata_json).unwrap_or_default();
            let citation: Citation = serde_json::from_str(&hit.citation_json).unwrap_or_default();

            let mut full_metadata = metadata;
            full_metadata.insert("doc_id".to_string(), hit.doc_id.clone());
            full_metadata.insert("chunk_index".to_string(), hit.chunk_index.to_string());
            full_metadata.insert("source_file".to_string(), hit.source.clone());
            full_metadata.insert("space_id".to_string(), hit.space_id.clone());

            results.push(ComprehensiveResult {
                id: Uuid::parse_str(&hit.id).unwrap_or_default(),
                score: 0.0,
                metadata: full_metadata,
                citation,
                snippet: hit.text.clone(),
                source_index: "list".to_string(),
            });
        }

        Ok(results)
    }

    /// Raw LanceDB query — returns SearchHit objects without wrapping in ComprehensiveResult.
    /// Useful for ID lookups during deletion.
    pub async fn list_documents_raw(
        &self,
        predicate: Option<&str>,
        limit: usize,
    ) -> Result<Vec<crate::storage::SearchHit>> {
        self.store.list_chunks(predicate, limit).await
    }

    /// The embedding model, when the search models are attached.
    pub fn embeddings(&self) -> Option<&dyn EmbeddingModel> {
        self.embeddings.as_deref()
    }

    /// A shared handle to the embedding model, for callers that embed outside the
    /// engine lock (inference is blocking; run it on a blocking thread).
    pub fn shared_embeddings(&self) -> Option<Arc<dyn EmbeddingModel>> {
        self.embeddings.clone()
    }

    /// Access to config
    pub fn config(&self) -> &RAGConfig {
        &self.config
    }

    /// Replace the search settings (fusion, threshold, candidates, diversity)
    /// and whether results are reranked. Takes effect on the next search; the
    /// index is unchanged. Reranking can only be turned on when the reranker
    /// was located at start (`features.enable_reranking` set then).
    pub fn set_search_config(
        &mut self,
        search: crate::config::SearchConfig,
        enable_reranking: bool,
    ) -> Result<()> {
        let mut config = self.config.clone();
        config.search = search;
        config.features.enable_reranking = enable_reranking;
        config.validate().map_err(anyhow::Error::msg)?;
        self.config = config;
        Ok(())
    }

    /// The chunk store's maintenance handle, usable without the engine lock.
    /// Run its passes without holding the engine: a purge waits for the
    /// store's files before it takes the engine's write lock
    /// ([`Self::files_for_purge`]), so a pass waiting for those files while
    /// holding the engine would deadlock with it.
    pub fn store_maintenance(&self) -> crate::storage::StoreMaintenance {
        self.store.maintenance()
    }

    /// Rebuild the Tantivy full-text index from LanceDB.
    /// Used after schema migration wipes the old index, or to repair inconsistencies.
    pub async fn rebuild_text_index(&mut self) -> Result<()> {
        self.text_search.clear()?;

        let all_chunks = self.store.list_chunks(None, 1_000_000).await?;
        let total = all_chunks.len();

        if total == 0 {
            tracing::info!("No chunks in LanceDB — nothing to rebuild");
            return Ok(());
        }

        // Each chunk is keyword-indexed with the context it was indexed with,
        // as when it was stored.
        let batch: Vec<(String, String, String, String)> = all_chunks
            .into_iter()
            .map(|hit| {
                let metadata: HashMap<String, String> =
                    serde_json::from_str(&hit.metadata_json).unwrap_or_default();
                let text = match metadata.get(CHUNK_CONTEXT_KEY) {
                    Some(context) => format!("{context}{}", hit.text),
                    None => hit.text,
                };
                (hit.id, text, hit.title, hit.source)
            })
            .collect();

        self.text_search.index_chunks_batch(&batch)?;
        self.text_search.commit()?;

        let indexed = self.text_search.count().unwrap_or(0);
        tracing::info!(
            total_chunks = total,
            indexed = indexed,
            "Tantivy index rebuilt from LanceDB"
        );
        Ok(())
    }

    /// Remove near-duplicate results using Jaccard similarity on word sets.
    /// Only deduplicates chunks from the SAME source file (overlapping windows).
    /// Chunks from different files are never merged — even if they have similar
    /// boilerplate (e.g. invoices with the same company header).
    fn deduplicate_results(results: &mut Vec<ComprehensiveResult>, threshold: f32) {
        use std::collections::HashSet;
        let keep: Vec<bool> = {
            let word_sets: Vec<HashSet<&str>> = results
                .iter()
                .map(|r| r.snippet.split_whitespace().collect::<HashSet<_>>())
                .collect();
            let mut kept_by_source: HashMap<&str, Vec<usize>> = HashMap::new();
            results
                .iter()
                .enumerate()
                .map(|(i, r)| {
                    let source = r.metadata.get("source_file").map_or("", String::as_str);
                    let kept = kept_by_source.entry(source).or_default();
                    let is_dup = kept
                        .iter()
                        .any(|&j| jaccard_exceeds(&word_sets[i], &word_sets[j], threshold));
                    if !is_dup {
                        kept.push(i);
                    }
                    !is_dup
                })
                .collect()
        };
        let mut flags = keep.into_iter();
        results.retain(|_| flags.next().unwrap_or(true));
        results.sort_by(|a, b| b.score.total_cmp(&a.score));
    }

    /// On a query about citations (the only queries that see bibliography
    /// entries), entries are kept below content chunks unless one outscores
    /// every content chunk (a query about a cited work). Order is otherwise
    /// unchanged.
    fn demote_reference_entries(results: &mut Vec<ComprehensiveResult>) {
        let is_reference = |r: &ComprehensiveResult| is_reference_entry(&r.metadata);
        let best_content = results
            .iter()
            .filter(|r| !is_reference(r))
            .map(|r| r.score)
            .fold(f32::NEG_INFINITY, f32::max);
        if best_content == f32::NEG_INFINITY {
            return;
        }
        let (mut head, tail): (Vec<_>, Vec<_>) = std::mem::take(results)
            .into_iter()
            .partition(|r| !is_reference(r) || r.score > best_content);
        head.extend(tail);
        *results = head;
    }

    /// Replaces each result's score with the cross-encoder's relevance and sorts
    /// by it. Candidates the cross-encoder could not tokenize keep their fused
    /// score.
    ///
    /// The cross-encoder returns logits: unbounded, and negative for most
    /// passages that do not answer the query. They are mapped through the
    /// sigmoid to a relevance in 0..1 (the order is unchanged), the same range
    /// as the fused scores, so that [`Self::apply_mmr_diversity`]'s
    /// multiplicative decay lowers a repeated source's score. Applied to a
    /// negative logit the decay raised it instead, by more for each further
    /// chunk of the same file, and a file's weakest chunks overtook the best
    /// passages of every other file.
    fn apply_rerank_scores(results: &mut [ComprehensiveResult], logits: &HashMap<String, f32>) {
        for result in results.iter_mut() {
            if let Some(&logit) = logits.get(&result.id.to_string()) {
                result.score = sigmoid(logit);
            }
        }
        results.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
    }

    /// Diminishing returns per source file: each further chunk of a file, in
    /// score order, gets `score *= lambda^count` (count = chunks of that file
    /// already seen), then the results are re-sorted. This balances depth
    /// (several chunks of one file) against spreading across files without a
    /// hard cap. Scores must be non-negative, as fused scores and the
    /// cross-encoder relevance from [`Self::apply_rerank_scores`] are; on a
    /// negative score the decay would raise it.
    fn apply_mmr_diversity(results: &mut [ComprehensiveResult], lambda: f32) {
        let mut source_seen: HashMap<String, u32> = HashMap::new();
        for result in results.iter_mut() {
            let source = result
                .metadata
                .get("source_file")
                .cloned()
                .unwrap_or_default();
            let count = source_seen.entry(source).or_insert(0);
            if *count > 0 {
                result.score *= lambda.powi(*count as i32);
            }
            *count += 1;
        }
        results.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
    }
}

/// A final score as the retrieval log prints it. The scores reaching the log are the
/// cross-encoder's relevance (0..1) times [`RAGEngine::apply_mmr_diversity`]'s
/// `0.5^n` per further chunk of a file, so with a few files over many results most are
/// far below 0.001 while still ordered: three decimals printed every one of them as
/// `0.000`. Small scores keep three significant digits instead.
fn score_label(score: f32) -> String {
    if score == 0.0 || !score.is_finite() || score.abs() >= 0.001 {
        format!("{score:.3}")
    } else {
        format!("{score:.2e}")
    }
}

#[cfg(test)]
mod score_label_tests {
    use super::*;

    #[test]
    fn small_scores_are_printed_with_their_digits_not_as_zero() {
        assert_eq!(score_label(0.184), "0.184");
        assert_eq!(score_label(0.0472), "0.047");
        assert_eq!(score_label(0.001), "0.001");
        assert_eq!(score_label(0.0), "0.000");
        // What the live log printed as "0.000": a relevance after MMR's decay.
        assert_eq!(score_label(sigmoid(-1.5) * 0.5f32.powi(12)), "4.45e-5");
        assert_eq!(score_label(0.000_412), "4.12e-4");
        assert_ne!(
            score_label(1e-9),
            score_label(2e-9),
            "distinct scores stay distinct"
        );
    }

    /// The decay that makes these scores small keeps every one of them positive and
    /// ordered: the order MMR leaves is the order that is printed and returned.
    #[test]
    fn mmr_decay_keeps_scores_positive_and_ordered() {
        let mut results: Vec<ComprehensiveResult> = (0..30u32)
            .map(|i| {
                let mut metadata = HashMap::new();
                let file = if i % 15 == 0 { "b.pdf" } else { "a.pdf" };
                metadata.insert("source_file".to_string(), file.to_string());
                ComprehensiveResult {
                    id: Uuid::from_u128(u128::from(i) + 1),
                    score: sigmoid(2.0 - i as f32 * 0.3),
                    metadata,
                    citation: Default::default(),
                    snippet: String::new(),
                    source_index: "hybrid".to_string(),
                }
            })
            .collect();
        RAGEngine::apply_mmr_diversity(&mut results, 0.5);
        assert!(results.iter().all(|r| r.score > 0.0));
        assert!(results.windows(2).all(|w| w[0].score >= w[1].score));
        assert!(results.iter().filter(|r| r.score < 0.0005).count() > 10);
        assert!(results.iter().all(|r| score_label(r.score) != "0.000"));
    }
}

#[cfg(test)]
impl RAGEngine {
    /// Stores `file` as a build of [`INDEX_FORMAT`] 1 did: chunks without a
    /// format or a stored context, keyword-indexed with their text only. The
    /// chunker version is kept: for tests of an upgrade from an index made by
    /// an earlier version whose chunk text needs no change, only the context.
    pub(crate) async fn commit_file_as_format_one(
        &mut self,
        mut file: PreparedFile,
    ) -> Result<Vec<Uuid>> {
        let mut texts: HashMap<String, String> = HashMap::new();
        for record in &mut file.document.records {
            let mut metadata: HashMap<String, String> =
                serde_json::from_str(&record.metadata_json)?;
            metadata.remove(INDEX_FORMAT_KEY);
            metadata.remove(CHUNK_CONTEXT_KEY);
            record.metadata_json = serde_json::to_string(&metadata)?;
            texts.insert(record.id.clone(), record.text.clone());
        }
        for (id, text, _, _) in &mut file.document.fts_batch {
            if let Some(plain) = texts.get(id) {
                text.clone_from(plain);
            }
        }
        self.no_stale_chunks
            .store(false, std::sync::atomic::Ordering::Relaxed);
        self.commit_file(file).await
    }

    /// Stores `file` as a build before [`CHUNKER_VERSION`] 2 did: chunks
    /// without a chunker version, in the current [`INDEX_FORMAT`], each with
    /// the text `old_text` makes of the text chunked now (an earlier chunker
    /// that lost part of it). For tests of the re-chunking of such an index.
    pub(crate) async fn commit_file_as_chunker_one(
        &mut self,
        mut file: PreparedFile,
        old_text: impl Fn(&str) -> String,
    ) -> Result<Vec<Uuid>> {
        for record in &mut file.document.records {
            let mut metadata: HashMap<String, String> =
                serde_json::from_str(&record.metadata_json)?;
            metadata.remove(CHUNKER_VERSION_KEY);
            record.metadata_json = serde_json::to_string(&metadata)?;
            record.text = old_text(&record.text);
        }
        self.no_rechunk_chunks
            .store(false, std::sync::atomic::Ordering::Relaxed);
        self.commit_file(file).await
    }

    /// Stores `file` as a build of chunker `version` did: chunks recording
    /// that version, in the current [`INDEX_FORMAT`], each with the text
    /// `old_text` makes of the text chunked now. Then the engine starts over
    /// as the next start of this build does: nothing raised or found yet.
    pub(crate) async fn commit_file_as_chunker(
        &mut self,
        mut file: PreparedFile,
        version: u32,
        old_text: impl Fn(&str) -> String,
    ) -> Result<Vec<Uuid>> {
        for record in &mut file.document.records {
            let mut metadata: HashMap<String, String> =
                serde_json::from_str(&record.metadata_json)?;
            metadata.insert(CHUNKER_VERSION_KEY.to_string(), version.to_string());
            record.metadata_json = serde_json::to_string(&metadata)?;
            record.text = old_text(&record.text);
        }
        self.no_rechunk_chunks
            .store(false, std::sync::atomic::Ordering::Relaxed);
        self.structure_chunks_raised
            .store(false, std::sync::atomic::Ordering::Relaxed);
        self.commit_file(file).await
    }
}

#[cfg(test)]
impl RAGEngine {
    /// Whether [`Self::rechunk_sources`] found nothing to re-chunk and skips
    /// its scan over every chunk's metadata from now on.
    pub(crate) fn rechunk_latched(&self) -> bool {
        self.no_rechunk_chunks
            .load(std::sync::atomic::Ordering::Relaxed)
    }
}

#[cfg(test)]
impl PreparedFile {
    /// The text of each chunk prepared, in order.
    pub(crate) fn chunk_texts(&self) -> Vec<String> {
        self.document
            .records
            .iter()
            .map(|record| record.text.clone())
            .collect()
    }
}

#[cfg(test)]
mod page_metadata_tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn mixed_separators_resolve_to_one_identity() {
        let a = normalize_source_path(Path::new(
            "C:/Users/V/Research Papers\\Test-Time Learning\\RoboTTT.pdf",
        ));
        let b = normalize_source_path(Path::new(
            "C:\\Users\\V\\Research Papers\\Test-Time Learning\\RoboTTT.pdf",
        ));
        let c = normalize_source_path(Path::new(
            "\\\\?\\C:\\Users\\V\\Research Papers\\.\\x\\..\\Test-Time Learning\\RoboTTT.pdf",
        ));
        assert_eq!(
            a,
            "c:/users/v/research papers/test-time learning/robottt.pdf"
        );
        assert_eq!(a, b);
        assert_eq!(a, c);
        assert_eq!(
            canonical_path(Path::new("C:/Users/V/Research Papers\\a.pdf")),
            std::path::PathBuf::from("C:\\Users\\V\\Research Papers\\a.pdf")
        );
        assert_eq!(
            canonical_path(Path::new("\\\\?\\UNC\\server\\share\\a.pdf")),
            std::path::PathBuf::from("\\\\server\\share\\a.pdf")
        );
    }

    #[cfg(windows)]
    #[test]
    fn legacy_spellings_cover_verbatim_and_forward_slash_forms() {
        let path = Path::new("C:\\Papers\\A.pdf");
        let canonical = normalize_source_path(path);
        let legacy = legacy_source_spellings(path, &canonical);
        assert!(legacy.contains(&"C:\\Papers\\A.pdf".to_string()));
        assert!(legacy.contains(&"C:/Papers/A.pdf".to_string()));
        assert!(!legacy.contains(&canonical));

        // The previous normalization kept verbatim prefixes and `.` parts.
        let verbatim = Path::new(r"\\?\C:\Papers\.\A.pdf");
        let canonical = normalize_source_path(verbatim);
        assert_eq!(canonical, "c:/papers/a.pdf");
        assert!(legacy_source_spellings(verbatim, &canonical)
            .contains(&"//?/c:/papers/./a.pdf".to_string()));
    }

    #[test]
    fn layout_metadata_round_trips_to_citation_pages() {
        use crate::processing::document_model::BBox;
        use crate::processing::structure_chunker::{ChunkLayout, ChunkRegion};
        let layout = ChunkLayout {
            page_start: Some(3),
            page_end: Some(4),
            regions: vec![
                ChunkRegion {
                    page: 3,
                    bbox: BBox::new(72.04, 400.0, 300.0, 700.0),
                },
                ChunkRegion {
                    page: 4,
                    bbox: BBox::new(72.0, 600.0, 300.0, 720.0),
                },
            ],
            section_path: vec!["3 Method".to_string(), "3.2 Chunkwise form".to_string()],
            block_kinds: vec!["paragraph", "equation"],
            unit: "text",
            incomplete: false,
        };
        let mut meta = HashMap::new();
        insert_layout_metadata(&mut meta, &layout);
        assert_eq!(page_numbers_from_metadata(&meta).as_deref(), Some("3-4"));
        assert_eq!(meta["section_path"], "3 Method > 3.2 Chunkwise form");
        assert_eq!(meta["block_kinds"], "paragraph,equation");
        assert_eq!(meta["unit_kind"], "text");
        assert!(!meta.contains_key(TABLE_INCOMPLETE_KEY));
        let regions: Vec<ChunkRegion> = serde_json::from_str(&meta["bboxes"]).expect("bbox json");
        assert_eq!(regions.len(), 2);
        assert_eq!(regions[0].page, 3);
        assert_eq!(regions[0].bbox.x0, 72.0);
        assert!(meta["bboxes"].contains("\"page\":3,\"x0\":72.0"));
    }

    fn result(score: f32, unit: &str) -> ComprehensiveResult {
        let mut metadata = HashMap::new();
        metadata.insert("unit_kind".to_string(), unit.to_string());
        ComprehensiveResult {
            id: Uuid::new_v4(),
            score,
            metadata,
            citation: Citation::default(),
            snippet: unit.to_string(),
            source_index: "hybrid".to_string(),
        }
    }

    fn chunk_of(source: &str, chunk_index: u32, fused: f32) -> ComprehensiveResult {
        let mut metadata = HashMap::new();
        metadata.insert("source_file".to_string(), source.to_string());
        metadata.insert("chunk_index".to_string(), chunk_index.to_string());
        ComprehensiveResult {
            id: Uuid::new_v4(),
            score: fused,
            metadata,
            citation: Citation::default(),
            snippet: format!("{source} chunk {chunk_index}"),
            source_index: "hybrid".to_string(),
        }
    }

    #[test]
    fn deduplication_keeps_the_order_of_the_results_it_keeps() {
        let with_text = |source: &str, score: f32, text: &str| {
            let mut r = chunk_of(source, 0, score);
            r.snippet = text.to_string();
            r
        };
        let overlap = "the tenant gives two months notice before the lease ends";
        let mut results = vec![
            with_text("a.txt", 1.0, overlap),
            with_text("a.txt", 0.9, &format!("{overlap} today")),
            with_text("b.txt", 0.5, "parking is on the street"),
            with_text("c.txt", 0.5, "quiet hours start at ten"),
            with_text("d.txt", 0.5, overlap),
            with_text("a.txt", 0.5, "rent is due on the first"),
        ];
        let ids: Vec<Uuid> = results.iter().map(|r| r.id).collect();
        RAGEngine::deduplicate_results(&mut results, 0.75);
        let kept: Vec<Uuid> = results.iter().map(|r| r.id).collect();
        assert_eq!(kept, [ids[0], ids[2], ids[3], ids[4], ids[5]]);
    }

    #[test]
    fn jaccard_matches_the_set_definition() {
        use std::collections::HashSet;
        let words = |s: &'static str| s.split_whitespace().collect::<HashSet<&str>>();
        let cases = [
            ("a b c d", "a b c d", 0.75, true),
            ("a b c d", "a b c d e", 0.75, true),
            ("a b c", "a b c d", 0.75, false),
            ("a b c d", "a b c x", 0.5, true),
            ("a b", "a b c d e f g h", 0.2, true),
            ("a", "a b c d e f g h i j", 0.1, false),
            ("", "", 0.0, false),
            ("", "a", -1.0, true),
        ];
        for (a, b, threshold, expected) in cases {
            let (a, b) = (words(a), words(b));
            let shared = a.intersection(&b).count();
            let union = a.union(&b).count();
            let by_definition = union > 0 && (shared as f32 / union as f32) > threshold;
            assert_eq!(by_definition, expected, "{a:?} {b:?} {threshold}");
            assert_eq!(jaccard_exceeds(&a, &b, threshold), expected);
            assert_eq!(jaccard_exceeds(&b, &a, threshold), expected);
        }
    }

    #[test]
    fn a_failed_extra_search_keeps_the_first_candidates() {
        let hit = |id: &str| crate::storage::SearchHit {
            id: id.to_string(),
            doc_id: "d".to_string(),
            chunk_index: 0,
            text: String::new(),
            title: String::new(),
            source: "a.pdf".to_string(),
            heading: String::new(),
            space_id: String::new(),
            metadata_json: String::new(),
            citation_json: String::new(),
            score: 0.5,
        };
        let mut hits = vec![hit("1"), hit("2")];
        add_extra_hits(&mut hits, Err(anyhow::anyhow!("LanceDB query failed")));
        assert_eq!(hits.len(), 2);
        add_extra_hits(&mut hits, Ok(vec![hit("2"), hit("3")]));
        let ids: Vec<&str> = hits.iter().map(|h| h.id.as_str()).collect();
        assert_eq!(ids, ["1", "2", "3"], "known chunks are not added twice");
    }

    #[test]
    fn crowded_files_are_excluded_from_the_extra_candidate_search() {
        let hit = |source: &str| crate::storage::SearchHit {
            id: Uuid::new_v4().to_string(),
            doc_id: source.to_string(),
            chunk_index: 0,
            text: String::new(),
            title: String::new(),
            source: source.to_string(),
            heading: String::new(),
            space_id: String::new(),
            metadata_json: String::new(),
            citation_json: String::new(),
            score: 0.5,
        };
        let hits = [
            hit("survey.pdf"),
            hit("thesis.pdf"),
            hit("survey.pdf"),
            hit("o'brien.pdf"),
        ];
        assert_eq!(crowded_sources(&hits, 2), ["survey.pdf"]);
        assert_eq!(crowded_sources(&hits, 1).len(), 3);
        assert!(crowded_sources(&hits, 3).is_empty());
        assert_eq!(
            excluding_sources(None, &["survey.pdf".to_string(), "o'brien.pdf".to_string()]),
            "source NOT IN ('survey.pdf', 'o''brien.pdf')"
        );
        assert_eq!(
            excluding_sources(Some("space_id = 'a'"), &["x.pdf".to_string()]),
            "(space_id = 'a') AND source NOT IN ('x.pdf')"
        );
    }

    #[test]
    fn the_pool_limit_admits_other_files_first_and_keeps_order() {
        let order = |results: &[ComprehensiveResult]| -> Vec<String> {
            results.iter().map(|r| r.snippet.clone()).collect()
        };
        let mut results: Vec<ComprehensiveResult> = [
            ("long.pdf", 0),
            ("long.pdf", 1),
            ("long.pdf", 2),
            ("long.pdf", 3),
            ("short.pdf", 0),
            ("long.pdf", 4),
            ("other.pdf", 0),
        ]
        .iter()
        .enumerate()
        .map(|(i, (source, chunk))| chunk_of(source, *chunk, 1.0 - 0.1 * i as f32))
        .collect();
        let mut capped = results.clone();
        limit_per_source(&mut capped, 2, 0.0, 4);
        assert_eq!(
            order(&capped),
            [
                "long.pdf chunk 0",
                "long.pdf chunk 1",
                "short.pdf chunk 0",
                "other.pdf chunk 0"
            ]
        );
        // The open head of the pool keeps one file's best chunks: with three of
        // four slots open, a third chunk of the file stays in the pool.
        let many: Vec<ComprehensiveResult> = [
            ("long.pdf", 0),
            ("long.pdf", 1),
            ("long.pdf", 2),
            ("a.pdf", 0),
            ("b.pdf", 0),
            ("c.pdf", 0),
        ]
        .iter()
        .enumerate()
        .map(|(i, (source, chunk))| chunk_of(source, *chunk, 1.0 - 0.1 * i as f32))
        .collect();
        let mut closed = many.clone();
        limit_per_source(&mut closed, 2, 0.0, 4);
        assert_eq!(
            order(&closed),
            [
                "long.pdf chunk 0",
                "long.pdf chunk 1",
                "a.pdf chunk 0",
                "b.pdf chunk 0"
            ]
        );
        let mut open = many;
        limit_per_source(&mut open, 2, 0.75, 4);
        assert_eq!(
            order(&open),
            [
                "long.pdf chunk 0",
                "long.pdf chunk 1",
                "long.pdf chunk 2",
                "a.pdf chunk 0"
            ]
        );
        // Too few other files: the best remaining candidates fill the pool.
        limit_per_source(&mut results, 2, 0.0, 6);
        assert_eq!(
            order(&results),
            [
                "long.pdf chunk 0",
                "long.pdf chunk 1",
                "long.pdf chunk 2",
                "long.pdf chunk 3",
                "short.pdf chunk 0",
                "other.pdf chunk 0"
            ]
        );
    }

    #[test]
    fn diversity_after_reranking_never_lifts_a_files_weak_chunks() {
        // Cross-encoder logits observed for "How large is the security deposit
        // under the Saffron Estates lease?": the lease's title chunk, then its
        // rent-and-deposit chunk (the answer), then chunks that do not answer
        // the question, most of them from one invoice.
        let scored = [
            ("lease.pdf", 0, 2.4448),
            ("lease.pdf", 1, -3.8898),
            ("invoice.pdf", 5, -10.4067),
            ("lease.pdf", 2, -10.6107),
            ("invoice.pdf", 3, -10.6670),
            ("invoice.pdf", 6, -10.7457),
            ("invoice.pdf", 4, -10.7980),
            ("study.md", 1, -11.1144),
            ("invoice.pdf", 2, -11.3587),
            ("invoice.pdf", 0, -11.3590),
            ("invoice.pdf", 1, -11.4041),
        ];
        // Fused order differs from the cross-encoder's, as in the real search.
        let mut results: Vec<ComprehensiveResult> = scored
            .iter()
            .enumerate()
            .map(|(i, (source, chunk, _))| chunk_of(source, *chunk, 1.0 - 0.05 * i as f32))
            .rev()
            .collect();
        let logits: HashMap<String, f32> = results
            .iter()
            .zip(scored.iter().rev())
            .map(|(r, (_, _, logit))| (r.id.to_string(), *logit))
            .collect();

        RAGEngine::apply_rerank_scores(&mut results, &logits);
        let relevance: HashMap<Uuid, f32> = results.iter().map(|r| (r.id, r.score)).collect();

        RAGEngine::apply_mmr_diversity(&mut results, 0.5);
        let order: Vec<(&str, &str)> = results
            .iter()
            .map(|r| {
                (
                    r.metadata["source_file"].as_str(),
                    r.metadata["chunk_index"].as_str(),
                )
            })
            .collect();

        // The answer stays right below the title chunk of the same lease; the
        // invoice's repeated chunks do not climb over it.
        assert_eq!(order[..2], [("lease.pdf", "0"), ("lease.pdf", "1")]);
        assert_eq!(order[2], ("invoice.pdf", "5"));
        // Diversity only ever lowers a score.
        for r in &results {
            assert!(r.score <= relevance[&r.id], "{:?} rose", r.metadata);
        }
        // Within a file, the cross-encoder's order is kept.
        let invoice: Vec<&str> = order
            .iter()
            .filter(|(s, _)| *s == "invoice.pdf")
            .map(|(_, c)| *c)
            .collect();
        assert_eq!(invoice, ["5", "3", "6", "4", "2", "0", "1"]);
        // Relevance has the fused scores' range.
        assert!(relevance.values().all(|s| (0.0..=1.0).contains(s)));
    }

    #[test]
    fn reference_entries_rank_below_content_unless_they_beat_it() {
        // Input is score-sorted, as after reranking and MMR.
        let mut results = vec![
            result(0.95, "reference_entry"),
            result(0.9, "text"),
            result(0.5, "reference_entry"),
            result(0.4, "text"),
        ];
        RAGEngine::demote_reference_entries(&mut results);
        let order: Vec<(f32, String)> = results
            .iter()
            .map(|r| (r.score, r.metadata["unit_kind"].clone()))
            .collect();
        let expected: Vec<(f32, String)> = [
            (0.95, "reference_entry"),
            (0.9, "text"),
            (0.4, "text"),
            (0.5, "reference_entry"),
        ]
        .iter()
        .map(|(s, k)| (*s, k.to_string()))
        .collect();
        assert_eq!(order, expected);
    }

    #[test]
    fn only_queries_about_citations_seek_references() {
        for query in [
            "which paper proposed the delta rule",
            "Who introduced linear attention?",
            "what does the DeltaNet paper cite",
            "papers citing Katharopoulos et al.",
            "list the references of the RWKV paper",
            "bibliography of the survey",
            "the original paper on fast weights",
        ] {
            assert!(seeks_references(query), "{query}");
        }
        for query in [
            "delta rule parallelized over sequence length",
            "how is the chunkwise form computed",
            "what is the recall of HNSW",
            "who won the benchmark",
        ] {
            assert!(!seeks_references(query), "{query}");
        }
    }

    /// A scan indexed from the OCR cache loses its entry when it leaves the
    /// index, by file or by its source's space.
    #[tokio::test]
    async fn ocr_cache_entries_leave_the_cache_with_their_files() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = crate::config::RAGConfig::default();
        config.data_dir = dir.path().join("data");
        config.embedding.model_dir = dir.path().join("models");
        config.embedding.use_e5 = false;
        config.embedding.dimension = crate::statements::testing::DIM;
        // PP-OCRv6 only, and it is not installed: the scans index only from the cache.
        config.ocr.engine = crate::config::OcrEngineChoice::PpOcr;
        let mut engine = RAGEngine::new(config).await.unwrap();
        engine
            .attach_search_models(SearchModels::from_embedder(Arc::new(
                crate::statements::testing::WordEmbedder::default(),
            )))
            .unwrap();
        let corpus = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../shodh-eval/data/scanned/corpus/contracts/lease-saffron-tidewater-scan.pdf");
        let index = |name: &str| {
            let path = dir.path().join(name);
            std::fs::copy(&corpus, &path).unwrap();
            path
        };
        let cache = engine.ocr_cache.clone();

        let by_file = index("a-scan.pdf");
        let source = normalize_source_path(&by_file);
        cache
            .put(&crate::processing::parser::tests::cached_scan(
                &by_file,
                "Rent is due monthly",
            ))
            .unwrap();
        engine
            .add_document_from_file(
                &by_file,
                HashMap::from([("space_id".to_string(), "s1".to_string())]),
            )
            .await
            .expect("indexed from the OCR cache");
        assert!(cache.get(&source).is_some());
        engine
            .delete_by_source(&by_file.to_string_lossy())
            .await
            .unwrap();
        assert!(cache.get(&source).is_none(), "removed with its file");

        let by_space = index("b-scan.pdf");
        let source = normalize_source_path(&by_space);
        cache
            .put(&crate::processing::parser::tests::cached_scan(
                &by_space,
                "Rent is due monthly",
            ))
            .unwrap();
        engine
            .add_document_from_file(
                &by_space,
                HashMap::from([("space_id".to_string(), "s2".to_string())]),
            )
            .await
            .unwrap();
        engine.delete_by_space_id("s1").await.unwrap();
        assert!(cache.get(&source).is_some(), "another space's file stays");
        engine.delete_by_space_id("s2").await.unwrap();
        assert!(cache.get(&source).is_none(), "removed with its space");
    }

    async fn engine_with_paper(dir: &Path) -> RAGEngine {
        let mut config = crate::config::RAGConfig::default();
        config.data_dir = dir.join("data");
        config.embedding.model_dir = dir.join("models");
        config.embedding.use_e5 = false;
        config.embedding.dimension = crate::statements::testing::DIM;
        config.search.min_score_threshold = 0.0;
        let mut engine = RAGEngine::new(config).await.unwrap();
        engine
            .attach_search_models(SearchModels::from_embedder(Arc::new(
                crate::statements::testing::WordEmbedder::default(),
            )))
            .unwrap();
        // The reported case: the References section shares the query's words with
        // the introduction and outscored it.
        let paper = dir.join("deltanet.tex");
        std::fs::write(
            &paper,
            r"\documentclass{article}
\begin{document}
\section{Introduction}
We show how the delta rule update of linear transformers is parallelized over
sequence length with a chunkwise form, so training on long sequences is efficient.
\section{Experiments}
Language models trained on long documents reach lower perplexity.
\begin{thebibliography}{9}
\bibitem{yang} S. Yang. Parallelizing the delta rule over sequence length. 2024.
\bibitem{schlag} I. Schlag. The delta rule over sequence length in fast weight programmers. 2021.
\end{thebibliography}
\end{document}
",
        )
        .unwrap();
        engine
            .add_document_from_file(&paper, HashMap::new())
            .await
            .unwrap();
        engine
    }

    fn test_engine_config(dir: &Path) -> RAGConfig {
        let mut config = crate::config::RAGConfig::default();
        config.data_dir = dir.join("data");
        config.embedding.model_dir = dir.join("models");
        config.embedding.use_e5 = false;
        config.embedding.dimension = crate::statements::testing::DIM;
        config.search.min_score_threshold = 0.0;
        config
    }

    #[test]
    fn warming_up_without_an_installed_search_model_does_nothing() {
        let embedder: SharedEmbedder = Arc::new(LazyModel::new("embedder"));
        assert!(!RAGEngine::warm_up(&embedder));
        assert!(!embedder.is_loaded());
    }

    async fn test_engine(dir: &Path) -> RAGEngine {
        let mut engine = RAGEngine::new(test_engine_config(dir)).await.unwrap();
        engine
            .attach_search_models(SearchModels::from_embedder(Arc::new(
                crate::statements::testing::WordEmbedder::default(),
            )))
            .unwrap();
        engine
    }

    /// Evidence tables with a row, a filled cell and a cache entry for each of `papers`.
    struct SeededTables {
        store: Arc<crate::research::tables::TableStore>,
        table_id: String,
        column_key: String,
        papers: Vec<String>,
    }

    fn seeded_tables(dir: &Path, papers: &[&Path]) -> SeededTables {
        use crate::research::tables::{
            Cell, CellStatus, CellValue, ColumnKind, ColumnSpec, TableStore,
        };
        use crate::workspaces::{NewWorkspace, WorkspaceAuthor, WorkspaceStore};
        let database = dir.join("shodh.db");
        let workspace = WorkspaceStore::open(&database, None)
            .unwrap()
            .create(
                &NewWorkspace {
                    name: "Survey".to_string(),
                    ..Default::default()
                },
                WorkspaceAuthor::User,
            )
            .unwrap()
            .id;
        let store = Arc::new(TableStore::open(&database, None).unwrap());
        let table = store.create_table(&workspace, "Datasets").unwrap();
        let column = store
            .add_column(
                &table.id,
                &ColumnSpec {
                    question: "Which dataset?".to_string(),
                    kind: ColumnKind::Text,
                    options: Vec::new(),
                    instructions: String::new(),
                },
            )
            .unwrap();
        let papers: Vec<String> = papers
            .iter()
            .map(|p| p.to_string_lossy().to_string())
            .collect();
        let rows = store.add_rows(&table.id, &papers).unwrap();
        for (i, row) in rows.iter().enumerate() {
            let hash = format!("hash-{i}");
            let cell = Cell {
                table_id: table.id.clone(),
                row_id: row.id.clone(),
                column_id: column.id.clone(),
                status: CellStatus::Verified,
                value: Some(CellValue::Text {
                    text: "LAION-400M".to_string(),
                }),
                quote: Some("We pre-train on LAION-400M".to_string()),
                chunk_id: None,
                page: Some(3),
                bboxes: None,
                model: Some("test-model".to_string()),
                column_revision: Some(column.revision),
                paper_hash: Some(hash.clone()),
                filled_at: Some("2026-10-22T00:00:00.000Z".to_string()),
                edited_at: None,
                error: None,
            };
            let entry = crate::research::tables::CacheEntry {
                paper_hash: hash,
                column_key: column.key.clone(),
                model: "test-model".to_string(),
                response_json: "{\"answer\":\"LAION-400M\"}".to_string(),
            };
            assert!(store.store_fill(&cell, Some(&entry)).unwrap());
        }
        SeededTables {
            store,
            table_id: table.id,
            column_key: column.key,
            papers,
        }
    }

    impl SeededTables {
        /// Whether paper `i` still has its row, its cell and its cached quote (all
        /// three, or none: a paper is never half forgotten).
        fn keeps(&self, i: usize) -> bool {
            let key = crate::research::path_key(&self.papers[i]);
            let row = self
                .store
                .rows(&self.table_id)
                .unwrap()
                .into_iter()
                .find(|r| r.document_id == key);
            let cells = self.store.cells(&self.table_id).unwrap();
            let cell = row
                .as_ref()
                .is_some_and(|row| cells.iter().any(|c| c.row_id == row.id));
            let cached = self
                .store
                .cached(&format!("hash-{i}"), &self.column_key, "test-model")
                .unwrap()
                .is_some();
            assert_eq!(row.is_some(), cell, "row and cell of paper {i}");
            assert_eq!(row.is_some(), cached, "row and cached quote of paper {i}");
            row.is_some()
        }
    }

    /// Writes and indexes a note about `word` as `dir/name` in `space`.
    async fn index_note(
        engine: &mut RAGEngine,
        dir: &Path,
        name: &str,
        word: &str,
        space: &str,
    ) -> std::path::PathBuf {
        let path = dir.join(name);
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(
            &path,
            format!(
                "# Notes\n\nThe {word} was seen near the river at dawn. The {word} returned \
                 the next morning, and the field notes describe the {word} at length.\n"
            ),
        )
        .unwrap();
        let metadata = if space.is_empty() {
            HashMap::new()
        } else {
            HashMap::from([("space_id".to_string(), space.to_string())])
        };
        engine
            .add_document_from_file(&path, metadata)
            .await
            .unwrap();
        path
    }

    /// An engine reporting its removals to evidence tables that hold papers `a`, `b`
    /// and `c` (indexed in the spaces `spaces`).
    async fn engine_with_tables(
        dir: &Path,
        spaces: [&str; 3],
    ) -> (RAGEngine, SeededTables, [std::path::PathBuf; 3]) {
        let mut engine = test_engine(dir).await;
        let papers = dir.join("papers");
        let a = index_note(&mut engine, &papers, "a.md", "zebra", spaces[0]).await;
        let b = index_note(&mut engine, &papers, "b.md", "otter", spaces[1]).await;
        let c = index_note(&mut engine, &papers, "c.md", "heron", spaces[2]).await;
        let tables = seeded_tables(dir, &[&a, &b, &c]);
        engine.set_removal_observer(Some(tables.store.clone()));
        (engine, tables, [a, b, c])
    }

    /// Forget erases everywhere: every way a paper leaves the index also removes its
    /// rows, cells and cached quotes, and leaves the other papers' alone.
    #[tokio::test]
    async fn removing_a_file_by_its_path_forgets_it_in_the_tables() {
        let dir = tempfile::tempdir().unwrap();
        let (mut engine, tables, [a, ..]) =
            engine_with_tables(dir.path(), ["s1", "s1", "s1"]).await;
        // Another spelling of the path reaches the same row.
        engine
            .delete_by_source(&a.to_string_lossy().replace('\\', "/"))
            .await
            .unwrap();
        assert!(!tables.keeps(0));
        assert!(tables.keeps(1) && tables.keeps(2));
    }

    #[tokio::test]
    async fn removing_a_document_by_its_id_forgets_it_in_the_tables() {
        let dir = tempfile::tempdir().unwrap();
        let (mut engine, tables, [_, b, _]) =
            engine_with_tables(dir.path(), ["s1", "s1", "s1"]).await;
        let source = normalize_source_path(&b);
        let doc_id = engine
            .document_sources()
            .await
            .unwrap()
            .into_iter()
            .find(|row| row.source == source)
            .unwrap()
            .doc_id;
        engine.delete_by_doc_id(&doc_id).await.unwrap();
        assert!(!tables.keeps(1));
        assert!(tables.keeps(0) && tables.keeps(2));
    }

    #[tokio::test]
    async fn removing_a_space_forgets_its_files_in_the_tables() {
        let dir = tempfile::tempdir().unwrap();
        let (mut engine, tables, _) = engine_with_tables(dir.path(), ["s1", "s2", "s1"]).await;
        engine.delete_by_space_id("s1").await.unwrap();
        assert!(!tables.keeps(0) && !tables.keeps(2));
        assert!(tables.keeps(1));
    }

    #[tokio::test]
    async fn removing_a_library_source_forgets_its_files_and_the_unowned_ones_under_it() {
        let dir = tempfile::tempdir().unwrap();
        // `b` belongs to no source (indexed before chunks recorded theirs) and lies
        // under the removed folder; `c` is the source of another folder.
        let (mut engine, tables, _) = engine_with_tables(dir.path(), ["papers", "", "other"]).await;
        let folder = dir.path().join("papers").display().to_string();
        engine
            .delete_library_source("papers", Some(folder.as_str()), &[])
            .await
            .unwrap();
        assert!(!tables.keeps(0) && !tables.keeps(1));
        assert!(tables.keeps(2));
    }

    #[tokio::test]
    async fn clearing_the_index_forgets_every_file_in_the_tables() {
        let dir = tempfile::tempdir().unwrap();
        let (mut engine, tables, _) = engine_with_tables(dir.path(), ["s1", "s2", ""]).await;
        engine.clear_all_data().await.unwrap();
        assert!(!tables.keeps(0) && !tables.keeps(1) && !tables.keeps(2));
    }

    #[tokio::test]
    async fn indexing_a_file_again_does_not_forget_it() {
        let dir = tempfile::tempdir().unwrap();
        let (mut engine, tables, [a, ..]) =
            engine_with_tables(dir.path(), ["s1", "s1", "s1"]).await;
        engine
            .add_document_from_file(&a, HashMap::new())
            .await
            .unwrap();
        assert!(tables.keeps(0) && tables.keeps(1) && tables.keeps(2));
    }

    /// An observer that fails while `failing` is set.
    struct FlakyObserver {
        inner: Arc<crate::research::tables::TableStore>,
        failing: std::sync::atomic::AtomicBool,
    }

    impl LibraryRemovalObserver for FlakyObserver {
        fn forget_sources(&self, sources: &[String]) -> Result<()> {
            if self.failing.load(std::sync::atomic::Ordering::SeqCst) {
                anyhow::bail!("the database is locked (injected)");
            }
            self.inner.forget_sources(sources)
        }

        fn forget_all(&self) -> Result<()> {
            if self.failing.load(std::sync::atomic::Ordering::SeqCst) {
                anyhow::bail!("the database is locked (injected)");
            }
            LibraryRemovalObserver::forget_all(&*self.inner)
        }
    }

    /// An observer that counts what it is told.
    #[derive(Default)]
    struct CountingObserver {
        calls: std::sync::atomic::AtomicUsize,
    }

    impl LibraryRemovalObserver for CountingObserver {
        fn forget_sources(&self, _: &[String]) -> Result<()> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        }

        fn forget_all(&self) -> Result<()> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        }
    }

    /// A long file of `sections` sections that all mention `word`.
    fn long_note(word: &str, sections: usize) -> String {
        let mut text = format!("# Long {word} survey\n\nAn overview of the {word}.\n");
        for i in 0..sections {
            text.push_str(&format!(
                "\n## Part {i}\n\nPart {i} describes the {word} again: the {word} rose, the \
                 {word} faded, and observers recorded the {word} in detail for part {i}.\n"
            ));
        }
        text
    }

    /// The search beyond the crowded files keeps the search's scope: with crowded
    /// files inside and outside a space or file limit, every result is inside it,
    /// and inside a space the other file the crowded one hid still reaches the
    /// results.
    #[tokio::test]
    async fn the_search_beyond_crowded_files_stays_in_scope() {
        let dir = tempfile::tempdir().unwrap();
        let mut engine = test_engine(dir.path()).await;
        let mut search = engine.config().search.clone();
        search.pool_source_cap = 2;
        let rerank = engine.config().features.enable_reranking;
        engine.set_search_config(search, rerank).unwrap();
        let write = |name: &str, body: String| {
            let path = dir.path().join(name);
            std::fs::write(&path, body).unwrap();
            path
        };
        let long_in = write("long-in.md", long_note("comet", 60));
        let short_in = write(
            "short-in.md",
            "# Short\n\nOne line about the comet.\n".to_string(),
        );
        let long_out = write("long-out.md", long_note("comet", 60));
        let short_out = write(
            "short-out.md",
            "# Other\n\nThe comet once more.\n".to_string(),
        );
        for (path, space) in [
            (&long_in, "in"),
            (&short_in, "in"),
            (&long_out, "out"),
            (&short_out, "out"),
        ] {
            engine
                .add_document_from_file(
                    path,
                    HashMap::from([("space_id".to_string(), space.to_string())]),
                )
                .await
                .unwrap();
        }
        let source_of = |r: &ComprehensiveResult| r.metadata["source_file"].clone();

        let in_space = MetadataFilter {
            space_id: Some("in".to_string()),
            ..MetadataFilter::default()
        };
        let results = Box::pin(engine.search_comprehensive("comet", 5, Some(in_space)))
            .await
            .unwrap();
        assert!(!results.is_empty());
        for r in &results {
            assert_eq!(r.metadata["space_id"], "in", "{}", source_of(r));
        }
        assert!(
            results
                .iter()
                .any(|r| source_of(r) == normalize_source_path(&short_in)),
            "the file the crowded one hid reaches the results: {:?}",
            results.iter().map(source_of).collect::<Vec<_>>()
        );

        let one_file = MetadataFilter {
            source_path: Some(normalize_source_path(&long_out)),
            ..MetadataFilter::default()
        };
        let results = Box::pin(engine.search_comprehensive("comet", 5, Some(one_file)))
            .await
            .unwrap();
        assert!(!results.is_empty());
        for r in &results {
            assert_eq!(source_of(r), normalize_source_path(&long_out));
        }

        let either = MetadataFilter {
            any_of: Some(crate::types::SourceSet {
                space_ids: vec!["out".to_string()],
                source_paths: Vec::new(),
            }),
            ..MetadataFilter::default()
        };
        let results = Box::pin(engine.search_comprehensive("comet", 5, Some(either)))
            .await
            .unwrap();
        assert!(!results.is_empty());
        for r in &results {
            assert_eq!(r.metadata["space_id"], "out", "{}", source_of(r));
        }
    }

    /// A table fill searches one paper, by any spelling of its path, and starts from
    /// its first chunk.
    #[tokio::test]
    async fn a_paper_index_searches_only_that_paper_and_finds_its_first_chunk() {
        use crate::research::tables::passages::PaperIndex;

        let dir = tempfile::tempdir().unwrap();
        let mut engine = test_engine(dir.path()).await;
        let a = dir.path().join("alpha.md");
        let b = dir.path().join("beta.md");
        let mut alpha = String::from(
            "# Alpha retrieval\n\nAlpha abstract: dense retrieval with a dataset of papers.\n",
        );
        for i in 0..40 {
            alpha.push_str(&format!(
                "\n## Section {i}\n\nAlpha section {i} reports the dataset size and the method. \
                 The evaluation of section {i} compares retrieval quality, memory use and latency \
                 on the dataset, and it explains how the method was tuned for that section.\n"
            ));
        }
        std::fs::write(&a, alpha).unwrap();
        std::fs::write(&b, "# Beta\n\nBeta also reports a dataset and a method.\n").unwrap();
        engine
            .add_document_from_file(&a, HashMap::new())
            .await
            .unwrap();
        engine
            .add_document_from_file(&b, HashMap::new())
            .await
            .unwrap();

        // Several chunks, so the test proves chunk 0 is chosen, not merely the only one.
        let chunks = engine
            .store
            .list_chunks(Some(&source_predicate(&normalize_source_path(&a))), 1_000)
            .await
            .unwrap();
        assert!(chunks.len() > 1, "{} chunks", chunks.len());
        let first = engine
            .first_chunk(&a.to_string_lossy())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(first.chunk_index, 0);
        assert!(first.text.contains("Alpha"), "{}", first.text);

        // Reading a paper never reports a removal to the library's observer.
        let observer = Arc::new(CountingObserver::default());
        engine.set_removal_observer(Some(observer.clone() as Arc<dyn LibraryRemovalObserver>));
        let index = tokio::sync::RwLock::new(engine);
        let passages = index
            .search_paper(&a.to_string_lossy(), "dataset method", 4)
            .await
            .unwrap();
        assert!(!passages.is_empty());
        assert!(
            passages
                .iter()
                .all(|p| p.text.contains("Alpha") || p.text.contains("alpha")),
            "{passages:?}"
        );
        // A passage is the text of its own chunk, never that chunk joined to its neighbours.
        for passage in &passages {
            let own = chunks
                .iter()
                .find(|c| {
                    uuid::Uuid::parse_str(&c.id).map(|u| u.to_string()).ok()
                        == Some(passage.chunk_id.clone())
                })
                .unwrap_or_else(|| panic!("no chunk {}", passage.chunk_id));
            assert_eq!(passage.text, own.text);
        }
        let opened = index
            .first_passage(&a.to_string_lossy())
            .await
            .unwrap()
            .unwrap();
        assert!(opened.text.contains("Alpha"));
        let missing = dir.path().join("never-indexed.md");
        assert!(index
            .first_passage(&missing.to_string_lossy())
            .await
            .unwrap()
            .is_none());
        assert!(index
            .search_paper(&missing.to_string_lossy(), "dataset", 4)
            .await
            .unwrap()
            .is_empty());
        // Every spelling of the path finds the paper, for its first chunk and for the
        // search alike: the two read one key.
        let mut spellings = vec![
            format!("{}/./sub/../alpha.md", dir.path().display()),
            format!("  {}  ", a.display()),
        ];
        if cfg!(windows) {
            spellings.push(a.display().to_string().to_uppercase());
        }
        for spelling in &spellings {
            let first = index.first_passage(spelling).await.unwrap();
            assert!(
                first.is_some_and(|p| p.text.contains("Alpha")),
                "first chunk of {spelling:?}"
            );
            let found = index
                .search_paper(spelling, "dataset method", 4)
                .await
                .unwrap();
            assert!(!found.is_empty(), "search of {spelling:?}");
        }
        assert_eq!(
            observer.calls.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "searching and opening papers triggered a removal"
        );
        assert!(
            !pending_file(dir.path()).exists(),
            "no removal was written down"
        );
    }

    fn pending_file(dir: &Path) -> std::path::PathBuf {
        dir.join("data").join(PENDING_FORGETS_FILE)
    }

    #[tokio::test]
    async fn a_reset_works_on_an_index_that_cannot_be_listed_and_forgets_everything() {
        let dir = tempfile::tempdir().unwrap();
        let (mut engine, tables, _) = engine_with_tables(dir.path(), ["s1", "s2", ""]).await;
        engine
            .fail_source_listing
            .store(true, std::sync::atomic::Ordering::SeqCst);
        engine
            .clear_all_data()
            .await
            .expect("the reset still clears");
        assert!(engine.document_sources().await.unwrap().is_empty());
        assert!(!tables.keeps(0) && !tables.keeps(1) && !tables.keeps(2));
        assert!(
            tables.store.table(&tables.table_id).unwrap().is_some()
                && tables.store.columns(&tables.table_id).unwrap().len() == 1,
            "tables and columns stay"
        );
        assert!(!pending_file(dir.path()).exists());
    }

    #[tokio::test]
    async fn a_reset_the_tables_did_not_take_is_recorded_and_settled() {
        let dir = tempfile::tempdir().unwrap();
        let (mut engine, tables, _) = engine_with_tables(dir.path(), ["s1", "s2", ""]).await;
        let flaky = Arc::new(FlakyObserver {
            inner: tables.store.clone(),
            failing: std::sync::atomic::AtomicBool::new(true),
        });
        engine.set_removal_observer(Some(flaky.clone()));
        engine
            .fail_source_listing
            .store(true, std::sync::atomic::Ordering::SeqCst);
        engine.clear_all_data().await.unwrap();
        assert!(tables.keeps(0) && tables.keeps(1) && tables.keeps(2));
        assert!(pending_file(dir.path()).exists());
        flaky
            .failing
            .store(false, std::sync::atomic::Ordering::SeqCst);
        engine.settle_forgotten().await;
        assert!(!tables.keeps(0) && !tables.keeps(1) && !tables.keeps(2));
        assert!(!pending_file(dir.path()).exists());
    }

    #[tokio::test]
    async fn a_removal_that_fails_after_the_index_lost_the_file_still_forgets_it() {
        let dir = tempfile::tempdir().unwrap();
        let (mut engine, tables, [a, ..]) =
            engine_with_tables(dir.path(), ["s1", "s1", "s1"]).await;
        engine
            .fail_text_removal
            .store(true, std::sync::atomic::Ordering::SeqCst);
        assert!(engine.delete_by_source(&a.to_string_lossy()).await.is_err());
        assert!(
            !tables.keeps(0),
            "gone from the index, so gone from the tables"
        );
        assert!(tables.keeps(1) && tables.keeps(2));
    }

    #[tokio::test]
    async fn a_corrupt_pending_record_is_kept_aside_not_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let (mut engine, tables, [a, ..]) =
            engine_with_tables(dir.path(), ["s1", "s1", "s1"]).await;
        std::fs::write(pending_file(dir.path()), b"[\"half").unwrap();
        engine.delete_by_source(&a.to_string_lossy()).await.unwrap();
        assert!(!tables.keeps(0));
        let aside: Vec<_> = std::fs::read_dir(dir.path().join("data"))
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with("pending_forgets.corrupt-")
            })
            .collect();
        assert_eq!(aside.len(), 1);
        assert_eq!(std::fs::read(aside[0].path()).unwrap(), b"[\"half");
        assert!(!pending_file(dir.path()).exists());
    }

    #[tokio::test]
    async fn a_calendar_item_is_not_reported_and_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let mut engine = test_engine(dir.path()).await;
        let observer = Arc::new(CountingObserver::default());
        engine.set_removal_observer(Some(observer.clone()));
        engine.delete_by_source("calendar://task/7").await.unwrap();
        engine.delete_by_source("note://n1").await.unwrap();
        assert_eq!(observer.calls.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert!(!pending_file(dir.path()).exists());
    }

    #[tokio::test]
    async fn a_file_with_chunks_in_two_spaces_survives_the_removal_of_one() {
        let dir = tempfile::tempdir().unwrap();
        let (mut engine, tables, [a, ..]) =
            engine_with_tables(dir.path(), ["s1", "s1", "s1"]).await;
        let source = normalize_source_path(&a);
        let copies: Vec<crate::types::ChunkRecord> = engine
            .store
            .list_chunks(Some(&source_predicate(&source)), 100)
            .await
            .unwrap()
            .into_iter()
            .map(|chunk| crate::types::ChunkRecord {
                id: format!("{}-copy", chunk.id),
                doc_id: "copy-doc".to_string(),
                chunk_index: chunk.chunk_index,
                text: chunk.text,
                title: chunk.title,
                source: chunk.source,
                heading: chunk.heading,
                vector: vec![0.0; engine.config.embedding.dimension],
                space_id: "s2".to_string(),
                metadata_json: chunk.metadata_json,
                citation_json: chunk.citation_json,
                created_at: 0,
            })
            .collect();
        assert!(!copies.is_empty());
        engine.store.upsert_chunks(copies).await.unwrap();
        engine.delete_by_space_id("s1").await.unwrap();
        assert!(tables.keeps(0), "still in the library through space s2");
        assert!(!tables.keeps(1) && !tables.keeps(2));
    }

    #[tokio::test]
    async fn a_removal_the_tables_did_not_take_is_written_down_and_retried() {
        let dir = tempfile::tempdir().unwrap();
        let (mut engine, tables, [a, ..]) =
            engine_with_tables(dir.path(), ["s1", "s1", "s1"]).await;
        let flaky = Arc::new(FlakyObserver {
            inner: tables.store.clone(),
            failing: std::sync::atomic::AtomicBool::new(true),
        });
        engine.set_removal_observer(Some(flaky.clone()));
        engine
            .delete_by_source(&a.to_string_lossy())
            .await
            .expect("the index removal itself succeeded");
        assert!(tables.keeps(0), "not forgotten while the observer fails");
        assert_eq!(engine.settle_forgotten().await, 0);
        assert!(tables.keeps(0));

        assert!(
            dir.path().join("data").join(PENDING_FORGETS_FILE).exists(),
            "written down, for a run after a quit"
        );
        // The observer recovers; the next start (or removal) reports the file again.
        flaky
            .failing
            .store(false, std::sync::atomic::Ordering::SeqCst);
        // A new run: a new engine over the same data directory reads the record.
        drop(engine);
        let mut engine = test_engine(dir.path()).await;
        engine.set_removal_observer(Some(flaky));
        assert_eq!(engine.settle_forgotten().await, 1);
        assert!(!tables.keeps(0));
        assert!(tables.keeps(1) && tables.keeps(2));
        assert!(
            !dir.path().join("data").join(PENDING_FORGETS_FILE).exists(),
            "the record goes once the tables confirmed"
        );
    }

    #[tokio::test]
    async fn a_file_added_back_before_the_retry_is_not_forgotten() {
        let dir = tempfile::tempdir().unwrap();
        let (mut engine, tables, [a, ..]) =
            engine_with_tables(dir.path(), ["s1", "s1", "s1"]).await;
        let flaky = Arc::new(FlakyObserver {
            inner: tables.store.clone(),
            failing: std::sync::atomic::AtomicBool::new(true),
        });
        engine.set_removal_observer(Some(flaky.clone()));
        engine.delete_by_source(&a.to_string_lossy()).await.unwrap();
        engine
            .add_document_from_file(&a, HashMap::new())
            .await
            .unwrap();
        flaky
            .failing
            .store(false, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(engine.settle_forgotten().await, 0);
        assert!(tables.keeps(0), "it is in the library again");
        assert!(!dir.path().join("data").join(PENDING_FORGETS_FILE).exists());
    }

    /// A file with text is never indexed as no chunks: a short note is one
    /// chunk, a CJK note is chunked by unit, and a note the structure chunker
    /// finds no unit in (a heading alone) falls back to windows.
    #[tokio::test]
    async fn short_and_whitespace_free_files_are_indexed_with_their_text() {
        let dir = tempfile::tempdir().unwrap();
        let mut engine = test_engine(dir.path()).await;
        let cases = [
            ("reply.txt", "Yes.\n", "Yes.", false),
            (
                "kaimono.md",
                "# 買い物\n\n牛乳と卵を買う。\n",
                "牛乳と卵を買う。",
                true,
            ),
            ("list.md", "- Milk\n", "Milk", true),
            ("heading.md", "# Shopping list\n", "Shopping list", false),
        ];
        for (name, content, _, _) in &cases {
            let path = dir.path().join(name);
            std::fs::write(&path, content).unwrap();
            let ids = engine
                .add_document_from_file(&path, HashMap::new())
                .await
                .unwrap();
            assert_eq!(ids.len(), 1, "{name}");
        }
        let chunks = engine.store.list_chunks(None, 100).await.unwrap();
        for (name, _, text, by_unit) in cases {
            let chunk = chunks
                .iter()
                .find(|c| c.source.ends_with(name))
                .unwrap_or_else(|| panic!("no chunk of {name}"));
            assert!(chunk.text.contains(text), "{name}: {}", chunk.text);
            let metadata: HashMap<String, String> =
                serde_json::from_str(&chunk.metadata_json).unwrap();
            assert_eq!(
                metadata.get("chunker").map(String::as_str),
                by_unit.then_some(STRUCTURE_CHUNKER_VERSION),
                "{name}"
            );
        }
    }

    const LEASE: &str =
        "Lessor: Saffron Estates Pvt. Ltd. Lessee: Tidewater Logistics Pvt. Ltd.\n\n\
                         # Rent\n\n\
                         Monthly rent is INR 4,85,000, payable by the 5th day of each month.\n";

    /// Removing a Library source deletes what it owns and, under its folder,
    /// only what no source owns: never a neighbour whose path starts the same
    /// ("Papers 2024" for "Papers"), a source listed inside it, or a file
    /// added in a chat.
    #[tokio::test]
    async fn removing_a_source_deletes_only_what_it_owns() {
        let dir = tempfile::tempdir().unwrap();
        let mut engine = test_engine(dir.path()).await;
        let papers = dir.path().join("Papers");
        let later = dir.path().join("Papers 2024");
        std::fs::create_dir_all(papers.join("nested")).unwrap();
        std::fs::create_dir_all(&later).unwrap();
        let owned = |id: &str| HashMap::from([("space_id".to_string(), id.to_string())]);
        let chat = HashMap::from([(
            "uploaded_at".to_string(),
            "2026-10-01T09:00:00Z".to_string(),
        )]);
        // Added in a chat by an older version, which gave it the id of the
        // Library source selected then.
        let tagged_chat = HashMap::from([
            (
                "uploaded_at".to_string(),
                "2026-10-01T09:00:00Z".to_string(),
            ),
            ("space_id".to_string(), "papers".to_string()),
        ]);
        let uploads = dir.path().join("uploads");
        std::fs::create_dir_all(&uploads).unwrap();
        let files = [
            (papers.join("own.md"), "zebra", owned("papers")),
            (later.join("later.md"), "giraffe", owned("later")),
            (
                papers.join("nested").join("nested.md"),
                "pelican",
                owned("nested"),
            ),
            (papers.join("chat.md"), "walrus", chat),
            (papers.join("legacy.md"), "otter", HashMap::new()),
            (later.join("legacy.md"), "lynx", HashMap::new()),
            (uploads.join("tagged.md"), "heron", tagged_chat),
        ];
        for (path, word, metadata) in &files {
            let text = format!(
                "# Notes\n\nThe {word} was seen near the river at dawn. The {word} \
                 returned the next morning, and the field notes describe the {word} at length.\n"
            );
            std::fs::write(path, text).unwrap();
            engine
                .add_document_from_file(path, metadata.clone())
                .await
                .unwrap();
        }
        let names = |rows: Vec<crate::storage::DocumentSourceRow>| {
            let mut names: Vec<String> = rows
                .into_iter()
                .map(|row| {
                    let parent = Path::new(&row.source)
                        .parent()
                        .and_then(|p| p.file_name())
                        .map(|n| n.to_string_lossy().to_lowercase())
                        .unwrap_or_default();
                    let name = Path::new(&row.source)
                        .file_name()
                        .map(|n| n.to_string_lossy().to_lowercase())
                        .unwrap_or_default();
                    format!("{parent}/{name}")
                })
                .collect();
            names.sort();
            names
        };
        assert_eq!(names(engine.document_sources().await.unwrap()).len(), 7);

        let papers_path = papers.display().to_string();
        let deleted = engine
            .delete_library_source("papers", Some(papers_path.as_str()), &[])
            .await
            .unwrap();
        assert!(deleted >= 2, "its own file and the legacy file under it");
        assert_eq!(
            names(engine.document_sources().await.unwrap()),
            [
                "nested/nested.md",
                "papers 2024/later.md",
                "papers 2024/legacy.md",
                "papers/chat.md",
                "uploads/tagged.md",
            ]
        );
        // The upload the older version tagged with the folder is the chats' now.
        let tagged = normalize_source_path(&uploads.join("tagged.md"));
        assert!(engine
            .document_sources()
            .await
            .unwrap()
            .iter()
            .any(|row| row.source == tagged && row.space_id == CHAT_UPLOADS_MAIN));
        // The keyword index keeps exactly the same files.
        for (word, kept) in [
            ("zebra", false),
            ("otter", false),
            ("giraffe", true),
            ("pelican", true),
            ("walrus", true),
            ("lynx", true),
            ("heron", true),
        ] {
            let hits = engine.text_search.search(word, 5).unwrap();
            assert_eq!(!hits.is_empty(), kept, "{word}");
        }
        // A source is removed by its id: none, none removed.
        let later_path = later.display().to_string();
        assert!(engine
            .delete_library_source(" ", Some(later_path.as_str()), &[])
            .await
            .is_err());
    }

    #[test]
    fn chat_uploads_are_owned_by_where_they_were_added() {
        assert_eq!(
            chat_uploads_source(None).as_deref(),
            Some(CHAT_UPLOADS_MAIN)
        );
        assert_eq!(
            chat_uploads_source(Some("ws-1a2b")).as_deref(),
            Some("chat-uploads:ws-1a2b")
        );
        for bad in ["", "main", "ws'1", "ws\"1", "ws/1", "ws 1"] {
            assert_eq!(chat_uploads_source(Some(bad)), None, "{bad:?}");
        }
        assert!(is_chat_uploads(CHAT_UPLOADS_MAIN));
        assert!(is_chat_uploads("chat-uploads:ws-1a2b"));
        assert!(is_chat_uploads("chat-uploads"));
        assert!(!is_chat_uploads("folder-chat-uploads"));
    }

    /// Uploads not owned where they were added go to the main Ask: filed
    /// under a folder or under no source by older versions, under the single
    /// owner of an earlier build, or under a workspace that was deleted. A
    /// live workspace's uploads stay, and so do folder files.
    #[tokio::test]
    async fn stray_chat_uploads_are_handed_to_the_main_ask() {
        let dir = tempfile::tempdir().unwrap();
        let mut engine = test_engine(dir.path()).await;
        let uploaded = (
            "uploaded_at".to_string(),
            "2026-10-01T09:00:00Z".to_string(),
        );
        for (name, owner, upload) in [
            ("folder-tagged.md", "folder-papers", true),
            ("untagged.md", "", true),
            ("legacy.md", LEGACY_CHAT_UPLOADS, true),
            ("deleted.md", "chat-uploads:ws-gone", true),
            ("live.md", "chat-uploads:ws-live", true),
            ("main.md", CHAT_UPLOADS_MAIN, true),
            ("paper.md", "folder-papers", false),
        ] {
            let path = dir.path().join(name);
            std::fs::write(
                &path,
                format!("# {name}\n\nThe {name} notes describe the river, the bridge and the mill at dawn.\n"),
            )
            .unwrap();
            let mut metadata = HashMap::from([("space_id".to_string(), owner.to_string())]);
            if upload {
                metadata.insert(uploaded.0.clone(), uploaded.1.clone());
            }
            engine
                .add_document_from_file(&path, metadata)
                .await
                .unwrap();
        }
        let owners = |rows: Vec<crate::storage::DocumentSourceRow>| {
            let mut owners: Vec<(String, String)> = rows
                .into_iter()
                .map(|row| {
                    let name = Path::new(&row.source)
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    (name, row.space_id)
                })
                .collect();
            owners.sort();
            owners
        };
        let live = std::collections::HashSet::from(["ws-live".to_string()]);
        assert!(engine.hand_over_chat_uploads(Some(&live)).await.unwrap() >= 4);
        let main = CHAT_UPLOADS_MAIN.to_string();
        assert_eq!(
            owners(engine.document_sources().await.unwrap()),
            [
                ("deleted.md".to_string(), main.clone()),
                ("folder-tagged.md".to_string(), main.clone()),
                ("legacy.md".to_string(), main.clone()),
                ("live.md".to_string(), "chat-uploads:ws-live".to_string()),
                ("main.md".to_string(), main.clone()),
                ("paper.md".to_string(), "folder-papers".to_string()),
                ("untagged.md".to_string(), main.clone()),
            ]
        );
        // Nothing left to hand over; with the workspaces unknown, no
        // workspace's uploads are touched.
        assert_eq!(engine.hand_over_chat_uploads(Some(&live)).await.unwrap(), 0);
        assert_eq!(engine.hand_over_chat_uploads(None).await.unwrap(), 0);
    }

    /// Unowned chunks under another listed source's folder are that source's
    /// business: removing a folder that contains it leaves them.
    #[tokio::test]
    async fn unowned_files_under_another_listed_folder_stay() {
        let dir = tempfile::tempdir().unwrap();
        let mut engine = test_engine(dir.path()).await;
        let research = dir.path().join("Research");
        std::fs::create_dir_all(research.join("Papers")).unwrap();
        for (path, word) in [
            (research.join("notes.md"), "otter"),
            (research.join("Papers").join("paper.md"), "pelican"),
        ] {
            std::fs::write(
                &path,
                format!("# Notes\n\nThe {word} was seen near the river at dawn. The {word} returned the next morning, and the notes describe the {word}.\n"),
            )
            .unwrap();
            engine
                .add_document_from_file(&path, HashMap::new())
                .await
                .unwrap();
        }
        let papers = research.join("Papers").display().to_string();
        let research_path = research.display().to_string();
        engine
            .delete_library_source("research", Some(research_path.as_str()), &[papers])
            .await
            .unwrap();
        let left: Vec<String> = engine
            .document_sources()
            .await
            .unwrap()
            .into_iter()
            .map(|row| row.source)
            .collect();
        assert_eq!(left.len(), 1, "{left:?}");
        assert!(left[0].ends_with("paper.md"), "{left:?}");
        assert!(!engine.text_search.search("pelican", 5).unwrap().is_empty());
        assert!(engine.text_search.search("otter", 5).unwrap().is_empty());
    }

    #[test]
    fn unowned_files_match_a_folder_only_across_a_separator() {
        let papers = source_spellings(Path::new("/research/papers/"));
        assert!(
            papers.contains(&"/research/papers".to_string()),
            "{papers:?}"
        );
        assert!(lies_under("/research/papers", &papers), "the folder itself");
        assert!(lies_under("/research/papers/a.pdf", &papers));
        assert!(lies_under("/research/papers/deep/b.pdf", &papers));
        assert!(!lies_under("/research/papers 2024/a.pdf", &papers));
        assert!(!lies_under("/research/papersx.pdf", &papers));
        // Backslash spellings of older indexers, across their separator.
        let legacy = vec![r"C:\Research\Papers".to_string()];
        assert!(lies_under(r"C:\Research\Papers\a.pdf", &legacy));
        assert!(!lies_under(r"C:\Research\Papers 2024\a.pdf", &legacy));
        // No character is a wildcard.
        let odd = vec!["/data/50%_o'brien".to_string()];
        assert!(lies_under("/data/50%_o'brien/a.pdf", &odd));
        assert!(!lies_under("/data/50xyo'brien/a.pdf", &odd));
        assert!(added_in_chat(
            r#"{"uploaded_at":"2026-10-01T09:00:00Z","space_id":""}"#
        ));
        assert!(!added_in_chat(r#"{"title":"uploaded_at"}"#));
        assert!(!added_in_chat("not json"));
    }

    /// Every chunk records the format and the context it was indexed with;
    /// the context holds the document's opening, the stored text does not.
    #[tokio::test]
    async fn chunks_record_their_index_format_and_context() {
        let dir = tempfile::tempdir().unwrap();
        let mut engine = test_engine(dir.path()).await;
        let lease = dir.path().join("lease.md");
        std::fs::write(&lease, LEASE).unwrap();
        engine
            .add_document_from_file(&lease, HashMap::new())
            .await
            .unwrap();
        let chunks = engine.store.list_chunks(None, 100).await.unwrap();
        let rent = chunks
            .iter()
            .find(|c| c.text.contains("4,85,000"))
            .expect("the rent chunk");
        assert!(!rent.text.contains("Saffron"), "stored text is the passage");
        let metadata: HashMap<String, String> = serde_json::from_str(&rent.metadata_json).unwrap();
        assert_eq!(
            metadata.get(INDEX_FORMAT_KEY),
            Some(&INDEX_FORMAT.to_string())
        );
        // The opening is the start of the first chunk (here all of it).
        assert_eq!(
            metadata.get(CHUNK_CONTEXT_KEY).map(String::as_str),
            Some(
                "Document: \"lease\". Opening: Lessor: Saffron Estates Pvt. Ltd. \
                 Lessee: Tidewater Logistics Pvt. Ltd. Section: Rent. "
            )
        );
        // The first chunk carries the names too.
        let first = chunks.iter().find(|c| c.text.contains("Saffron")).unwrap();
        let metadata: HashMap<String, String> = serde_json::from_str(&first.metadata_json).unwrap();
        assert!(metadata[CHUNK_CONTEXT_KEY].starts_with("Document: \"lease\". Opening: Lessor:"));
        assert_eq!(
            metadata.get(CHUNKER_VERSION_KEY),
            Some(&CHUNKER_VERSION.to_string())
        );
        assert!(engine.stale_sources().await.unwrap().is_empty());
    }

    /// Documents indexed by an earlier version are listed as stale until they
    /// are indexed again; indexing one again replaces its chunks.
    #[tokio::test]
    async fn documents_of_an_older_index_format_are_stale_until_indexed_again() {
        let dir = tempfile::tempdir().unwrap();
        let mut engine = test_engine(dir.path()).await;
        let old = dir.path().join("lease.md");
        let new = dir.path().join("notes.md");
        std::fs::write(&old, LEASE).unwrap();
        std::fs::write(&new, "# Notes\n\nThe roof is repaired every spring.\n").unwrap();
        let space = HashMap::from([("space_id".to_string(), "s1".to_string())]);
        let prepared = engine
            .file_preparer()
            .unwrap()
            .prepare(&old, space.clone())
            .unwrap();
        let old_chunks = engine.commit_file_as_format_one(prepared).await.unwrap();
        engine
            .add_document_from_file(&new, space.clone())
            .await
            .unwrap();

        let stale = engine.stale_sources().await.unwrap();
        assert_eq!(stale.len(), 1);
        assert_eq!(stale[0].source, normalize_source_path(&old));
        assert_eq!(stale[0].space_id, "s1");
        assert_eq!(stale[0].chunks, old_chunks.len());

        engine.add_document_from_file(&old, space).await.unwrap();
        assert!(engine.stale_sources().await.unwrap().is_empty());
        let rows = engine.document_sources().await.unwrap();
        let lease = rows
            .iter()
            .find(|r| r.source == normalize_source_path(&old))
            .unwrap();
        assert_eq!(lease.chunks, old_chunks.len(), "replaced, not added");
    }

    /// Upgraded in place, a document's chunks get the contexts indexing it
    /// afresh gives them, keeping their ids and text.
    #[tokio::test]
    async fn an_upgrade_in_place_gives_the_contexts_of_a_fresh_index() {
        let dir = tempfile::tempdir().unwrap();
        let mut engine = test_engine(dir.path()).await;
        let lease = dir.path().join("lease.md");
        std::fs::write(&lease, LEASE).unwrap();
        let source = normalize_source_path(&lease);
        let contexts = |chunks: &[crate::storage::SearchHit]| -> Vec<(String, String)> {
            let mut out: Vec<(String, String)> = chunks
                .iter()
                .map(|c| {
                    let metadata: HashMap<String, String> =
                        serde_json::from_str(&c.metadata_json).unwrap();
                    (
                        c.text.clone(),
                        metadata.get(CHUNK_CONTEXT_KEY).cloned().unwrap_or_default(),
                    )
                })
                .collect();
            out.sort();
            out
        };
        engine
            .add_document_from_file(&lease, HashMap::new())
            .await
            .unwrap();
        let fresh = contexts(&engine.store.list_chunks(None, 100).await.unwrap());

        let prepared = engine
            .file_preparer()
            .unwrap()
            .prepare(&lease, HashMap::new())
            .unwrap();
        engine.commit_file_as_format_one(prepared).await.unwrap();
        let old = engine.store.list_chunks(None, 100).await.unwrap();
        assert!(contexts(&old).iter().all(|(_, context)| context.is_empty()));
        assert_eq!(engine.stale_sources().await.unwrap().len(), 1);

        assert!(engine.upgrade_in_place(&source).await.unwrap());
        let upgraded = engine.store.list_chunks(None, 100).await.unwrap();
        assert_eq!(contexts(&upgraded), fresh);
        let mut old_ids: Vec<_> = old.iter().map(|c| c.id.clone()).collect();
        let mut new_ids: Vec<_> = upgraded.iter().map(|c| c.id.clone()).collect();
        old_ids.sort();
        new_ids.sort();
        assert_eq!(old_ids, new_ids);
        assert!(engine.stale_sources().await.unwrap().is_empty());
        assert!(!engine.upgrade_in_place("no such source").await.unwrap());
    }

    /// A batch whose write fails is committed file by file, so one file the
    /// store rejects fails alone; a write LanceDB took and the keyword index
    /// did not is undone, leaving neither half-stored chunks nor copies.
    #[tokio::test]
    async fn a_failed_batch_write_fails_only_the_file_that_cannot_be_stored() {
        let dir = tempfile::tempdir().unwrap();
        let mut engine = test_engine(dir.path()).await;
        let paths: Vec<std::path::PathBuf> = ["lease.md", "parking.md", "boiler.md"]
            .iter()
            .map(|name| dir.path().join(name))
            .collect();
        std::fs::write(&paths[0], LEASE).unwrap();
        std::fs::write(
            &paths[1],
            "# Parking\n\nVisitors park on the street. Residents park in the garage below the courtyard.\n",
        )
        .unwrap();
        std::fs::write(
            &paths[2],
            "# Boiler\n\nThe boiler is serviced every October and is eleven years old.\n",
        )
        .unwrap();
        let stored_ids =
            |chunks: Vec<crate::storage::SearchHit>| -> std::collections::BTreeSet<String> {
                chunks.into_iter().map(|c| c.id).collect()
            };
        let prepare_all = |engine: &RAGEngine| -> Vec<PreparedFile> {
            let preparer = engine.file_preparer().unwrap();
            paths
                .iter()
                .map(|p| preparer.prepare(p, HashMap::new()).unwrap())
                .collect()
        };
        let first: Vec<Vec<Uuid>> = engine
            .commit_files(prepare_all(&engine))
            .await
            .into_iter()
            .map(|r| r.unwrap())
            .collect();

        // The keyword index fails once, for the whole batch: LanceDB's write
        // is undone, each file is committed again on its own, and nothing is
        // stored twice.
        engine
            .fail_next_keyword_index
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let second: Vec<Vec<Uuid>> = engine
            .commit_files(prepare_all(&engine))
            .await
            .into_iter()
            .map(|r| r.unwrap())
            .collect();
        let expected: std::collections::BTreeSet<String> =
            second.iter().flatten().map(Uuid::to_string).collect();
        assert_eq!(
            stored_ids(engine.store.list_chunks(None, 100).await.unwrap()),
            expected
        );
        assert_eq!(engine.text_search.count().unwrap(), expected.len());

        // The batch fails, then the first file's own write fails in the
        // keyword index: that file fails alone and keeps its chunks.
        engine
            .fail_next_store
            .store(true, std::sync::atomic::Ordering::SeqCst);
        engine
            .fail_next_keyword_index
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let third = engine.commit_files(prepare_all(&engine)).await;
        assert!(third[0].is_err(), "the first file fails");
        assert!(
            third[1].is_ok() && third[2].is_ok(),
            "the others are stored"
        );
        let mut expected: std::collections::BTreeSet<String> =
            second[0].iter().map(Uuid::to_string).collect();
        for ids in third.into_iter().skip(1) {
            expected.extend(ids.unwrap().iter().map(Uuid::to_string));
        }
        assert_eq!(
            stored_ids(engine.store.list_chunks(None, 100).await.unwrap()),
            expected
        );
        assert_eq!(engine.text_search.count().unwrap(), expected.len());
        assert!(engine.replaced_chunks().unwrap().is_empty());
        assert!(!first.is_empty());
    }

    /// Files committed together are each stored with their own chunks, a
    /// second commit replaces them (no copies), a failed batch write is
    /// committed file by file, and a failed removal is written down for
    /// every file and settled by the next commit.
    #[tokio::test]
    async fn files_committed_together_replace_their_chunks_as_one_file_does() {
        let dir = tempfile::tempdir().unwrap();
        let mut engine = test_engine(dir.path()).await;
        let paths: Vec<std::path::PathBuf> = ["lease.md", "parking.md", "boiler.md"]
            .iter()
            .map(|name| dir.path().join(name))
            .collect();
        std::fs::write(&paths[0], LEASE).unwrap();
        std::fs::write(
            &paths[1],
            "# Parking\n\nVisitors park on the street. Residents park in the garage below the courtyard.\n",
        )
        .unwrap();
        std::fs::write(
            &paths[2],
            "# Boiler\n\nThe boiler is serviced every October and is eleven years old.\n",
        )
        .unwrap();
        let stored_ids =
            |chunks: Vec<crate::storage::SearchHit>| -> std::collections::BTreeSet<String> {
                chunks.into_iter().map(|c| c.id).collect()
            };
        let prepare_all = |engine: &RAGEngine| -> Vec<PreparedFile> {
            let preparer = engine.file_preparer().unwrap();
            paths
                .iter()
                .map(|p| preparer.prepare(p, HashMap::new()).unwrap())
                .collect()
        };
        let ids_of = |results: Vec<Result<Vec<Uuid>>>| -> std::collections::BTreeSet<String> {
            results
                .into_iter()
                .flat_map(|r| r.unwrap())
                .map(|id| id.to_string())
                .collect()
        };

        let first = ids_of(engine.commit_files(prepare_all(&engine)).await);
        assert_eq!(
            stored_ids(engine.store.list_chunks(None, 100).await.unwrap()),
            first
        );
        assert_eq!(engine.document_sources().await.unwrap().len(), 3);

        // The write of the batch fails: each file is committed on its own
        // instead, and every one is stored, replacing its chunks.
        engine
            .fail_next_store
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let first = ids_of(engine.commit_files(prepare_all(&engine)).await);
        assert_eq!(
            stored_ids(engine.store.list_chunks(None, 100).await.unwrap()),
            first
        );
        assert!(engine.replaced_chunks().unwrap().is_empty());

        // Removing the old chunks fails: both copies stay, written down for
        // every file, and the next commit removes the old ones.
        engine
            .fail_replaced_removal
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let second = ids_of(engine.commit_files(prepare_all(&engine)).await);
        assert!(second.is_disjoint(&first));
        assert_eq!(engine.replaced_chunks().unwrap().len(), 3);
        engine
            .fail_replaced_removal
            .store(false, std::sync::atomic::Ordering::SeqCst);
        let third = ids_of(engine.commit_files(prepare_all(&engine)).await);
        assert_eq!(
            stored_ids(engine.store.list_chunks(None, 100).await.unwrap()),
            third
        );
        assert!(engine.replaced_chunks().unwrap().is_empty());
        assert_eq!(engine.text_search.count().unwrap(), third.len());
        assert_eq!(engine.document_sources().await.unwrap().len(), 3);
    }

    /// A commit stores the new chunks before it removes the old ones. A
    /// failure while storing leaves the old chunks; a failure while removing
    /// them leaves both copies, written down, until the next commit or start
    /// removes the old ones.
    #[tokio::test]
    async fn a_replacement_never_leaves_a_file_without_chunks() {
        let dir = tempfile::tempdir().unwrap();
        let mut engine = test_engine(dir.path()).await;
        let lease = dir.path().join("lease.md");
        std::fs::write(&lease, LEASE).unwrap();
        let stored =
            |chunks: Vec<crate::storage::SearchHit>| -> std::collections::BTreeSet<String> {
                chunks.into_iter().map(|c| c.id).collect()
            };
        let as_set = |ids: &[Uuid]| -> std::collections::BTreeSet<String> {
            ids.iter().map(Uuid::to_string).collect()
        };
        let first = as_set(
            &engine
                .add_document_from_file(&lease, HashMap::new())
                .await
                .unwrap(),
        );
        assert!(!first.is_empty());

        // Storing fails: the old chunks are as they were.
        engine
            .fail_next_store
            .store(true, std::sync::atomic::Ordering::SeqCst);
        assert!(engine
            .add_document_from_file(&lease, HashMap::new())
            .await
            .is_err());
        assert_eq!(
            stored(engine.store.list_chunks(None, 100).await.unwrap()),
            first
        );

        // Removing the old chunks fails after the new ones are stored: both
        // copies stay, and the old ones are written down.
        engine
            .fail_replaced_removal
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let second = as_set(
            &engine
                .add_document_from_file(&lease, HashMap::new())
                .await
                .unwrap(),
        );
        assert!(second.is_disjoint(&first));
        let both: std::collections::BTreeSet<String> = first.union(&second).cloned().collect();
        assert_eq!(
            stored(engine.store.list_chunks(None, 100).await.unwrap()),
            both
        );
        assert_eq!(engine.text_search.count().unwrap(), both.len());
        let pending = engine.replaced_chunks().unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].source, normalize_source_path(&lease));
        assert_eq!(
            pending[0]
                .previous_ids
                .iter()
                .cloned()
                .collect::<std::collections::BTreeSet<_>>(),
            first
        );

        // The next start (or commit) removes them.
        engine
            .fail_replaced_removal
            .store(false, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(engine.settle_replaced().await.unwrap(), first.len());
        assert_eq!(
            stored(engine.store.list_chunks(None, 100).await.unwrap()),
            second
        );
        assert_eq!(engine.text_search.count().unwrap(), second.len());
        assert!(!engine.replaced_chunks_path().exists());
        assert_eq!(engine.settle_replaced().await.unwrap(), 0);

        // A quit after the intent was written but before anything was
        // stored: the file still has only its previous chunks, which stay.
        assert!(engine.begin_replacement(
            &normalize_source_path(&lease),
            &second.iter().cloned().collect::<Vec<_>>()
        ));
        assert_eq!(engine.settle_replaced().await.unwrap(), 0);
        assert_eq!(
            stored(engine.store.list_chunks(None, 100).await.unwrap()),
            second
        );
        assert!(!engine.replaced_chunks_path().exists());

        // A quit after the new chunks were stored, before the record of the
        // removal: the intent written first removes the previous ones.
        let prepared = engine
            .file_preparer()
            .unwrap()
            .prepare(&lease, HashMap::new())
            .unwrap();
        let source = normalize_source_path(&lease);
        let before: Vec<String> = second.iter().cloned().collect();
        assert!(engine.begin_replacement(&source, &before));
        let third = as_set(&engine.store_prepared(prepared.document).await.unwrap());
        let both: std::collections::BTreeSet<String> = second.union(&third).cloned().collect();
        assert_eq!(
            stored(engine.store.list_chunks(None, 100).await.unwrap()),
            both
        );
        assert_eq!(engine.settle_replaced().await.unwrap(), second.len());
        assert_eq!(
            stored(engine.store.list_chunks(None, 100).await.unwrap()),
            third
        );
    }

    /// The chunks of version 1 are marked from the start of their metadata:
    /// a value holding `{"` (or ending in `{`) is left as it is.
    #[tokio::test]
    async fn marking_kept_chunks_leaves_values_as_they_are() {
        let dir = tempfile::tempdir().unwrap();
        let mut engine = test_engine(dir.path()).await;
        let lease = dir.path().join("lease.md");
        std::fs::write(&lease, LEASE).unwrap();
        let source = normalize_source_path(&lease);
        let odd = "a brace at the end {";
        let quoted = "{\"key\": \"value\"}";
        let metadata = HashMap::from([
            ("note".to_string(), odd.to_string()),
            ("raw".to_string(), quoted.to_string()),
        ]);
        let prepared = engine
            .file_preparer()
            .unwrap()
            .prepare(&lease, metadata)
            .unwrap();
        engine
            .commit_file_as_chunker_one(prepared, str::to_string)
            .await
            .unwrap();
        let marked = engine.keep_chunks_of_older_chunker(&source).await.unwrap();
        let chunks = engine.store.list_chunks(None, 100).await.unwrap();
        assert_eq!(marked as usize, chunks.len());
        for chunk in &chunks {
            let metadata: HashMap<String, String> =
                serde_json::from_str(&chunk.metadata_json).expect("still JSON");
            assert_eq!(metadata.get("note").map(String::as_str), Some(odd));
            assert_eq!(metadata.get("raw").map(String::as_str), Some(quoted));
            assert_eq!(
                metadata.get(CHUNKS_KEPT_FROM_KEY).map(String::as_str),
                Some("1")
            );
            assert_eq!(
                metadata.get(CHUNKER_VERSION_KEY),
                Some(&CHUNKER_VERSION.to_string())
            );
        }
    }

    /// Chunks record the chunker version they were made with. Chunks of an
    /// older version are listed for re-chunking and are never upgraded in
    /// place (their text is what changed), unless kept on purpose: then only
    /// their contexts change, and their text and version stay.
    #[tokio::test]
    async fn chunks_of_an_older_chunker_are_rechunked_never_upgraded_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let mut engine = test_engine(dir.path()).await;
        let lease = dir.path().join("lease.md");
        std::fs::write(&lease, LEASE).unwrap();
        let source = normalize_source_path(&lease);
        engine
            .add_document_from_file(&lease, HashMap::new())
            .await
            .unwrap();
        let chunks = engine.store.list_chunks(None, 100).await.unwrap();
        assert!(!chunks.is_empty());
        for chunk in &chunks {
            let metadata: HashMap<String, String> =
                serde_json::from_str(&chunk.metadata_json).unwrap();
            assert_eq!(
                metadata.get(CHUNKER_VERSION_KEY),
                Some(&CHUNKER_VERSION.to_string())
            );
        }
        assert!(engine.rechunk_sources().await.unwrap().is_empty());
        assert!(engine.outdated_sources().await.unwrap().is_empty());

        let prepared = engine
            .file_preparer()
            .unwrap()
            .prepare(&lease, HashMap::new())
            .unwrap();
        engine
            .commit_file_as_chunker_one(prepared, |text| format!("{text} (as chunked before)"))
            .await
            .unwrap();
        let rechunk = engine.rechunk_sources().await.unwrap();
        assert_eq!(rechunk.len(), 1);
        assert_eq!(rechunk[0].source, source);
        assert!(
            engine.stale_sources().await.unwrap().is_empty(),
            "the format is current"
        );
        assert_eq!(engine.outdated_sources().await.unwrap().len(), 1);
        assert!(
            !engine.upgrade_in_place(&source).await.unwrap(),
            "never upgraded in place"
        );

        // Kept on purpose: the text and the version stay, the contexts move on.
        let before = engine.store.list_chunks(None, 100).await.unwrap();
        assert!(engine.upgrade_format_keeping_chunks(&source).await.unwrap());
        let kept = engine.store.list_chunks(None, 100).await.unwrap();
        let texts = |chunks: &[crate::storage::SearchHit]| -> Vec<String> {
            let mut texts: Vec<String> = chunks.iter().map(|c| c.text.clone()).collect();
            texts.sort();
            texts
        };
        assert_eq!(texts(&kept), texts(&before));
        assert!(kept.iter().all(|c| c.text.ends_with("(as chunked before)")));
        assert_eq!(engine.rechunk_sources().await.unwrap().len(), 1);

        // Recorded as kept: no longer listed, so the scan over every chunk's
        // metadata latches off; the text, ids and vectors stay.
        let marked = engine.keep_chunks_of_older_chunker(&source).await.unwrap();
        assert_eq!(marked as usize, kept.len());
        assert!(engine.rechunk_sources().await.unwrap().is_empty());
        assert!(engine.rechunk_latched());
        let recorded = engine.store.list_chunks(None, 100).await.unwrap();
        assert_eq!(texts(&recorded), texts(&before));
        for chunk in &recorded {
            let metadata: HashMap<String, String> =
                serde_json::from_str(&chunk.metadata_json).unwrap();
            assert_eq!(
                metadata.get(CHUNKER_VERSION_KEY),
                Some(&CHUNKER_VERSION.to_string())
            );
            assert_eq!(
                metadata.get(CHUNKS_KEPT_FROM_KEY).map(String::as_str),
                Some("1")
            );
            assert_eq!(
                metadata.get(INDEX_FORMAT_KEY),
                Some(&INDEX_FORMAT.to_string()),
                "the rest of the metadata is kept"
            );
        }
        assert_eq!(
            engine.keep_chunks_of_older_chunker(&source).await.unwrap(),
            0,
            "nothing older is left to mark"
        );

        // Indexed again from the file: the text of the chunker now.
        engine
            .add_document_from_file(&lease, HashMap::new())
            .await
            .unwrap();
        assert!(engine.rechunk_sources().await.unwrap().is_empty());
        let fresh = engine.store.list_chunks(None, 100).await.unwrap();
        assert!(fresh
            .iter()
            .all(|c| !c.text.contains("(as chunked before)")));
        assert!(fresh
            .iter()
            .all(|c| !c.metadata_json.contains(CHUNKS_KEPT_FROM_KEY)));
    }

    /// Structure chunks of chunker 2 are the text this build makes of their
    /// file: on the next start they are raised to the current version in
    /// place, with nothing embedded and their text, ids and the rest of their
    /// metadata kept, and their document is not listed for re-chunking. A
    /// document that also has a window chunk of 2 is still listed (it is
    /// chunked again in full); only its structure chunks are raised.
    #[tokio::test]
    async fn structure_chunks_of_chunker_two_are_raised_in_place_without_embedding() {
        let dir = tempfile::tempdir().unwrap();
        let embedder = Arc::new(crate::statements::testing::CountingCodeEmbedder::default());
        let mut engine = RAGEngine::new(test_engine_config(dir.path()))
            .await
            .unwrap();
        engine
            .attach_search_models(SearchModels::from_embedder(embedder.clone()))
            .unwrap();
        let metadata_of = |hit: &crate::storage::SearchHit| -> HashMap<String, String> {
            serde_json::from_str(&hit.metadata_json).unwrap()
        };

        // Three sections: three structure chunks.
        let rules = "# House rules\n\nQuiet hours begin at ten in the evening and end at seven in the morning.\n\n\
                     ## Parking\n\nVisitors park on the street; residents use the garage below the courtyard.\n\n\
                     ## Pets\n\nCats and small dogs are welcome; the building manager keeps a list of them.\n";
        let lease = dir.path().join("rules.md");
        std::fs::write(&lease, rules).unwrap();
        let lease_source = normalize_source_path(&lease);
        let prepared = engine
            .file_preparer()
            .unwrap()
            .prepare(&lease, HashMap::new())
            .unwrap();
        engine
            .commit_file_as_chunker(prepared, 2, str::to_string)
            .await
            .unwrap();
        // The same document with its last chunk made a window chunk.
        let mixed = dir.path().join("mixed.md");
        std::fs::write(&mixed, rules).unwrap();
        let mixed_source = normalize_source_path(&mixed);
        let mut prepared = engine
            .file_preparer()
            .unwrap()
            .prepare(&mixed, HashMap::new())
            .unwrap();
        assert!(prepared.document.records.len() > 1);
        let window = prepared.document.records.last_mut().unwrap();
        let mut metadata: HashMap<String, String> =
            serde_json::from_str(&window.metadata_json).unwrap();
        assert!(metadata.remove("unit_kind").is_some());
        window.metadata_json = serde_json::to_string(&metadata).unwrap();
        let window_id = window.id.clone();
        engine
            .commit_file_as_chunker(prepared, 2, str::to_string)
            .await
            .unwrap();

        let before = engine.store.list_chunks(None, 1000).await.unwrap();
        for chunk in &before {
            let metadata = metadata_of(chunk);
            assert_eq!(metadata[CHUNKER_VERSION_KEY], "2");
            assert_eq!(metadata.contains_key("unit_kind"), chunk.id != window_id);
        }
        let embedded = embedder.embedded();

        let rechunk = engine.rechunk_sources().await.unwrap();
        assert_eq!(
            rechunk
                .iter()
                .map(|row| row.source.as_str())
                .collect::<Vec<_>>(),
            [mixed_source.as_str()],
            "only the document with a window chunk"
        );
        assert_eq!(embedder.embedded(), embedded, "nothing embedded");

        let after = engine.store.list_chunks(None, 1000).await.unwrap();
        assert_eq!(after.len(), before.len());
        let by_id: HashMap<&str, &crate::storage::SearchHit> =
            after.iter().map(|hit| (hit.id.as_str(), hit)).collect();
        for old in &before {
            let new = by_id[old.id.as_str()];
            assert_eq!(new.text, old.text);
            assert_eq!(new.doc_id, old.doc_id);
            let mut was = metadata_of(old);
            let mut now = metadata_of(new);
            let expected = if old.id == window_id {
                "2".to_string()
            } else {
                CHUNKER_VERSION.to_string()
            };
            assert_eq!(now[CHUNKER_VERSION_KEY], expected, "{}", old.id);
            assert!(!now.contains_key(CHUNKS_KEPT_FROM_KEY));
            was.remove(CHUNKER_VERSION_KEY);
            now.remove(CHUNKER_VERSION_KEY);
            assert_eq!(now, was, "the rest of the metadata is kept");
        }

        // Raised once: listing again finds the same and writes nothing.
        assert_eq!(engine.rechunk_sources().await.unwrap().len(), 1);
        assert_eq!(
            engine.store.list_chunks(None, 1000).await.unwrap().len(),
            before.len()
        );
        // The raised document is current: brought to the current format in
        // place, never read again for its chunker.
        assert!(engine.upgrade_in_place(&lease_source).await.unwrap());
        let lease_chunks = before
            .iter()
            .filter(|chunk| chunk.source == lease_source)
            .count();
        assert!(lease_chunks > 1);
        assert_eq!(embedder.embedded(), embedded + lease_chunks);
    }

    /// No context names a file's folders: not for plain text (window chunks),
    /// not for structure chunks.
    #[tokio::test]
    async fn contexts_name_the_file_never_its_folders() {
        let dir = tempfile::tempdir().unwrap();
        let mut engine = test_engine(dir.path()).await;
        let folder = dir.path().join("Private Client Files");
        std::fs::create_dir_all(&folder).unwrap();
        let notes = folder.join("notes.txt");
        std::fs::write(
            &notes,
            "Quiet hours begin at ten in the evening. ".repeat(80),
        )
        .unwrap();
        let lease = folder.join("lease.md");
        std::fs::write(&lease, LEASE).unwrap();
        for file in [&notes, &lease] {
            engine
                .add_document_from_file(file, HashMap::new())
                .await
                .unwrap();
        }
        let chunks = engine.store.list_chunks(None, 100).await.unwrap();
        assert!(chunks.iter().any(|c| c.source.ends_with("notes.txt")));
        for chunk in &chunks {
            let metadata: HashMap<String, String> =
                serde_json::from_str(&chunk.metadata_json).unwrap();
            let context = metadata.get(CHUNK_CONTEXT_KEY).unwrap();
            assert!(!context.contains("Private Client Files"), "{context}");
            assert!(
                !context.contains(&*dir.path().to_string_lossy()),
                "{context}"
            );
        }
        let window = chunks
            .iter()
            .find(|c| c.source.ends_with("notes.txt"))
            .unwrap();
        let metadata: HashMap<String, String> =
            serde_json::from_str(&window.metadata_json).unwrap();
        assert!(metadata[CHUNK_CONTEXT_KEY].contains("Source: notes.txt."));
        assert_eq!(source_label("calendar://task/7"), "calendar://task/7");
        assert_eq!(source_label("C:\\Users\\a\\b.txt"), "b.txt");
        assert_eq!(source_label("/home/a/b.txt"), "b.txt");
    }

    /// The cross-encoder reads a passage with the context it was embedded
    /// with; a chunk of format 1 with its document's title and section.
    #[test]
    fn the_reranker_reads_each_passage_with_its_context() {
        let mut current = result(0.5, "text");
        current.metadata.insert(
            CHUNK_CONTEXT_KEY.to_string(),
            "Document: \"lease\". Opening: Lessor: Saffron Estates. ".to_string(),
        );
        assert_eq!(
            rerank_context(&current),
            "Document: \"lease\". Opening: Lessor: Saffron Estates. "
        );

        let mut older = result(0.5, "text");
        older.citation.title = "lease".to_string();
        older
            .metadata
            .insert("heading".to_string(), "1. Rent".to_string());
        assert_eq!(
            rerank_context(&older),
            "Document: \"lease\". Section: 1. Rent. "
        );
    }

    /// Rebuilding the keyword index keeps each chunk's context: a party named
    /// only in the opening still finds the clause.
    #[tokio::test]
    async fn the_rebuilt_keyword_index_keeps_the_context() {
        let dir = tempfile::tempdir().unwrap();
        let mut engine = test_engine(dir.path()).await;
        let lease = dir.path().join("lease.md");
        std::fs::write(&lease, LEASE).unwrap();
        engine
            .add_document_from_file(&lease, HashMap::new())
            .await
            .unwrap();
        let rent_id = engine
            .store
            .list_chunks(None, 100)
            .await
            .unwrap()
            .into_iter()
            .find(|c| c.text.contains("4,85,000"))
            .unwrap()
            .id;
        let finds_rent = |engine: &RAGEngine| {
            engine
                .text_search
                .search("Saffron", 10)
                .unwrap()
                .iter()
                .any(|(id, _)| *id == rent_id)
        };
        assert!(finds_rent(&engine));
        engine.rebuild_text_index().await.unwrap();
        assert!(finds_rent(&engine));
    }

    #[tokio::test]
    async fn reference_entries_answer_only_queries_about_citations() {
        let dir = tempfile::tempdir().unwrap();
        let engine = engine_with_paper(dir.path()).await;
        let kinds = |results: &[ComprehensiveResult]| -> Vec<String> {
            results
                .iter()
                .map(|r| r.metadata.get("unit_kind").cloned().unwrap_or_default())
                .collect()
        };

        let content = Box::pin(engine.search_comprehensive(
            "delta rule parallelized over sequence length",
            5,
            None,
        ))
        .await
        .unwrap();
        assert!(!content.is_empty());
        assert!(
            !kinds(&content).iter().any(|k| k == "reference_entry"),
            "{:?}",
            kinds(&content)
        );
        assert!(
            content[0].snippet.contains("parallelized over"),
            "{}",
            content[0].snippet
        );

        let citations = Box::pin(engine.search_comprehensive(
            "which paper proposed the delta rule over sequence length",
            5,
            None,
        ))
        .await
        .unwrap();
        assert!(
            kinds(&citations).iter().any(|k| k == "reference_entry"),
            "{:?}",
            kinds(&citations)
        );
    }

    #[test]
    fn only_window_chunks_are_widened_with_neighbours() {
        let mut window = HashMap::new();
        window.insert("chunk_index".to_string(), "4".to_string());
        assert!(wants_neighbor_expansion(&window));
        let mut unit = window.clone();
        unit.insert("unit_kind".to_string(), "reference_entry".to_string());
        assert!(!wants_neighbor_expansion(&unit));
    }

    #[test]
    fn paged_chunk_metadata_round_trips_to_page_label() {
        let mut meta = HashMap::new();
        insert_page_metadata(&mut meta, Some(7), None);
        assert_eq!(meta.get("page").map(String::as_str), Some("7"));
        assert_eq!(meta.get("page_start").map(String::as_str), Some("7"));
        assert_eq!(meta.get("page_end").map(String::as_str), Some("7"));
        assert_eq!(page_numbers_from_metadata(&meta).as_deref(), Some("7"));
    }

    #[test]
    fn a_chunk_running_onto_a_later_page_records_the_range() {
        let mut meta = HashMap::new();
        insert_page_metadata(&mut meta, Some(2), Some(3));
        assert_eq!(meta.get("page").map(String::as_str), Some("2"));
        assert_eq!(meta.get("page_start").map(String::as_str), Some("2"));
        assert_eq!(meta.get("page_end").map(String::as_str), Some("3"));
        assert_eq!(page_numbers_from_metadata(&meta).as_deref(), Some("2-3"));
        // An end before the start is no range.
        let mut meta = HashMap::new();
        insert_page_metadata(&mut meta, Some(4), Some(1));
        assert_eq!(page_numbers_from_metadata(&meta).as_deref(), Some("4"));
    }

    #[test]
    fn unpaged_chunk_has_no_page_label() {
        let mut meta = HashMap::new();
        insert_page_metadata(&mut meta, None, None);
        assert!(meta.is_empty());
        assert_eq!(page_numbers_from_metadata(&meta), None);
    }

    #[test]
    fn page_range_and_legacy_page_key() {
        let mut meta = HashMap::new();
        meta.insert("page_start".to_string(), "3".to_string());
        meta.insert("page_end".to_string(), "5".to_string());
        assert_eq!(page_numbers_from_metadata(&meta).as_deref(), Some("3-5"));

        let mut legacy = HashMap::new();
        legacy.insert("page".to_string(), "12".to_string());
        assert_eq!(page_numbers_from_metadata(&legacy).as_deref(), Some("12"));

        let mut blank = HashMap::new();
        blank.insert("page".to_string(), "  ".to_string());
        assert_eq!(page_numbers_from_metadata(&blank), None);
    }

    /// `relative` (folders and file, with their case) created under `dir`
    /// with `text`, below `dir` as the file system spells it: a Windows
    /// runner's temporary folder is often a short `8.3` name, which
    /// resolving a path expands.
    #[cfg(windows)]
    fn mixed_case_file(dir: &Path, relative: &str, text: &str) -> std::path::PathBuf {
        let root = canonical_path(&std::fs::canonicalize(dir).unwrap());
        let file = root.join(relative);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, text).unwrap();
        file
    }

    /// A file indexed under a lowercased spelling of its path keeps the
    /// lowercase identity (`source`, `file_path`) and records the case its
    /// folders and name have on disk (`display_path`).
    #[cfg(windows)]
    #[tokio::test]
    async fn a_lowercased_path_keeps_its_identity_and_records_the_case_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let mut engine = test_engine(dir.path()).await;
        let file = mixed_case_file(dir.path(), "Tmp\\Mixed\\SPANN - X.md", LEASE);
        let spelled = file.display().to_string();
        let lowered = std::path::PathBuf::from(spelled.to_lowercase());
        let identity = normalize_source_path(&file);
        assert_eq!(identity, identity.to_lowercase());
        assert_eq!(normalize_source_path(&lowered), identity);
        assert_eq!(
            on_disk_spelling(&lowered).as_deref(),
            Some(spelled.as_str())
        );

        let prepared = engine
            .file_preparer()
            .unwrap()
            .prepare(&lowered, HashMap::new())
            .unwrap();
        assert_eq!(prepared.source, identity);
        assert!(!prepared.document.records.is_empty());
        for record in &prepared.document.records {
            assert_eq!(record.source, identity);
            let metadata: HashMap<String, String> =
                serde_json::from_str(&record.metadata_json).unwrap();
            assert_eq!(metadata["file_path"], identity);
            assert_eq!(metadata[DISPLAY_PATH_KEY], spelled);
        }
        engine.commit_file(prepared).await.unwrap();
        let shown = engine.document_names().await.unwrap();
        assert_eq!(shown.len(), 1);
        assert_eq!(
            shown.values().next().and_then(|n| n.display_path.as_ref()),
            Some(&spelled)
        );
    }

    /// Only the names are read from a chunk's metadata; blank ones are absent.
    #[test]
    fn document_names_skip_other_metadata() {
        let names: DocumentNames = serde_json::from_str(
            r#"{"display_path":"C:\\Papers\\A.pdf","filename":"  ","bboxes":"[{\"page\":1}]","title":"A"}"#,
        )
        .unwrap();
        assert_eq!(names.display_path.as_deref(), Some("C:\\Papers\\A.pdf"));
        assert_eq!(names.filename, None);
        let none: DocumentNames = serde_json::from_str(r#"{"title":"A"}"#).unwrap();
        assert_eq!(none, DocumentNames::default());
    }

    /// A file that cannot be resolved gives no spelling on Windows (its
    /// display path then falls back to the caller's spelling).
    #[cfg(windows)]
    #[test]
    fn an_unresolvable_file_has_no_spelling_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let file = mixed_case_file(dir.path(), "Papers\\A.md", "# A\n");
        assert!(on_disk_spelling(&file.with_file_name("Gone.md")).is_none());
        assert!(on_disk_spelling(&file).is_some());
    }

    /// Elsewhere a path keeps its case, so the caller's path is its spelling.
    #[cfg(not(windows))]
    #[test]
    fn a_path_is_its_own_spelling_off_windows() {
        let path = Path::new("/home/v/Research/./SPANN - X.pdf");
        assert_eq!(
            on_disk_spelling(path).as_deref(),
            Some("/home/v/Research/SPANN - X.pdf")
        );
    }
}

#[cfg(test)]
mod lazy_embedder_tests {
    use super::*;

    /// An installed E5 model is located at startup and loaded only by the first
    /// embedding; a model that cannot load turns search setup back on.
    #[tokio::test]
    async fn the_embedder_loads_on_first_use_not_at_startup() {
        let dir = tempfile::tempdir().unwrap();
        let e5 = dir.path().join("models").join("multilingual-e5-base");
        std::fs::create_dir_all(&e5).unwrap();
        // Present but not a model: loading it fails, which shows when it is tried.
        std::fs::write(e5.join("model_O4.onnx"), b"not an onnx model").unwrap();
        std::fs::write(e5.join("tokenizer.json"), b"{}").unwrap();
        let mut config = RAGConfig::default();
        config.data_dir = dir.path().join("data");
        config.embedding.model_dir = dir.path().join("models");
        config.embedding.use_e5 = true;
        config.embedding.dimension = 768;

        let engine = RAGEngine::new(config).await.unwrap();
        let handle = engine.embedder_handle();
        assert!(
            engine.has_search_models(),
            "installed models count as set up"
        );
        assert!(!handle.is_loaded(), "opening the engine loads nothing");
        assert_eq!(engine.embeddings().unwrap().dimension(), 768);

        // Nothing to embed (text too short to chunk): no load either.
        assert!(engine
            .embeddings()
            .unwrap()
            .embed_documents(&[])
            .unwrap()
            .is_empty());
        assert!(handle.available() && !handle.is_loaded());

        // The first real embedding tries to load it.
        assert!(engine
            .embeddings()
            .unwrap()
            .embed_query("tide pools")
            .is_err());
        assert!(!handle.available());
        assert!(
            !engine.has_search_models(),
            "a model that cannot load offers setup again"
        );
    }

    fn word_engine_config(dir: &Path) -> RAGConfig {
        let mut config = RAGConfig::default();
        config.data_dir = dir.join("data");
        config.embedding.model_dir = dir.join("models");
        config.embedding.use_e5 = false;
        config.embedding.dimension = crate::statements::testing::DIM;
        config
    }

    /// An index that holds vectors and has no record was built before
    /// records, with fp16: opening it records that, and an empty index
    /// records nothing (its first load chooses).
    #[tokio::test]
    async fn an_index_with_vectors_and_no_record_is_recorded_as_fp16() {
        let dir = tempfile::tempdir().unwrap();
        let config = word_engine_config(dir.path());
        {
            let mut engine = RAGEngine::new(config.clone()).await.unwrap();
            assert_eq!(index_model::read(&config.data_dir).unwrap(), None);
            engine
                .attach_search_models(SearchModels::from_embedder(Arc::new(
                    crate::statements::testing::WordEmbedder::default(),
                )))
                .unwrap();
            let mut metadata = HashMap::new();
            metadata.insert("source".to_string(), "note://tide".to_string());
            engine
                .add_document(
                    "Tide pools hold anemones and crabs at low tide.",
                    crate::types::DocumentFormat::TXT,
                    metadata,
                    Citation::default(),
                )
                .await
                .unwrap();
        }
        assert_eq!(
            index_model::read(&config.data_dir).unwrap(),
            None,
            "a test embedder records nothing"
        );
        let _engine = RAGEngine::new(config.clone()).await.unwrap();
        let record = index_model::read(&config.data_dir)
            .unwrap()
            .expect("recorded at open");
        assert_eq!(record.variant, E5Variant::Fp16);
        assert_eq!(record.reason, "built before records");
    }

    /// The E5 files an index needs are its own export's: an int8 index with
    /// only the fp16 file installed is not set up (setup installs int8), and
    /// an empty index takes either.
    #[tokio::test]
    async fn search_is_available_only_with_the_index_s_own_export() {
        let dir = tempfile::tempdir().unwrap();
        let e5 = dir
            .path()
            .join("models")
            .join(crate::embeddings::e5::E5_DIR);
        std::fs::create_dir_all(&e5).unwrap();
        std::fs::write(e5.join("tokenizer.json"), b"{}").unwrap();
        std::fs::write(e5.join(E5Variant::Fp16.file_name()), b"fp16").unwrap();
        let config = word_engine_config(dir.path());
        assert!(SearchModels::available(&config), "no record: any export");
        index_model::write(&config.data_dir, E5Variant::Int8, "first vectors").unwrap();
        assert!(!SearchModels::available(&config));
        assert_eq!(SearchModels::index_variant(&config), Some(E5Variant::Int8));
        std::fs::write(e5.join(E5Variant::Int8.file_name()), b"int8").unwrap();
        assert!(SearchModels::available(&config));
        index_model::write(&config.data_dir, E5Variant::Fp16, "built before records").unwrap();
        std::fs::remove_file(e5.join(E5Variant::Fp16.file_name())).unwrap();
        assert!(
            !SearchModels::available(&config),
            "an fp16 index never runs int8"
        );
    }

    /// Without a record the model loads only once the index was checked
    /// empty: a load that cannot know the index's export does not guess.
    #[test]
    fn an_unchecked_index_without_a_record_does_not_load() {
        let dir = tempfile::tempdir().unwrap();
        let e5 = dir.path().join(crate::embeddings::e5::E5_DIR);
        std::fs::create_dir_all(&e5).unwrap();
        std::fs::write(e5.join("tokenizer.json"), b"{}").unwrap();
        std::fs::write(e5.join(E5Variant::Int8.file_name()), b"int8").unwrap();
        let config = E5Config::auto_detect(dir.path()).unwrap();
        let data = dir.path().join("data");
        let unchecked = std::sync::atomic::AtomicBool::new(false);
        let error = load_for_index(&config, &data, &unchecked, E5Variant::Fp16)
            .err()
            .expect("refused");
        assert!(format!("{error:#}").contains("could not be checked"));
        assert_eq!(index_model::read(&data).unwrap(), None);
    }
}

/// How many more keyword candidates are fetched when the search is limited to some
/// sources (the keyword index cannot filter by space itself).
const KEYWORD_SCOPE_OVERFETCH: usize = 4;
/// The most keyword candidates fetched for one limited search.
const MAX_KEYWORD_FETCH: usize = 1_000;

/// The keyword candidates (best first) that `filter` admits, at most `limit`. A candidate
/// the vector search also returned is in (that search ran with the filter); any other is
/// judged by its stored space and source in `hits`, and dropped when it is not there.
fn admitted_keyword_candidates(
    candidates: Vec<(String, f32)>,
    in_vector: &std::collections::HashSet<&str>,
    hits: &[crate::storage::SearchHit],
    filter: &MetadataFilter,
    limit: usize,
) -> Vec<(String, f32)> {
    let stored: HashMap<&str, &crate::storage::SearchHit> =
        hits.iter().map(|h| (h.id.as_str(), h)).collect();
    candidates
        .into_iter()
        .filter(|(id, _)| {
            in_vector.contains(id.as_str())
                || stored
                    .get(id.as_str())
                    .is_some_and(|h| filter.admits(&h.space_id, &h.source))
        })
        .take(limit)
        .collect()
}

#[cfg(test)]
mod keyword_scope_tests {
    use super::*;
    use crate::storage::SearchHit;
    use crate::types::SourceSet;

    fn hit(id: &str, space: &str, source: &str) -> SearchHit {
        SearchHit {
            id: id.into(),
            doc_id: "d".into(),
            chunk_index: 0,
            text: String::new(),
            title: String::new(),
            source: source.into(),
            heading: String::new(),
            space_id: space.into(),
            metadata_json: "{}".into(),
            citation_json: "{}".into(),
            score: 0.0,
        }
    }

    /// The library outranks the workspace on a keyword: the workspace's hits still take
    /// the keyword places, in rank order.
    #[test]
    fn keyword_candidates_outside_the_limit_do_not_take_places() {
        let filter = MetadataFilter {
            any_of: Some(SourceSet {
                space_ids: vec!["ws-space".into()],
                source_paths: vec!["c:/docs/memo.pdf".into()],
            }),
            ..MetadataFilter::default()
        };
        let mut candidates: Vec<(String, f32)> = (0..20)
            .map(|i| (format!("out{i}"), 10.0 - i as f32 * 0.1))
            .collect();
        candidates.push(("in-space".into(), 5.0));
        candidates.push(("in-file".into(), 4.0));
        candidates.push(("in-vector".into(), 3.0));
        candidates.push(("vanished".into(), 2.0));
        let mut hits: Vec<SearchHit> = (0..20)
            .map(|i| hit(&format!("out{i}"), "other", "c:/other.pdf"))
            .collect();
        hits.push(hit("in-space", "ws-space", "c:/a.pdf"));
        hits.push(hit("in-file", "elsewhere", "c:/docs/memo.pdf"));
        let in_vector: std::collections::HashSet<&str> = ["in-vector"].into_iter().collect();
        let kept = admitted_keyword_candidates(candidates.clone(), &in_vector, &hits, &filter, 6);
        let ids: Vec<&str> = kept.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(ids, vec!["in-space", "in-file", "in-vector"]);
        let kept = admitted_keyword_candidates(candidates, &in_vector, &hits, &filter, 2);
        assert_eq!(kept.len(), 2, "at most the limit");
    }
}

#[cfg(test)]
mod neighbor_expansion_tests {
    use super::*;
    use crate::storage::SearchHit;

    fn hit(chunk_index: u32, text: &str, page: Option<usize>) -> SearchHit {
        let mut meta = HashMap::new();
        insert_page_metadata(&mut meta, page, None);
        SearchHit {
            id: format!("c{chunk_index}"),
            doc_id: "d1".to_string(),
            chunk_index,
            text: text.to_string(),
            title: "notes.txt".to_string(),
            source: "c:/notes.txt".to_string(),
            heading: String::new(),
            space_id: "s1".to_string(),
            metadata_json: serde_json::to_string(&meta).unwrap(),
            citation_json: "{}".to_string(),
            score: 0.0,
        }
    }

    fn parts_meta(parts: &SnippetParts) -> HashMap<String, String> {
        let mut meta = HashMap::new();
        meta.insert(
            SNIPPET_PARTS_KEY.to_string(),
            serde_json::to_string(parts).unwrap(),
        );
        meta
    }

    #[test]
    fn the_matched_chunk_and_its_neighbours_are_recorded_where_they_lie() {
        // Given out of order, as a store may return them; the chunk itself is skipped.
        let neighbors = [
            hit(8, "The ferry leaves at dawn.", Some(5)),
            hit(7, "duplicate of the core", Some(4)),
            hit(6, "東京の港は朝に開く。", Some(3)),
        ];
        let core = "The lighthouse keeper saw a comet.";
        let (text, parts) = join_neighbors(core, 7, &neighbors);
        assert_eq!(
            text,
            "東京の港は朝に開く。\nThe lighthouse keeper saw a comet.\nThe ferry leaves at dawn."
        );
        assert_eq!(&text[parts.matched.0..parts.matched.1], core);
        assert_eq!(parts.before.len(), 1);
        assert_eq!(parts.after.len(), 1);
        let before = parts.before[0];
        assert_eq!(&text[before.start..before.end], "東京の港は朝に開く。");
        assert_eq!(before.pages, Some((3, 3)));
        let after = parts.after[0];
        assert_eq!(&text[after.start..after.end], "The ferry leaves at dawn.");
        assert_eq!(after.pages, Some((5, 5)));
        // The record survives the metadata it travels in.
        assert_eq!(SnippetParts::of(&text, &parts_meta(&parts)), Some(parts));

        // The first chunk has nothing before it; an unpaged neighbour has no pages.
        let (text, parts) = join_neighbors(core, 0, &[hit(1, "Next chunk.", None)]);
        assert_eq!(parts.matched, (0, core.len()));
        assert!(parts.before.is_empty());
        assert_eq!(parts.after[0].pages, None);
        assert_eq!(
            &text[parts.after[0].start..parts.after[0].end],
            "Next chunk."
        );
    }

    #[test]
    fn the_windows_overlap_is_not_repeated() {
        let core = "東京の港は朝に開く。The lighthouse keeper saw a comet over the cliffs.";
        // The chunk before ends with the core's start, the chunk after starts with its end.
        let before = format!("Spring tide tables. {}", &core[..40]);
        let after = format!("{} The ferry leaves at dawn.", &core[core.len() - 20..]);
        let (text, parts) = join_neighbors(core, 5, &[hit(4, &before, None), hit(6, &after, None)]);
        assert_eq!(
            &text[parts.before[0].start..parts.before[0].end],
            "Spring tide tables. "
        );
        assert_eq!(&text[parts.matched.0..parts.matched.1], core);
        assert_eq!(
            &text[parts.after[0].start..parts.after[0].end],
            " The ferry leaves at dawn."
        );
        assert_eq!(text.matches("lighthouse").count(), 1);
        assert_eq!(text.matches("cliffs").count(), 1);

        // A short coincidence is not an overlap.
        assert_eq!(overlap_len("It was the", "the cat sat"), 0);
        // In bytes, on char boundaries; a whole neighbour can be the overlap.
        assert_eq!(
            overlap_len(
                "東京の港は朝に開く。東京の港",
                "東京の港は朝に開く。東京の港は"
            ),
            42
        );
        assert_eq!(
            overlap_len(
                "x 東京の港は朝に開く。東京の港",
                "東京の港は朝に開く。東京の港 y"
            ),
            42
        );
        let (text, parts) = join_neighbors(core, 5, &[hit(4, &core[..40], None)]);
        assert_eq!(parts.before[0].start, parts.before[0].end);
        assert_eq!(text, core);
        assert_eq!(SnippetParts::of(&text, &parts_meta(&parts)), Some(parts));
    }

    #[test]
    fn parts_that_do_not_describe_the_snippet_are_ignored() {
        let snippet = "東京\nabc";
        let at = |matched: (usize, usize)| SnippetParts {
            matched,
            ..SnippetParts::default()
        };
        assert!(SnippetParts::of(snippet, &HashMap::new()).is_none());
        assert!(SnippetParts::of(snippet, &parts_meta(&at((7, 10)))).is_some());
        // Inside a character, past the end, reversed.
        assert!(SnippetParts::of(snippet, &parts_meta(&at((1, 10)))).is_none());
        assert!(SnippetParts::of(snippet, &parts_meta(&at((7, 11)))).is_none());
        assert!(SnippetParts::of(snippet, &parts_meta(&at((8, 7)))).is_none());
        // A neighbour overlapping the matched chunk.
        let overlapping = SnippetParts {
            matched: (3, 10),
            before: vec![NeighborPart {
                start: 0,
                end: 6,
                pages: None,
            }],
            after: Vec::new(),
        };
        assert!(SnippetParts::of(snippet, &parts_meta(&overlapping)).is_none());
        let mut garbled = HashMap::new();
        garbled.insert(SNIPPET_PARTS_KEY.to_string(), "{not json".to_string());
        assert!(SnippetParts::of(snippet, &garbled).is_none());
    }

    #[test]
    fn page_ranges_come_from_the_chunk_metadata() {
        let meta = |pairs: &[(&str, &str)]| -> HashMap<String, String> {
            pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect()
        };
        assert_eq!(
            page_range_from_metadata(&meta(&[("page_start", "4"), ("page_end", "2")])),
            Some((2, 4))
        );
        assert_eq!(
            page_range_from_metadata(&meta(&[("page_end", "6")])),
            Some((6, 6))
        );
        assert_eq!(
            page_range_from_metadata(&meta(&[("page", " 9 ")])),
            Some((9, 9))
        );
        assert_eq!(page_range_from_metadata(&meta(&[("page", "x")])), None);
        assert_eq!(page_range_from_metadata(&HashMap::new()), None);
    }
}

#[cfg(test)]
mod secret_tests {
    use super::*;

    async fn engine(dir: &Path) -> RAGEngine {
        let mut config = crate::config::RAGConfig::default();
        config.data_dir = dir.join("data");
        config.embedding.model_dir = dir.join("models");
        config.embedding.use_e5 = false;
        config.embedding.dimension = crate::statements::testing::DIM;
        let mut engine = RAGEngine::new(config).await.unwrap();
        engine
            .attach_search_models(SearchModels::from_embedder(Arc::new(
                crate::statements::testing::HashEmbedder,
            )))
            .unwrap();
        engine
    }

    /// Everything the index holds of `source`: each stored chunk's text, heading and
    /// metadata (its keyword-indexed context among them).
    async fn stored_text(engine: &RAGEngine, source: &str) -> String {
        let chunks = engine.chunks_of_source(source).await.unwrap();
        assert!(!chunks.is_empty(), "nothing stored for {source}");
        chunks
            .iter()
            .map(|c| format!("{}\n{}\n{}", c.heading, c.text, c.metadata_json))
            .collect::<Vec<_>>()
            .join("\n")
    }

    // The fake keys are made at run time (`fake_secrets`): no file holds a
    // key-shaped string, so secret scanners have nothing to flag.
    const PLANTED_TEXT: &str = "Deploy notes. ANTHROPIC_API_KEY={anthropic} \
                           and the bot token {slack} \
                           then password: hunter2-plant.";

    /// An Anthropic key of the real shape, made at run time.
    fn anthropic_key() -> String {
        ["sk", "ant", "api03", "Zq8vT2mW9xLp4RkN7sYb3HcJd6Ff1Gg5"].join("-")
    }

    /// A Slack bot token of the real shape, made at run time.
    fn slack_token() -> String {
        [
            "xoxb",
            "123456789012",
            "1234567890123",
            "AbCdEfGhIjKlMnOpQrStUvWx",
        ]
        .join("-")
    }

    /// A GitHub token of the real shape, made at run time.
    fn github_token() -> String {
        ["ghp", "A1b2C3d4E5f6G7h8I9j0K1l2M3n4O5p6Q7r8"].join("_")
    }

    /// `text` with `{anthropic}`, `{slack}` and `{github}` replaced by fake keys.
    fn fake_secrets(text: &str) -> String {
        text.replace("{anthropic}", &anthropic_key())
            .replace("{slack}", &slack_token())
            .replace("{github}", &github_token())
    }

    /// Deploy notes with a key, a token and a password planted in them.
    fn planted() -> String {
        fake_secrets(PLANTED_TEXT)
    }

    fn assert_redacted(text: &str) {
        for secret in [
            anthropic_key().as_str(),
            slack_token().as_str(),
            "hunter2-plant",
        ] {
            assert!(
                !text.contains(secret),
                "{secret} reached the index:\n{text}"
            );
        }
        assert!(text.contains("Deploy notes"), "{text}");
    }

    /// A Slack thread (or any text that is no file) is redacted before it is stored.
    #[tokio::test]
    async fn text_that_is_no_file_is_redacted() {
        let dir = tempfile::tempdir().unwrap();
        let mut engine = engine(dir.path()).await;
        let prepared = engine
            .file_preparer()
            .unwrap()
            .prepare_text(
                "slack:T1:C1:1700000000.0001",
                &planted(),
                HashMap::from([("space_id".to_string(), "slack".to_string())]),
                &Citation::default(),
            )
            .unwrap();
        engine.commit_file(prepared).await.unwrap();
        assert_redacted(&stored_text(&engine, "slack:T1:C1:1700000000.0001").await);
    }

    /// A calendar item or note added as a document is redacted before it is stored.
    #[tokio::test]
    async fn a_document_added_as_text_is_redacted() {
        let dir = tempfile::tempdir().unwrap();
        let mut engine = engine(dir.path()).await;
        engine
            .add_document(
                &planted(),
                DocumentFormat::TXT,
                HashMap::from([
                    ("file_path".to_string(), "calendar://task/7".to_string()),
                    ("title".to_string(), "Deploy".to_string()),
                ]),
                Citation::default(),
            )
            .await
            .unwrap();
        assert_redacted(&stored_text(&engine, "calendar://task/7").await);
    }

    /// Chunks given ready-made (Recall's) are redacted too, heading included.
    #[tokio::test]
    async fn given_chunks_are_redacted() {
        let dir = tempfile::tempdir().unwrap();
        let mut engine = engine(dir.path()).await;
        let prepared = engine
            .file_preparer()
            .unwrap()
            .prepare_given_chunks(
                "recall://session/1",
                "Session",
                vec![GivenChunk {
                    text: planted(),
                    context: "Session notes\n".to_string(),
                    heading: "password: hunter2-plant".to_string(),
                }],
                HashMap::new(),
                &Citation::default(),
            )
            .unwrap();
        engine.commit_file(prepared).await.unwrap();
        assert_redacted(&stored_text(&engine, "recall://session/1").await);
    }

    /// Files embedded together are redacted as files embedded alone are.
    #[tokio::test]
    async fn files_embedded_together_are_redacted() {
        let dir = tempfile::tempdir().unwrap();
        let mut engine = engine(dir.path()).await;
        let preparer = engine.file_preparer().unwrap();
        let mut chunked = Vec::new();
        for name in ["a.md", "b.md"] {
            let path = dir.path().join(name);
            std::fs::write(&path, format!("# {name}\n\n{}\n", planted())).unwrap();
            chunked.push(
                preparer
                    .chunk_with_progress(&path, HashMap::new(), &|_, _| {})
                    .unwrap(),
            );
        }
        for prepared in preparer.embed_all(chunked) {
            engine.commit_file(prepared.unwrap()).await.unwrap();
        }
        for name in ["a.md", "b.md"] {
            let source = normalize_source_path(&dir.path().join(name));
            assert_redacted(&stored_text(&engine, &source).await);
        }
    }

    /// A key, a token and a password inside an ordinary Markdown file are redacted
    /// in every chunk; the rest of its text, and an email address, are kept.
    #[tokio::test]
    async fn secrets_inside_a_document_are_redacted_before_they_are_indexed() {
        let dir = tempfile::tempdir().unwrap();
        let engine = engine(dir.path()).await;
        let doc = dir.path().join("setup.md");
        std::fs::write(
            &doc,
            &fake_secrets(
                "# Setup\n\nAsk asha@example.org for access to the staging cluster. Bill it to \
             GSTIN 29AAKFB4821M1Z3, invoice INV-2025-0117, commit \
             9f2c4e1a7b3d5f6e8a0b2c4d6e8f0a1b3c5d7e9f. 512-token chunks with a two-pass \
             filter gave the best recall.\n\n\
             Log in with `deploy --password Hunter2-staging-pass` first.\n\n\
             Then set the keys:\n\n\
             ANTHROPIC_API_KEY={anthropic}\n\
             github token: {github}\n\
             password = \"correct-horse-battery-staple\"\n",
            ),
        )
        .unwrap();
        let mut engine = engine;
        engine
            .add_document_from_file(&doc, HashMap::new())
            .await
            .unwrap();
        let text = stored_text(&engine, &normalize_source_path(&doc)).await;
        for secret in [
            anthropic_key().as_str(),
            github_token().as_str(),
            "correct-horse-battery-staple",
            "Hunter2-staging-pass",
        ] {
            assert!(
                !text.contains(secret),
                "{secret} reached the index:\n{text}"
            );
        }
        assert!(text.contains(crate::recall::redact::REDACTED), "{text}");
        assert!(text.contains("staging cluster"), "{text}");
        assert!(text.contains("asha@example.org"), "{text}");
        // Ids a document is about are kept: a search for one must find it.
        for id in [
            "29AAKFB4821M1Z3",
            "INV-2025-0117",
            "9f2c4e1a7b3d5f6e8a0b2c4d6e8f0a1b3c5d7e9f",
            // Prose is not a command line: "-token chunks" is no flag and its value.
            "512-token chunks with a two-pass filter",
        ] {
            assert!(text.contains(id), "{id} was redacted:\n{text}");
        }
    }

    /// Whether any file under `dir` holds `marker`'s bytes.
    fn on_disk(dir: &Path, marker: &str) -> bool {
        walkdir::WalkDir::new(dir)
            .into_iter()
            .filter_map(Result::ok)
            .filter(|e| e.file_type().is_file())
            .any(|e| {
                std::fs::read(e.path())
                    .is_ok_and(|bytes| bytes.windows(marker.len()).any(|w| w == marker.as_bytes()))
            })
    }

    /// Secret files indexed before they were kept out (a single file, a chat
    /// upload) leave the index, and their text leaves the disk: LanceDB's old
    /// versions and Tantivy's deleted documents included.
    #[tokio::test]
    async fn secret_files_indexed_before_are_purged_from_the_index_and_the_disk() {
        let dir = tempfile::tempdir().unwrap();
        let mut engine = engine(dir.path()).await;
        const MARKER: &str = "zebra-quartz-marker-7731";
        let kept = dir.path().join("notes.md");
        let sources = [
            (dir.path().join("prod.env"), "library-file"),
            (dir.path().join("credentials.json"), "chat-uploads:main"),
        ];
        for (path, space) in &sources {
            engine
                .add_document(
                    &format!("Deploy settings {MARKER} for the staging cluster."),
                    DocumentFormat::TXT,
                    HashMap::from([
                        ("file_path".to_string(), normalize_source_path(path)),
                        ("space_id".to_string(), space.to_string()),
                    ]),
                    Citation::default(),
                )
                .await
                .unwrap();
        }
        engine
            .add_document(
                "Meeting notes about the heron survey.",
                DocumentFormat::TXT,
                HashMap::from([("file_path".to_string(), normalize_source_path(&kept))]),
                Citation::default(),
            )
            .await
            .unwrap();
        let data = dir.path().join("data");
        assert!(
            on_disk(&data, MARKER),
            "the marker is found on disk before the purge"
        );

        let files = engine.store_maintenance().purge_lock().await;
        let removed = engine.purge_secret_files(&files).await.unwrap();
        assert!(removed >= 2, "{removed}");
        for (path, _) in &sources {
            let source = normalize_source_path(path);
            assert!(
                engine.chunks_of_source(&source).await.unwrap().is_empty(),
                "{source}"
            );
        }
        assert!(!engine
            .chunks_of_source(&normalize_source_path(&kept))
            .await
            .unwrap()
            .is_empty());
        assert!(
            !on_disk(&data, MARKER),
            "a purged secret file's text is still on disk"
        );
        // Nothing left to purge.
        assert_eq!(engine.purge_secret_files(&files).await.unwrap(), 0);
    }

    /// A chunk stored before redaction (no redactor mark) is redacted in place, its
    /// old text leaves the disk, and a clean source only gains the mark.
    #[tokio::test]
    async fn chunks_stored_before_redaction_are_redacted_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let mut engine = engine(dir.path()).await;
        let secret_key = anthropic_key();
        let secret = secret_key.as_str();
        // As an older build stored it: unredacted, with no redactor mark.
        let old = |id: &str, source: &str, text: &str| ChunkRecord {
            id: id.to_string(),
            doc_id: format!("doc-{id}"),
            chunk_index: 0,
            text: text.to_string(),
            title: "Setup".to_string(),
            source: source.to_string(),
            heading: String::new(),
            vector: vec![0.1; crate::statements::testing::DIM],
            space_id: "space-a".to_string(),
            metadata_json: format!(
                "{{\"{CHUNKER_VERSION_KEY}\":\"{CHUNKER_VERSION}\",\"file_path\":\"{source}\"}}"
            ),
            citation_json: "{}".to_string(),
            created_at: 0,
        };
        let leaked = format!("Deploy with ANTHROPIC_API_KEY={secret} first.");
        for (id, source, text) in [
            (
                "00000000-0000-0000-0000-000000000001",
                "c:/docs/setup.md",
                leaked.as_str(),
            ),
            (
                "00000000-0000-0000-0000-000000000002",
                "c:/docs/notes.md",
                "The heron survey notes.",
            ),
        ] {
            engine
                .store_prepared(PreparedDocument {
                    title: "Setup".to_string(),
                    space_id: "space-a".to_string(),
                    records: vec![old(id, source, text)],
                    fts_batch: vec![(
                        id.to_string(),
                        text.to_string(),
                        "Setup".to_string(),
                        source.to_string(),
                    )],
                    chunk_ids: vec![Uuid::parse_str(id).unwrap()],
                })
                .await
                .unwrap();
        }
        let data = dir.path().join("data");
        assert!(
            on_disk(&data, secret),
            "the old chunk is on disk before the pass"
        );
        assert_eq!(engine.sources_to_redact().await.unwrap().len(), 2);

        let files = engine.store_maintenance().purge_lock().await;
        assert_eq!(engine.redact_stored_chunks(&files).await.unwrap(), 1);
        let setup = stored_text(&engine, "c:/docs/setup.md").await;
        assert!(!setup.contains(secret), "{setup}");
        assert!(setup.contains("Deploy with"), "{setup}");
        let notes = engine.chunks_of_source("c:/docs/notes.md").await.unwrap();
        assert_eq!(notes[0].text, "The heron survey notes.");
        assert!(notes[0]
            .metadata_json
            .contains(document_redactor_fingerprint()));
        assert!(engine.sources_to_redact().await.unwrap().is_empty());
        assert!(
            !on_disk(&data, secret),
            "the unredacted text is still on disk"
        );
        // Nothing left to do.
        assert_eq!(engine.redact_stored_chunks(&files).await.unwrap(), 0);
    }

    /// A purge waiting for a running maintenance pass (minutes on a large
    /// library) holds no engine lock meanwhile: searches and writes go on, and
    /// the purge runs once the pass ends. The pass is paused while it holds the
    /// store's files; had the purge taken the engine's write lock first, the
    /// write lock would not be free while it waits.
    #[tokio::test]
    async fn searches_go_on_while_a_purge_waits_for_a_pass() {
        use crate::storage::maintenance::tests::{probe, Event};
        use crate::storage::maintenance::Holder;

        let dir = tempfile::tempdir().unwrap();
        let mut engine = engine(dir.path()).await;
        let notes = normalize_source_path(&dir.path().join("notes.txt"));
        engine
            .add_document(
                "Meeting notes about the heron survey.",
                DocumentFormat::TXT,
                HashMap::from([("file_path".to_string(), notes.clone())]),
                Citation::default(),
            )
            .await
            .unwrap();
        let rag = Arc::new(tokio::sync::RwLock::new(engine));
        let maintenance = rag.read().await.store_maintenance();
        let mut probed = probe(&maintenance);

        let pass = {
            let maintenance = maintenance.clone();
            tokio::spawn(async move { maintenance.run().await })
        };
        assert_eq!(
            probed.events.recv().await,
            Some(Event::Holding(Holder::Pass))
        );
        let purge = {
            let rag = rag.clone();
            tokio::spawn(async move {
                let files = RAGEngine::files_for_purge(&rag).await;
                rag.write().await.purge_deleted_text(&files).await
            })
        };
        assert_eq!(
            probed.events.recv().await,
            Some(Event::Waiting(Holder::Purge))
        );

        assert!(
            rag.try_write().is_ok(),
            "the purge waits for the pass holding the engine"
        );
        let hits = rag.read().await.search("heron survey", 3).await.unwrap();
        assert!(!hits.is_empty(), "a search while the purge waits");
        assert!(!rag
            .read()
            .await
            .chunks_of_source(&notes)
            .await
            .unwrap()
            .is_empty());

        probed.release.send(()).unwrap();
        pass.await.unwrap().unwrap();
        purge.await.unwrap().unwrap();
        assert_eq!(
            probed.events.try_recv().ok(),
            Some(Event::Holding(Holder::Purge)),
            "the purge ran once the pass ended"
        );
    }

    /// A file that may hold secrets is refused before it is read, whatever brought it.
    #[tokio::test]
    async fn secret_files_are_refused_before_they_are_read() {
        let dir = tempfile::tempdir().unwrap();
        let engine = engine(dir.path()).await;
        let preparer = engine.file_preparer().unwrap();
        for name in ["credentials.json", "secrets.yaml", "prod.env", ".env"] {
            let path = dir.path().join(name);
            std::fs::write(&path, "{\"token\": \"planted\"}").unwrap();
            let error = preparer
                .chunk_with_progress(&path, HashMap::new(), &|_, _| {})
                .err()
                .unwrap_or_else(|| panic!("{name} was read"));
            assert!(
                error.is::<crate::indexing::SecretFileKeptBack>(),
                "{name}: {error:#}"
            );
        }
    }
}

// A library written by 0.0.10 opens with everything in it (CI's Upgrade from
// 0.0.10 job writes it with that release's code; see upgrade/v0_0_10/).
#[cfg(test)]
#[path = "upgrade_tests.rs"]
mod upgrade_tests;
