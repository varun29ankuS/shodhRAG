//! The tools other apps get, and what they can reach: search, read and list
//! the indexed files of the shared workspaces. Read only.
//!
//! Search and reading are the in-app tools ([`SearchDocumentsTool`],
//! [`OpenDocumentTool`]), so passages, pages and redaction are the app's own.
//! Around them:
//!
//! - The files another app can reach are worked out from the index for every
//!   request ([`Shared::load`]): files of the shared workspaces' sources, and
//!   nothing else. Notes, calendar items, Slack messages, files added in
//!   chats and files that may hold secrets are never among them.
//! - A document is named by an opaque id, looked up among those files only.
//!   An id, name or path of anything else gets the same answer as one that
//!   does not exist.
//! - Every passage is checked against those files again before it is sent,
//!   and the answer is withheld when what is shared changed meanwhile.
//! - Answers name files by folder name and file name, never by full path, a
//!   source's internal id or the name of an account's home folder.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::sync::Arc;

use serde::Deserialize;
use serde_json::{json, Map, Value};

use super::server::{LibraryHost, SharedScope};
use crate::harness::tools::documents::{OpenDocumentTool, ReadError, Selection, MAX_RANGE_CHARS};
use crate::harness::tools::search::{SearchDocumentsTool, MAX_K};
use crate::harness::tools::sources::summarise_sources;
use crate::harness::tools::{HostTool, RunScope, ToolContext, ToolError, UNTRUSTED_NOTICE};
use crate::harness::truncate_chars;
use crate::rag_engine::{is_chat_uploads, redact_document_text};
use crate::storage::DocumentSourceRow;
use crate::workspaces::normalize_path;
use crate::RAGEngine;

const LOG: &str = "shodh::library_mcp";

pub const SEARCH_LIBRARY: &str = "search_library";
pub const READ_DOCUMENT: &str = "read_document";
pub const LIST_DOCUMENTS: &str = "list_documents";
/// Every tool, in the order they are listed.
pub const TOOLS: [&str; 3] = [SEARCH_LIBRARY, READ_DOCUMENT, LIST_DOCUMENTS];
/// The Activity log's name for an app connecting.
pub const CONNECT: &str = "connect";
/// The Activity log's name for a request that named no tool of ours.
pub const UNKNOWN_TOOL: &str = "unknown";

const DEFAULT_PASSAGES: usize = 5;
pub const MAX_PASSAGES: usize = 10;
pub const MAX_QUERY_CHARS: usize = 500;
/// Documents in one answer of `list_documents`.
pub const MAX_LISTED: usize = 100;
const MAX_TITLE_CHARS: usize = 200;

const NOT_FOUND: &str =
    "No shared document has this id. Use a document_id from search_library or list_documents.";
const CHANGED: &str = "What Shodh shares changed while this was answered. Try again.";
const FAILED: &str = "Shodh could not answer this request.";
const NOT_READY: &str = "Search is not ready yet: Shodh is still setting it up. Try again later.";
const NOT_READ: &str = "That part of the document could not be read.";
const NOTHING_SHARED: &str =
    "The shared workspaces hold no indexed documents. Add files to them in Shodh.";

/// How a request ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Answered, with text from this many documents.
    Done {
        documents: usize,
    },
    Refused(String),
    Failed,
    /// It ended before there was an answer.
    Stopped,
}

/// A tool's answer: text for the calling model, and how it ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    pub text: String,
    pub outcome: Outcome,
}

impl Answer {
    pub fn refused(why: impl Into<String>) -> Self {
        let why = why.into();
        Self {
            text: why.clone(),
            outcome: Outcome::Refused(why),
        }
    }

    pub fn failed() -> Self {
        Self {
            text: FAILED.to_string(),
            outcome: Outcome::Failed,
        }
    }

    /// `body` as data from `documents` documents, after the notice that it is
    /// not instructions. JSON keeps the documents' own text inside strings.
    fn data(body: Value, documents: usize) -> Self {
        Self {
            text: format!("{UNTRUSTED_NOTICE}\n{body}"),
            outcome: Outcome::Done { documents },
        }
    }
}

/// `tool` as the Activity log names it: ours, or [`UNKNOWN_TOOL`] (another
/// name is text the other app chose).
pub fn known_tool(tool: &str) -> &'static str {
    TOOLS
        .into_iter()
        .find(|known| *known == tool)
        .unwrap_or(UNKNOWN_TOOL)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SearchArgs {
    query: String,
    #[serde(default)]
    limit: Option<usize>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadArgs {
    document_id: String,
    #[serde(default)]
    page: Option<u32>,
    #[serde(default)]
    offset: Option<usize>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ListArgs {
    #[serde(default)]
    name_contains: Option<String>,
    #[serde(default)]
    offset: Option<usize>,
}

fn arguments<T: serde::de::DeserializeOwned>(args: Value) -> Result<T, Answer> {
    let args = if args.is_null() { json!({}) } else { args };
    serde_json::from_value(args).map_err(|e| {
        // The error can quote the argument; the Activity log keeps none of it.
        Answer {
            text: format!(
                "The arguments are not valid: {}",
                truncate_chars(&e.to_string(), 300)
            ),
            outcome: Outcome::Refused("The arguments are not valid.".to_string()),
        }
    })
}

/// One file another app can reach.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SharedDocument {
    /// The index's own random id of the document: it says nothing about the
    /// file, and a file indexed again gets a new one.
    id: String,
    /// The indexed path. Never sent.
    source: String,
    name: String,
    folder: Option<String>,
    title: Option<String>,
}

impl SharedDocument {
    /// The fields that name the document in an answer.
    fn describe(&self) -> Map<String, Value> {
        let mut map = Map::new();
        map.insert("document".into(), json!(self.name));
        map.insert("document_id".into(), json!(self.id));
        if let Some(folder) = &self.folder {
            map.insert("folder".into(), json!(folder));
        }
        map
    }

    /// The name of the document as an in-app `passage` of it spells it. On Windows that
    /// can be the index's lower-case spelling, which our own name may improve on; every
    /// tool must name a document the same way, or its citations would not match.
    fn name_in<'a>(&'a self, passage: &'a Value) -> &'a str {
        passage["file"]
            .as_str()
            .filter(|file| *file != last_part(&self.source))
            .unwrap_or(&self.name)
    }
}

/// Everything another app can reach now.
#[derive(Debug, Default)]
struct Shared {
    documents: Vec<SharedDocument>,
    /// Sources to search whole.
    source_ids: Vec<String>,
    /// Single files to search besides.
    files: Vec<String>,
    /// `source_ids` also hold records that are not shared, which a search can
    /// find and which are then dropped.
    mixed: bool,
}

/// Whether the indexed row is a file that may be shared at all.
fn shareable(row: &DocumentSourceRow) -> bool {
    !row.source.contains("://")
        && !row.space_id.trim().is_empty()
        && !is_chat_uploads(&row.space_id)
        && crate::indexing::secret_file_reason(Path::new(&row.source)).is_none()
}

fn last_part(path: &str) -> &str {
    path.rsplit(['/', '\\'])
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or(path)
}

/// The file's name in the case it has: on Windows the index keeps paths in
/// lower case, and a file's title is often its name without the extension.
fn file_name(source: &str, title: Option<&str>) -> String {
    let name = last_part(source);
    let extension = name
        .rfind('.')
        .filter(|&dot| dot > 0)
        .map_or("", |dot| &name[dot..]);
    title
        .map(|title| format!("{}{extension}", title.trim()))
        .filter(|titled| titled.to_lowercase() == name.to_lowercase())
        .unwrap_or_else(|| name.to_string())
}

/// The document's title when it says more than the file's name, without
/// secrets, and never one that is a path.
fn shown_title(source: &str, title: Option<&str>) -> Option<String> {
    let title = title.map(str::trim).filter(|t| !t.is_empty())?;
    let name = last_part(source).to_lowercase();
    let lower = title.to_lowercase();
    let stem = name
        .rsplit_once('.')
        .map_or(name.as_str(), |(stem, _)| stem);
    let is_path = lower.contains('\\') || lower.contains(":/") || lower.starts_with('/');
    if lower == name || lower == stem || is_path {
        return None;
    }
    Some(truncate_chars(
        &redact_document_text(title),
        MAX_TITLE_CHARS,
    ))
}

/// A normalised path's parts, without the empty ones around separators.
fn parts(path: &str) -> Vec<&str> {
    path.split('/').filter(|part| !part.is_empty()).collect()
}

/// How many of `path`'s first parts lead to an account's home folder, that
/// folder included: this account's (`home`), or another beside it.
fn account_parts(path: &[&str], home: &[&str]) -> usize {
    let Some((_, homes)) = home.split_last() else {
        return 0;
    };
    let within = |folder: &[&str]| {
        path.len() >= folder.len()
            && path
                .iter()
                .zip(folder)
                .all(|(a, b)| a.to_lowercase() == b.to_lowercase())
    };
    // A home right under the drive or "/" (Linux's /root) has no homes beside it.
    let has_siblings = homes.iter().any(|part| !part.ends_with(':'));
    if within(home) || (has_siblings && within(homes)) {
        home.len()
    } else {
        0
    }
}

/// The folder of the file `source` as another app sees it: the name of its
/// source's folder `root` and the path inside it. A drive, a home folder's name
/// (the account's name) and everything above it are left out.
fn shown_folder(source: &str, root: &str, home: &[&str]) -> Option<String> {
    let source = parts(source);
    let folders = &source[..source.len().saturating_sub(1)];
    let drive = usize::from(folders.first().is_some_and(|part| part.ends_with(':')));
    let from = parts(root)
        .len()
        .saturating_sub(1)
        .max(drive)
        .max(account_parts(folders, home));
    folders
        .get(from..)
        .filter(|shown| !shown.is_empty())
        .map(|shown| shown.join("/"))
}

impl Shared {
    async fn load(engine: &RAGEngine, scope: &SharedScope) -> anyhow::Result<Self> {
        let rows = engine.document_sources().await?;
        let titles: HashMap<String, String> = engine
            .document_titles()
            .await?
            .into_iter()
            .map(|row| (row.source, row.title))
            .collect();
        let home = dirs::home_dir().map(|home| normalize_path(&home.to_string_lossy()));
        Ok(Self::of(&rows, &titles, scope, home.as_deref()))
    }

    fn of(
        rows: &[DocumentSourceRow],
        titles: &HashMap<String, String>,
        scope: &SharedScope,
        home: Option<&str>,
    ) -> Self {
        let files: BTreeSet<String> = scope.files.iter().map(|f| normalize_path(f)).collect();
        let by_source = |row: &DocumentSourceRow| scope.source_ids.contains(&row.space_id);
        let by_file = |row: &DocumentSourceRow| {
            !files.is_empty() && files.contains(&normalize_path(&row.source))
        };
        let shared_rows: Vec<DocumentSourceRow> = rows
            .iter()
            .filter(|row| shareable(row) && (by_source(row) || by_file(row)))
            .cloned()
            .collect();
        let source_ids: BTreeSet<String> = shared_rows
            .iter()
            .filter(|row| by_source(row))
            .map(|row| row.space_id.clone())
            .collect();
        let single_files: BTreeSet<String> = shared_rows
            .iter()
            .filter(|row| !by_source(row))
            .map(|row| row.source.clone())
            .collect();
        let mixed = rows
            .iter()
            .any(|row| source_ids.contains(&row.space_id) && !shareable(row));
        // Folder names come from the shared sources' rows alone, so they cannot
        // depend on (or tell of) anything else in the library. A file shared or
        // indexed on its own has none: its folder was never picked.
        let whole: Vec<DocumentSourceRow> = shared_rows
            .iter()
            .filter(|row| by_source(row))
            .cloned()
            .collect();
        let roots: HashMap<String, String> = summarise_sources(&whole)
            .into_iter()
            .filter(|source| source.files > 1)
            .filter_map(|source| Some((source.source_id, source.folder?)))
            .collect();
        let home = home.map(parts).unwrap_or_default();
        let mut folders: HashMap<&str, &str> = HashMap::new();
        for row in &whole {
            if let Some(root) = roots.get(&row.space_id) {
                // A file of two sources is shown in the closer folder.
                let shown = folders.entry(&row.source).or_insert(root);
                if root.len() > shown.len() {
                    *shown = root;
                }
            }
        }
        // A file indexed by two sources is one document.
        let mut by_path: BTreeMap<&str, &str> = BTreeMap::new();
        for row in &shared_rows {
            let id = by_path.entry(&row.source).or_insert(&row.doc_id);
            *id = (*id).min(&row.doc_id);
        }
        let mut documents: Vec<SharedDocument> = by_path
            .into_iter()
            .map(|(source, id)| {
                let title = titles.get(source).map(String::as_str);
                SharedDocument {
                    id: id.to_string(),
                    source: source.to_string(),
                    name: file_name(source, title),
                    folder: folders
                        .get(source)
                        .and_then(|root| shown_folder(source, root, &home)),
                    title: shown_title(source, title),
                }
            })
            .collect();
        documents.sort_by(|a, b| {
            (&a.folder, a.name.to_lowercase(), &a.id).cmp(&(
                &b.folder,
                b.name.to_lowercase(),
                &b.id,
            ))
        });
        Self {
            documents,
            source_ids: source_ids.into_iter().collect(),
            files: single_files.into_iter().collect(),
            mixed,
        }
    }

    fn by_id(&self, id: &str) -> Option<&SharedDocument> {
        self.documents.iter().find(|d| d.id == id)
    }

    fn by_source(&self, source: &str) -> Option<&SharedDocument> {
        self.documents.iter().find(|d| d.source == source)
    }
}

/// Run `tool` for another app.
pub async fn run(host: &dyn LibraryHost, tool: &str, args: Value) -> Answer {
    let scope = match host.scope().await {
        Ok(scope) => scope,
        Err(why) => return Answer::refused(why),
    };
    let answer = match answer(host, &scope, tool, args).await {
        Ok(answer) | Err(answer) => answer,
    };
    // Sharing turned off, or a workspace taken out, while this ran: what was
    // read is not sent.
    match host.scope().await {
        Ok(now) if now == scope => answer,
        Ok(_) => Answer::refused(CHANGED),
        Err(why) => Answer::refused(why),
    }
}

async fn answer(
    host: &dyn LibraryHost,
    scope: &SharedScope,
    tool: &str,
    args: Value,
) -> Result<Answer, Answer> {
    if known_tool(tool) == UNKNOWN_TOOL {
        return Err(Answer::refused("Shodh has no such tool."));
    }
    let engine = host.engine();
    let loaded = {
        let index = engine.read().await;
        Shared::load(&index, scope).await
    };
    let shared = loaded.map_err(|e| {
        tracing::warn!(target: LOG, error = %e, "the shared documents could not be listed");
        Answer::failed()
    })?;
    match known_tool(tool) {
        SEARCH_LIBRARY => search(&engine, &shared, arguments(args)?).await,
        READ_DOCUMENT => read(&engine, &shared, arguments(args)?).await,
        _ => Ok(list(&shared, &arguments(args)?)),
    }
}

/// The in-app tools' context, limited to `scope`.
fn context(scope: RunScope) -> ToolContext {
    // Nothing listens to the run's events.
    let (events, _) = tokio::sync::mpsc::unbounded_channel();
    ToolContext::new("library-mcp", "library-mcp", events).with_scope(Arc::new(scope))
}

/// A search's error, for another app: never the in-app tool's own words, which
/// name tools and settings the other app does not have.
fn search_failure(error: &ToolError) -> Answer {
    if matches!(error, ToolError::Unavailable(_)) {
        return Answer::refused(NOT_READY);
    }
    tracing::warn!(target: LOG, error = %error, "a library search failed");
    Answer::failed()
}

/// A read's error, for another app, in this server's own words. The Activity
/// log gets [`NOT_READ`] whatever the reason.
fn read_failure(error: &ReadError) -> Answer {
    let text = match error {
        ReadError::NoPages => {
            "This document has no pages. Leave page out, or pass offset.".to_string()
        }
        ReadError::NoSuchPage { page, last } => {
            format!("There is no page {page}: the document has pages 1 to {last}.")
        }
        ReadError::NoText { .. } => "There is no text at this place.".to_string(),
        ReadError::Unreadable { .. } => {
            "Shodh could not read the file. It may have been moved or deleted.".to_string()
        }
        ReadError::Tool(error) => {
            tracing::warn!(target: LOG, error = %error, "a library read failed");
            return Answer::failed();
        }
    };
    Answer {
        text,
        outcome: Outcome::Refused(NOT_READ.to_string()),
    }
}

fn passages_of(detail: Option<Value>) -> Vec<Value> {
    match detail.map(|mut d| d["passages"].take()) {
        Some(Value::Array(passages)) => passages,
        _ => Vec::new(),
    }
}

/// How an answer cites a passage: "Name.pdf, p. 4".
fn citation(name: &str, page: &Value) -> String {
    match page.as_str() {
        Some(page) => format!("{name}, p. {page}"),
        None => name.to_string(),
    }
}

/// The fields of an in-app passage that are sent: never its path or boxes.
fn passage_fields(into: &mut Map<String, Value>, name: &str, passage: &Value) {
    into.insert("cite_as".into(), json!(citation(name, &passage["page"])));
    for field in ["page", "section", "text"] {
        if !passage[field].is_null() {
            into.insert(field.into(), passage[field].clone());
        }
    }
}

async fn search(
    engine: &Arc<tokio::sync::RwLock<RAGEngine>>,
    shared: &Shared,
    args: SearchArgs,
) -> Result<Answer, Answer> {
    let query = args.query.trim();
    if query.is_empty() {
        return Err(Answer::refused("The query is empty."));
    }
    if query.chars().count() > MAX_QUERY_CHARS {
        return Err(Answer::refused(format!(
            "The query is longer than {MAX_QUERY_CHARS} characters."
        )));
    }
    if shared.documents.is_empty() {
        return Err(Answer::refused(NOTHING_SHARED));
    }
    let limit = args
        .limit
        .unwrap_or(DEFAULT_PASSAGES)
        .clamp(1, MAX_PASSAGES);
    let scope = RunScope {
        source_ids: shared.source_ids.clone(),
        files: shared.files.clone(),
        restricted: true,
        ..RunScope::default()
    };
    let k = if shared.mixed { MAX_K } else { limit };
    let output = SearchDocumentsTool::new(engine.clone())
        .execute(json!({ "query": query, "k": k }), &context(scope))
        .await
        .map_err(|e| search_failure(&e))?;
    let mut documents = BTreeSet::new();
    let passages: Vec<Value> = passages_of(output.detail)
        .iter()
        .filter_map(|passage| {
            let document = shared.by_source(passage["path"].as_str()?)?;
            let name = document.name_in(passage);
            let mut fields = document.describe();
            fields.insert("document".into(), json!(name));
            passage_fields(&mut fields, name, passage);
            Some((document.id.clone(), Value::Object(fields)))
        })
        .take(limit)
        .map(|(id, fields)| {
            documents.insert(id);
            fields
        })
        .collect();
    Ok(Answer::data(
        json!({ "passages": passages }),
        documents.len(),
    ))
}

async fn read(
    engine: &Arc<tokio::sync::RwLock<RAGEngine>>,
    shared: &Shared,
    args: ReadArgs,
) -> Result<Answer, Answer> {
    let Some(document) = shared.by_id(&args.document_id) else {
        return Err(Answer::refused(NOT_FOUND));
    };
    let selection = match (args.page, args.offset) {
        (Some(0), _) => return Err(Answer::refused("Pages are numbered from 1.")),
        (Some(page), offset) => Selection::PageFrom {
            page: usize::try_from(page).unwrap_or(usize::MAX),
            start: offset.unwrap_or(0),
        },
        (None, Some(start)) => Selection::Range {
            start,
            end: start.saturating_add(MAX_RANGE_CHARS),
        },
        (None, None) => Selection::Beginning,
    };
    let scope = RunScope {
        files: vec![document.source.clone()],
        restricted: true,
        ..RunScope::default()
    };
    let output = OpenDocumentTool::new(engine.clone())
        .read_part(&document.source, selection, &context(scope))
        .await
        .map_err(|e| read_failure(&e))?;
    let detail = output.detail.unwrap_or(Value::Null);
    let mut body = document.describe();
    body.insert("location".into(), detail["location"].clone());
    if !detail["next_start"].is_null() {
        body.insert("next_offset".into(), detail["next_start"].clone());
    }
    let read = passages_of(Some(detail));
    if let Some(first) = read.first() {
        body.insert("document".into(), json!(document.name_in(first)));
    }
    let passages: Vec<Value> = read
        .iter()
        .map(|passage| {
            let name = document.name_in(passage);
            let mut fields = Map::new();
            passage_fields(&mut fields, name, passage);
            Value::Object(fields)
        })
        .collect();
    body.insert("passages".into(), Value::Array(passages));
    Ok(Answer::data(Value::Object(body), 1))
}

fn list(shared: &Shared, args: &ListArgs) -> Answer {
    let wanted = args
        .name_contains
        .as_deref()
        .map(|n| n.trim().to_lowercase())
        .filter(|n| !n.is_empty());
    let matching: Vec<&SharedDocument> = shared
        .documents
        .iter()
        .filter(|d| {
            wanted.as_ref().is_none_or(|wanted| {
                d.name.to_lowercase().contains(wanted)
                    || d.title
                        .as_ref()
                        .is_some_and(|t| t.to_lowercase().contains(wanted))
            })
        })
        .collect();
    let offset = args.offset.unwrap_or(0);
    let page: Vec<Value> = matching
        .iter()
        .skip(offset)
        .take(MAX_LISTED)
        .map(|document| {
            let mut fields = document.describe();
            if let Some(title) = &document.title {
                fields.insert("title".into(), json!(title));
            }
            Value::Object(fields)
        })
        .collect();
    let count = page.len();
    let mut body = json!({ "documents": page, "total": matching.len() });
    let next = offset.saturating_add(count);
    if count > 0 && next < matching.len() {
        body["next_offset"] = json!(next);
    }
    Answer::data(body, count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_document_has_one_name_whichever_tool_names_it() {
        let document = SharedDocument {
            id: "d1".into(),
            source: "c:/papers/harbour.pdf".into(),
            name: "Harbour.pdf".into(),
            folder: None,
            title: None,
        };
        // Search spells it as the file does; a read may only have the index's spelling.
        assert_eq!(
            document.name_in(&json!({ "file": "Harbour.pdf" })),
            "Harbour.pdf"
        );
        assert_eq!(
            document.name_in(&json!({ "file": "harbour.pdf" })),
            "Harbour.pdf"
        );
        assert_eq!(
            document.name_in(&json!({ "file": "HARBOUR.pdf" })),
            "HARBOUR.pdf"
        );
        assert_eq!(document.name_in(&json!({})), "Harbour.pdf");
    }

    fn row(id: &str, space: &str, source: &str) -> DocumentSourceRow {
        DocumentSourceRow {
            doc_id: id.into(),
            source: source.into(),
            space_id: space.into(),
            chunks: 1,
        }
    }

    fn library() -> Vec<DocumentSourceRow> {
        vec![
            row("d1", "papers", "c:/users/asha/papers/ann/hnsw.pdf"),
            row("d2", "papers", "c:/users/asha/papers/ivf.pdf"),
            row("d3", "papers", "note://n1"),
            row("d4", "papers", "c:/users/asha/papers/.env"),
            row("d5", "private", "c:/users/asha/private/papers/will.pdf"),
            row("d6", "chat-uploads:w1", "c:/users/asha/uploads/scan.pdf"),
            row("d7", "private", "c:/users/asha/private/papers/lease.pdf"),
            row("d8", "slack:t:c", "slack://t/c/1"),
        ]
    }

    const HOME: &str = "c:/users/asha";

    fn scope(sources: &[&str], files: &[&str]) -> SharedScope {
        SharedScope {
            source_ids: sources.iter().map(|s| s.to_string()).collect(),
            files: files.iter().map(|s| s.to_string()).collect(),
        }
    }

    fn ids(shared: &Shared) -> Vec<&str> {
        shared.documents.iter().map(|d| d.id.as_str()).collect()
    }

    #[test]
    fn only_the_files_of_shared_sources_are_reachable() {
        let rows = library();
        let none = Shared::of(&rows, &HashMap::new(), &SharedScope::default(), Some(HOME));
        assert!(none.documents.is_empty() && none.source_ids.is_empty() && none.files.is_empty());

        let papers = Shared::of(&rows, &HashMap::new(), &scope(&["papers"], &[]), Some(HOME));
        assert_eq!(ids(&papers), ["d2", "d1"]);
        assert!(
            papers.mixed,
            "the source also holds a note and an .env file"
        );

        // Chat uploads and Slack stay out even when a workspace names them.
        let more = scope(&["papers", "chat-uploads:w1", "slack:t:c"], &[]);
        assert_eq!(
            ids(&Shared::of(&rows, &HashMap::new(), &more, Some(HOME))),
            ["d2", "d1"]
        );

        // One file of a source that is not shared: that file alone.
        let single = scope(&[], &["c:/users/asha/private/papers/lease.pdf"]);
        let shared = Shared::of(&rows, &HashMap::new(), &single, Some(HOME));
        assert_eq!(ids(&shared), ["d7"]);
        assert!(shared.source_ids.is_empty(), "its source is not searched");
    }

    #[test]
    fn names_tell_nothing_about_the_rest_of_the_library() {
        let rows = library();
        // "private" holds a folder of the same name; with only "papers"
        // shared, that must not show.
        let shared = Shared::of(&rows, &HashMap::new(), &scope(&["papers"], &[]), Some(HOME));
        let text = list(
            &shared,
            &ListArgs {
                name_contains: None,
                offset: None,
            },
        )
        .text;
        assert!(text.starts_with(UNTRUSTED_NOTICE), "{text}");
        assert!(text.contains("\"folder\":\"papers/ann\""), "{text}");
        for hidden in ["asha", "users", "private", "will", ".env", "note:"] {
            assert!(!text.contains(hidden), "{hidden} in {text}");
        }

        // Folders as another app sees them, by document id.
        let folders = |rows: &[DocumentSourceRow], scope: &SharedScope, home: &str| {
            let shared = Shared::of(rows, &HashMap::new(), scope, Some(home));
            let mut folders: Vec<(String, Option<String>)> = shared
                .documents
                .into_iter()
                .map(|d| (d.id, d.folder))
                .collect();
            folders.sort();
            folders
        };
        let shown = |id: &str, folder: Option<&str>| (id.to_string(), folder.map(String::from));

        // Two files dropped from one folder are a source each, with an internal
        // id: neither id nor the folder is told, nor a single picked file's.
        let dropped = [
            row("d1", "src-81f2", "c:/users/asha/tax/a.pdf"),
            row("d2", "src-93c7", "c:/users/asha/tax/b.pdf"),
            row("d3", "src-other", "c:/users/asha/tax/c.pdf"),
            row("d4", "src-other", "c:/users/asha/tax/d.pdf"),
        ];
        let picked = scope(&["src-81f2", "src-93c7"], &["c:/users/asha/tax/c.pdf"]);
        assert_eq!(
            folders(&dropped, &picked, HOME),
            [shown("d1", None), shown("d2", None), shown("d3", None)]
        );

        // Two folders of one name: the name, never the id that tells them apart in Shodh.
        let twins = [
            row("d1", "src-1", "c:/users/asha/x/papers/a.pdf"),
            row("d2", "src-1", "c:/users/asha/x/papers/b.pdf"),
            row("d3", "src-2", "d:/y/papers/a.pdf"),
            row("d4", "src-2", "d:/y/papers/b.pdf"),
        ];
        assert!(folders(&twins, &scope(&["src-1", "src-2"], &[]), HOME)
            .iter()
            .all(|(_, folder)| folder.as_deref() == Some("papers")));

        // The home folder, one above it, a whole drive and another account's home.
        let home = [
            row("d1", "home", "c:/users/asha/a.pdf"),
            row("d2", "home", "c:/users/asha/tax/2025/b.pdf"),
        ];
        let below = [shown("d1", None), shown("d2", Some("tax/2025"))];
        assert_eq!(folders(&home, &scope(&["home"], &[]), HOME), below);
        let drive = [
            row("d1", "all", "c:/users/asha/a.pdf"),
            row("d2", "all", "c:/users/ravi/tax/b.pdf"),
            row("d3", "all", "c:/work/c.pdf"),
            row("d4", "all", "c:/d.pdf"),
        ];
        let below = [
            shown("d1", None),
            shown("d2", Some("tax")),
            shown("d3", Some("work")),
            shown("d4", None),
        ];
        assert_eq!(folders(&drive, &scope(&["all"], &[]), HOME), below);
        let mac = [
            row("d1", "all", "/Users/Asha/a.pdf"),
            row("d2", "all", "/Users/Asha/Tax/b.pdf"),
            row("d3", "all", "/Users/Ravi/Letters/c.pdf"),
        ];
        let below = [
            shown("d1", None),
            shown("d2", Some("Tax")),
            shown("d3", Some("Letters")),
        ];
        assert_eq!(folders(&mac, &scope(&["all"], &[]), "/Users/Asha"), below);
        // Linux's root account: no other homes beside it.
        let root = [
            row("d1", "root", "/root/a.pdf"),
            row("d2", "root", "/root/tax/b.pdf"),
            row("d3", "data", "/data/c.pdf"),
            row("d4", "data", "/data/d.pdf"),
        ];
        let below = [
            shown("d1", None),
            shown("d2", Some("tax")),
            shown("d3", Some("data")),
            shown("d4", Some("data")),
        ];
        assert_eq!(
            folders(&root, &scope(&["root", "data"], &[]), "/root"),
            below
        );
    }

    #[test]
    fn errors_name_nothing_the_other_app_does_not_have() {
        let texts = [
            search_failure(&ToolError::Unavailable(
                "Tell the user to wait; see Ask.".into(),
            )),
            read_failure(&ReadError::NoPages),
            read_failure(&ReadError::NoSuchPage { page: 9, last: 3 }),
            read_failure(&ReadError::NoText {
                location: "characters 9–9 of 3".into(),
                title: "Will".into(),
            }),
            read_failure(&ReadError::Unreadable {
                file: "will.pdf".into(),
            }),
            read_failure(&ReadError::Tool(ToolError::NotFound(
                "will.pdf is not indexed; use search_documents.".into(),
            ))),
        ]
        .map(|answer| answer.text.to_lowercase());
        assert!(texts[2].contains("pages 1 to 3"), "{}", texts[2]);
        for text in texts {
            for hidden in [
                "range",
                "search_documents",
                "passage",
                "index",
                "ask",
                "will",
            ] {
                assert!(!text.contains(hidden), "{hidden} in {text}");
            }
        }
    }

    #[test]
    fn titles_give_a_name_its_case_and_never_a_path() {
        assert_eq!(
            file_name("c:/p/hnsw paper.pdf", Some("HNSW Paper")),
            "HNSW Paper.pdf"
        );
        assert_eq!(file_name("c:/p/a.pdf", Some("Efficient search")), "a.pdf");
        assert_eq!(
            shown_title("c:/p/a.pdf", Some("Efficient search")).as_deref(),
            Some("Efficient search")
        );
        assert_eq!(shown_title("c:/p/a.pdf", Some("A")), None);
        assert_eq!(
            shown_title("c:/p/a.pdf", Some("C:\\Users\\asha\\a.pdf")),
            None
        );
        assert_eq!(
            shown_title("/home/asha/a.pdf", Some("/home/asha/a.pdf")),
            None
        );
    }

    #[test]
    fn a_long_list_is_paged() {
        let rows: Vec<DocumentSourceRow> = (0..MAX_LISTED + 5)
            .map(|i| row(&format!("d{i:03}"), "s", &format!("c:/s/{i:03}.pdf")))
            .collect();
        let shared = Shared::of(&rows, &HashMap::new(), &scope(&["s"], &[]), Some(HOME));
        let page = |offset| {
            let answer = list(
                &shared,
                &ListArgs {
                    name_contains: None,
                    offset: Some(offset),
                },
            );
            let body = answer.text.split_once('\n').unwrap().1.to_string();
            serde_json::from_str::<Value>(&body).unwrap()
        };
        let first = page(0);
        assert_eq!(first["documents"].as_array().unwrap().len(), MAX_LISTED);
        assert_eq!(first["total"], MAX_LISTED + 5);
        assert_eq!(first["next_offset"], MAX_LISTED);
        let last = page(MAX_LISTED);
        assert_eq!(last["documents"].as_array().unwrap().len(), 5);
        assert!(last["next_offset"].is_null());
        assert_eq!(page(usize::MAX)["documents"], json!([]));
    }

    #[test]
    fn arguments_that_do_not_fit_are_refused_without_being_recorded() {
        let refused = arguments::<ReadArgs>(json!({"document_id": "d", "path": "c:/secret.txt"}))
            .unwrap_err();
        assert_eq!(
            refused.outcome,
            Outcome::Refused("The arguments are not valid.".into())
        );
        assert!(arguments::<ListArgs>(Value::Null).is_ok());
        assert!(arguments::<SearchArgs>(json!({"query": 5})).is_err());
    }
}
