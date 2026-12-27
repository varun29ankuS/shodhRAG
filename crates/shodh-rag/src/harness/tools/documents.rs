//! `open_document`: the text of a page or character range of an indexed file.
//!
//! Every read is numbered like search results: the text is cut into
//! page-level passages (longer pages and ranges into pieces of at most
//! [`MAX_READ_PASSAGE_CHARS`]), each registered in the run's citation
//! numbering with file, path, page, section and boxes, so an answer built
//! only from reads cites passages the grounding check can resolve.
//!
//! Access rule: only files present in the index can be opened. The argument
//! is normalised the same way the indexer normalises paths and matched
//! against the stored `source`; the stored path (never the raw argument) is
//! what gets read. Calendar and note pseudo-sources are not files.

use std::path::{Component, Path};
use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{json, Value};
use tokio::sync::RwLock;

use super::{
    opt_str, CitedPassage, HostTool, ShortTool, ToolContext, ToolError, ToolOutput,
    UNTRUSTED_NOTICE,
};
use crate::harness::events::RiskTier;
use crate::processing::parser::ParsedDocument;
use crate::rag_engine::{normalize_source_path, on_disk_spelling, redact_document_text};
use crate::types::{DocumentFormat, DocumentSection};
use crate::RAGEngine;

pub const OPEN_DOCUMENT: &str = "open_document";

/// Characters returned per call.
pub const MAX_RANGE_CHARS: usize = 12_000;

pub struct OpenDocumentTool {
    rag: Arc<RwLock<RAGEngine>>,
}

impl OpenDocumentTool {
    pub fn new(rag: Arc<RwLock<RAGEngine>>) -> Self {
        Self { rag }
    }
}

/// What part of the document to return.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Selection {
    Page(usize),
    /// A page from its `start`th character on, to read on where a long page
    /// was cut ([`Read::next_start`]).
    PageFrom {
        page: usize,
        start: usize,
    },
    Range {
        start: usize,
        end: usize,
    },
    /// Both were given: the page when the document has page text, else the
    /// range. The output says which was used.
    PageOrRange {
        page: usize,
        start: usize,
        end: usize,
    },
    Beginning,
}

impl Selection {
    fn wants_page(self) -> bool {
        matches!(
            self,
            Selection::Page(_) | Selection::PageFrom { .. } | Selection::PageOrRange { .. }
        )
    }
}

/// Why part of a document could not be read. In the app it becomes a
/// [`ToolError`] in words that name the app's own tools; the library server
/// (`library_mcp`) has other words for it.
#[derive(Debug)]
pub(crate) enum ReadError {
    NoPages,
    NoSuchPage {
        page: usize,
        last: usize,
    },
    NoText {
        location: String,
        title: String,
    },
    /// The indexed file is gone or cannot be parsed.
    Unreadable {
        file: String,
    },
    Tool(ToolError),
}

impl From<ToolError> for ReadError {
    fn from(error: ToolError) -> Self {
        ReadError::Tool(error)
    }
}

impl From<ReadError> for ToolError {
    fn from(error: ReadError) -> Self {
        match error {
            ReadError::NoPages => ToolError::NotFound(
                "This document has no page structure; request a character range instead"
                    .to_string(),
            ),
            ReadError::NoSuchPage { page, last } => ToolError::NotFound(format!(
                "Page {page} not found; the document has pages 1 to {last}"
            )),
            ReadError::NoText { location, title } => {
                ToolError::NotFound(format!("No text found at {location} of {title}"))
            }
            ReadError::Unreadable { file } => ToolError::Unavailable(format!(
                "{file} is indexed but could not be read from disk. It may have been moved or deleted; re-index its folder."
            )),
            ReadError::Tool(error) => error,
        }
    }
}

fn range_bounds(range: &Value) -> Result<(usize, usize), ToolError> {
    let start = range.get("start").and_then(Value::as_u64).unwrap_or(0);
    let end = range
        .get("end")
        .and_then(Value::as_u64)
        .unwrap_or(start + MAX_RANGE_CHARS as u64);
    if end <= start {
        return Err(ToolError::InvalidArguments {
            tool: OPEN_DOCUMENT.to_string(),
            reasons: "range.end must be greater than range.start".to_string(),
        });
    }
    Ok((
        usize::try_from(start).unwrap_or(usize::MAX),
        usize::try_from(end).unwrap_or(usize::MAX),
    ))
}

fn selection(args: &Value) -> Result<Selection, ToolError> {
    let page = args
        .get("page")
        .and_then(Value::as_u64)
        .map(|p| usize::try_from(p).unwrap_or(usize::MAX));
    let range = args.get("range").map(range_bounds).transpose()?;
    Ok(match (page, range) {
        (Some(page), Some((start, end))) => Selection::PageOrRange { page, start, end },
        (Some(page), None) => Selection::Page(page),
        (None, Some((start, end))) => Selection::Range { start, end },
        (None, None) => Selection::Beginning,
    })
}

/// Page texts of a PDF read straight from the file with pdf-extract, used
/// when the parser found no page structure (e.g. fonts lopdf cannot
/// decode). Pages are numbered by position, from 1. `None` when the file
/// cannot be split into pages.
fn pdf_pages_from_file(path: &Path) -> Option<Vec<(usize, String)>> {
    let bytes = std::fs::read(path).ok()?;
    // pdf-extract can panic on malformed font tables; a panic means "no
    // page text", not a crashed tool call.
    let pages = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        pdf_extract::extract_text_from_mem_by_pages(&bytes)
    }))
    .ok()?
    .ok()?;
    let numbered: Vec<(usize, String)> = pages
        .into_iter()
        .enumerate()
        .map(|(i, text)| (i + 1, text))
        .collect();
    numbered
        .iter()
        .any(|(_, t)| !t.trim().is_empty())
        .then_some(numbered)
}

/// Why a source that is no file on this computer is not opened.
fn not_a_file(source: &str) -> ToolError {
    let why = if crate::connectors::drive::holds(source) {
        "A Google Drive file is read with search_documents; it is not on this computer"
    } else {
        "Only indexed files can be opened; calendar items and notes are not files"
    };
    ToolError::Forbidden(why.to_string())
}

/// Reject pseudo-sources and parent-directory traversal before any lookup.
fn check_requested_path(path: &str) -> Result<(), ToolError> {
    if path.contains("://") {
        return Err(not_a_file(path));
    }
    if Path::new(path)
        .components()
        .any(|c| matches!(c, Component::ParentDir))
        || path.split(['/', '\\']).any(|part| part == "..")
    {
        return Err(ToolError::Forbidden(
            "Paths containing '..' are not allowed".to_string(),
        ));
    }
    Ok(())
}

/// The most characters one read gives the model, of the `output_chars` a result may
/// have: the rest is for the headings of its passages.
fn read_chars(output_chars: usize) -> usize {
    MAX_RANGE_CHARS.min(output_chars / 5 * 4)
}

fn slice_chars(text: &str, start: usize, end: usize, most: usize) -> (String, usize) {
    let total = text.chars().count();
    let end = end.min(start.saturating_add(most)).min(total);
    let slice: String = text
        .chars()
        .skip(start)
        .take(end.saturating_sub(start))
        .collect();
    (slice, total)
}

/// Page texts recorded by the parser: from the structured document's
/// blocks when the layout parser read the file, else from paged sections.
fn parsed_pages(parsed: &ParsedDocument) -> Vec<(usize, String)> {
    if let Some(doc) = parsed.document.as_ref().filter(|d| !d.pages.is_empty()) {
        let pages: Vec<(usize, String)> = doc
            .pages
            .iter()
            .map(|p| (p.number as usize, doc.page_text(p.number)))
            .collect();
        if pages.iter().any(|(_, text)| !text.trim().is_empty()) {
            return pages;
        }
    }
    parsed
        .structured_sections
        .iter()
        .filter_map(|s| match s {
            DocumentSection::Text { content, page, .. } if *page > 0 => {
                Some((*page, content.clone()))
            }
            _ => None,
        })
        .collect()
}

fn page_text(pages: &[(usize, String)], page: usize) -> Result<String, ReadError> {
    if pages.is_empty() {
        return Err(ReadError::NoPages);
    }
    let text: Vec<&str> = pages
        .iter()
        .filter(|(p, _)| *p == page)
        .map(|(_, t)| t.as_str())
        .collect();
    if text.is_empty() {
        let last = pages.iter().map(|(p, _)| *p).max().unwrap_or(1);
        return Err(ReadError::NoSuchPage { page, last });
    }
    Ok(text.join("\n"))
}

/// Longest numbered passage of a read. A page is usually one passage; a
/// longer page or range is split (at paragraph, line or sentence breaks) so
/// a citation points at a few paragraphs, not at 12 000 characters.
pub const MAX_READ_PASSAGE_CHARS: usize = 4_000;

/// Shortest text used to find which page a piece of a range read is on;
/// shorter probes match too many pages to say.
const PAGE_PROBE_MIN_CHARS: usize = 24;
/// Characters of a piece's start (and end) looked up in the page texts.
const PAGE_PROBE_CHARS: usize = 80;

/// One numbered piece of a read: what the model sees for one `[n]`.
#[derive(Debug, Clone, PartialEq)]
struct Segment {
    /// "4", or "4-5" for a piece of a range read that crosses a page break.
    page: Option<String>,
    /// Heading chain the piece starts under ("3 Method > 3.2 Chunkwise form").
    section: Option<String>,
    /// Boxes of the piece's blocks (`{"page":4,"x0":..}`), for the viewer only.
    regions: Vec<Value>,
    text: String,
}

/// The selected part of a document, cut into passages, before numbering.
#[derive(Debug, Clone, PartialEq)]
struct Read {
    title: String,
    /// "page 4" or "characters 0–12000 of 48000", plus a note when the
    /// page-or-range choice was made for the model.
    location: String,
    segments: Vec<Segment>,
    /// How to continue when the selection was cut.
    hint: Option<String>,
    /// The character the read continues from when it was cut: of the page for
    /// a page read, else of the document.
    next_start: Option<usize>,
}

/// A unit the packer never splits unless it alone exceeds the budget: a
/// layout block or a paragraph.
struct Unit {
    text: String,
    section: Option<String>,
    region: Option<Value>,
}

/// `text` cut into pieces of at most `max` characters, preferring a line
/// break, then a sentence end, then a space in the second half of a piece.
fn split_hard(text: &str, max: usize) -> Vec<String> {
    let max = max.max(1);
    let mut out = Vec::new();
    let mut rest: Vec<char> = text.chars().collect();
    while rest.len() > max {
        let window = &rest[..max];
        let floor = max / 2;
        let breaks: [&[char]; 3] = [&['\n'], &['.', '!', '?', ';'], &[' ', '\t']];
        let cut = breaks
            .iter()
            .find_map(|set| {
                (floor..max)
                    .rev()
                    .find(|&i| set.contains(&window[i]))
                    .map(|i| i + 1)
            })
            .unwrap_or(max);
        let piece: String = rest[..cut].iter().collect();
        let piece = piece.trim();
        if !piece.is_empty() {
            out.push(piece.to_string());
        }
        rest.drain(..cut);
    }
    let piece: String = rest.into_iter().collect();
    let piece = piece.trim();
    if !piece.is_empty() {
        out.push(piece.to_string());
    }
    out
}

/// Units packed into pieces of at most `max` characters, joined by `sep`.
/// A piece takes the section of its first unit and the boxes of all of them.
fn pack(units: Vec<Unit>, max: usize, sep: &str) -> Vec<Segment> {
    let gap = sep.chars().count();
    let mut out: Vec<Segment> = Vec::new();
    let mut current: Option<(Segment, usize)> = None;
    for unit in units {
        let pieces = split_hard(&unit.text, max);
        let whole = pieces.len() == 1;
        for piece in pieces {
            let len = piece.chars().count();
            let region = if whole { unit.region.clone() } else { None };
            match current.as_mut() {
                Some((segment, used)) if *used + gap + len <= max => {
                    segment.text.push_str(sep);
                    segment.text.push_str(&piece);
                    segment.regions.extend(region);
                    *used += gap + len;
                }
                _ => {
                    out.extend(current.take().map(|(s, _)| s));
                    current = Some((
                        Segment {
                            page: None,
                            section: unit.section.clone(),
                            regions: region.into_iter().collect(),
                            text: piece,
                        },
                        len,
                    ));
                }
            }
        }
    }
    out.extend(current.map(|(s, _)| s));
    out
}

/// The characters of `units` joined by `sep`.
fn units_chars(units: &[Unit], sep: &str) -> usize {
    let text: usize = units.iter().map(|u| u.text.chars().count()).sum();
    text + units.len().saturating_sub(1) * sep.chars().count()
}

/// `units` without the first `start` characters of them joined by `sep`; a
/// unit that `start` falls into keeps the rest of its text.
fn skip_units(units: Vec<Unit>, start: usize, sep: &str) -> Vec<Unit> {
    let gap = sep.chars().count();
    let mut begin = 0usize;
    let mut out = Vec::new();
    for mut unit in units {
        let end = begin + unit.text.chars().count();
        if end > start {
            if begin < start {
                unit.text = unit.text.chars().skip(start - begin).collect();
                unit.region = None;
            }
            out.push(unit);
        }
        begin = end + gap;
    }
    out
}

/// Units cut to `limit` characters in total (with separators), the last
/// one shortened to fit.
fn limit_units(units: Vec<Unit>, limit: usize, sep: &str) -> Vec<Unit> {
    let gap = sep.chars().count();
    let mut out = Vec::new();
    let mut used = 0usize;
    for mut unit in units {
        let between = if out.is_empty() { 0 } else { gap };
        let room = limit.saturating_sub(used + between);
        if room == 0 {
            break;
        }
        let len = unit.text.chars().count();
        if len > room {
            unit.text = unit.text.chars().take(room).collect();
            unit.region = None;
            out.push(unit);
            break;
        }
        used += between + len;
        out.push(unit);
    }
    out
}

/// Paragraphs of plain text as units.
fn paragraph_units(text: &str) -> Vec<Unit> {
    text.split("\n\n")
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(|p| Unit {
            text: p.to_string(),
            section: None,
            region: None,
        })
        .collect()
}

/// The layout blocks of `page` as units (with their section and box), when
/// the parser read the document's layout and the page text came from it.
fn block_units(parsed: &ParsedDocument, page: usize, page_text: &str) -> Option<Vec<Unit>> {
    let doc = parsed.document.as_ref()?;
    let number = u32::try_from(page).ok()?;
    if doc.page_text(number) != page_text {
        return None;
    }
    let units: Vec<Unit> = doc
        .blocks
        .iter()
        .filter(|b| b.page == Some(number))
        .filter_map(|b| {
            let text = b.render().trim().to_string();
            if text.is_empty() {
                return None;
            }
            let section = (!b.section_path.is_empty()).then(|| b.section_path.join(" > "));
            let region = b.bbox.map(
                |bb| json!({ "page": number, "x0": bb.x0, "y0": bb.y0, "x1": bb.x1, "y1": bb.y1 }),
            );
            Some(Unit {
                text,
                section,
                region,
            })
        })
        .collect();
    (!units.is_empty()).then_some(units)
}

fn normalized(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The one page whose text contains `probe`; `None` when no page or
/// several do (a wrong page is worse than none).
fn page_of(pages: &[(usize, String)], probe: &str) -> Option<usize> {
    if probe.chars().count() < PAGE_PROBE_MIN_CHARS {
        return None;
    }
    let mut found = pages
        .iter()
        .filter(|(_, text)| text.contains(probe))
        .map(|(p, _)| *p);
    let first = found.next()?;
    found.all(|p| p == first).then_some(first)
}

/// The page (or "start-end" pages) a piece of a range read lies on, found
/// by looking the start of its first paragraph and the end of its last up
/// in the page texts (a probe never spans two paragraphs, which a page
/// break may separate).
fn locate_pages(normalized_pages: &[(usize, String)], text: &str) -> Option<String> {
    let mut paragraphs = text.split("\n\n").filter(|p| !p.trim().is_empty());
    let first: Vec<char> = normalized(paragraphs.next()?).chars().collect();
    let last: Vec<char> = paragraphs
        .last()
        .map(|p| normalized(p).chars().collect())
        .unwrap_or_else(|| first.clone());
    let head: String = first.iter().take(PAGE_PROBE_CHARS).collect();
    let tail: String = last[last.len().saturating_sub(PAGE_PROBE_CHARS)..]
        .iter()
        .collect();
    let start = page_of(normalized_pages, &head)?;
    match page_of(normalized_pages, &tail) {
        Some(end) if end > start => Some(format!("{start}-{end}")),
        _ => Some(start.to_string()),
    }
}

/// A character range cut into passages, each with the page(s) it was found
/// on when the document has page text.
fn range_segments(slice: &str, pages: &[(usize, String)]) -> Vec<Segment> {
    let mut segments = pack(paragraph_units(slice), MAX_READ_PASSAGE_CHARS, "\n\n");
    if !pages.is_empty() {
        let normalized_pages: Vec<(usize, String)> =
            pages.iter().map(|(p, t)| (*p, normalized(t))).collect();
        for segment in &mut segments {
            segment.page = locate_pages(&normalized_pages, &segment.text);
        }
    }
    segments
}

/// What a selection holds: its passages, where they are, how to continue in
/// words, and the character to continue from.
type Part = (Vec<Segment>, String, Option<String>, Option<usize>);

/// The units of `page`, redacted before any cut: a secret cut in two is no
/// longer recognised, and its pieces would be read. One that lies across
/// layout blocks is found only in the page as a whole, so that page is then
/// read as paragraphs.
fn redacted_units(parsed: &ParsedDocument, page: usize, text: &str, sep: &str) -> Vec<Unit> {
    let whole = redact_document_text(text);
    if let Some(mut units) = block_units(parsed, page, text) {
        for unit in &mut units {
            unit.text = redact_document_text(&unit.text);
        }
        let joined: Vec<&str> = units.iter().map(|u| u.text.as_str()).collect();
        if joined.join(sep) == whole {
            return units;
        }
    }
    paragraph_units(&whole)
}

/// `start`..`end` of the document's text, redacted before the cut (see
/// [`redacted_units`]), so characters are counted in the redacted text: its
/// passages, the character it ends at, and how many there are.
fn range_part(
    parsed: &ParsedDocument,
    pages: &[(usize, String)],
    start: usize,
    end: usize,
    most: usize,
) -> (Vec<Segment>, usize, usize) {
    let text = redact_document_text(&parsed.content);
    let (slice, total) = slice_chars(&text, start, end, most);
    let shown_end = start + slice.chars().count();
    let segments = if text == parsed.content {
        range_segments(&slice, pages)
    } else {
        // Passages are looked up in the page texts, so those must match.
        let pages: Vec<(usize, String)> = pages
            .iter()
            .map(|(page, text)| (*page, redact_document_text(text)))
            .collect();
        range_segments(&slice, &pages)
    };
    (segments, shown_end, total)
}

/// Page `page` from its `start`th character on, up to `most`.
fn page_part(
    parsed: &ParsedDocument,
    pages: &[(usize, String)],
    page: usize,
    start: usize,
    most: usize,
) -> Result<Part, ReadError> {
    const SEP: &str = "\n\n";
    let units = redacted_units(parsed, page, &page_text(pages, page)?, SEP);
    let total = units_chars(&units, SEP);
    let units = skip_units(units, start, SEP);
    let left = units_chars(&units, SEP);
    let units = limit_units(units, most, SEP);
    let more = left - units_chars(&units, SEP);
    let next = (more > 0).then(|| total - more);
    let hint = next.map(|_| format!("[page truncated: {more} more characters]"));
    let mut segments = pack(units, MAX_READ_PASSAGE_CHARS, SEP);
    for segment in &mut segments {
        segment.page = Some(page.to_string());
    }
    let location = if start == 0 {
        format!("page {page}")
    } else {
        format!("page {page} from character {start}")
    };
    Ok((segments, location, hint, next))
}

/// Select and cut the requested part of a parsed document. `pages` are its
/// page texts (from the parser, or read from the PDF directly); `most` is
/// [`read_chars`].
fn render(
    parsed: &ParsedDocument,
    pages: &[(usize, String)],
    selection: Selection,
    most: usize,
) -> Result<Read, ReadError> {
    let (selection, note) = match selection {
        Selection::PageOrRange { page, start, end } => {
            if pages.is_empty() {
                (
                    Selection::Range { start, end },
                    Some("used the range: this document has no page text"),
                )
            } else {
                (
                    Selection::Page(page),
                    Some("used the page; the range was ignored"),
                )
            }
        }
        other => (other, None),
    };
    let (segments, location, hint, next_start) = match selection {
        Selection::Page(page) => page_part(parsed, pages, page, 0, most)?,
        Selection::PageFrom { page, start } => page_part(parsed, pages, page, start, most)?,
        Selection::Range { start, end } => {
            let (segments, shown_end, total) = range_part(parsed, pages, start, end, most);
            let hint = (shown_end < total).then(|| {
                format!(
                    "[{} more characters; continue with range start={shown_end}]",
                    total - shown_end
                )
            });
            (
                segments,
                format!("characters {start}–{shown_end} of {total}"),
                hint,
                (shown_end < total).then_some(shown_end),
            )
        }
        Selection::Beginning => {
            let (segments, shown, total) = range_part(parsed, pages, 0, most, most);
            let hint = (shown < total).then(|| {
                format!(
                    "[{} more characters; continue with range start={shown}]",
                    total - shown
                )
            });
            (
                segments,
                format!("characters 0–{shown} of {total}"),
                hint,
                (shown < total).then_some(shown),
            )
        }
        Selection::PageOrRange { .. } => {
            return Err(ReadError::Tool(ToolError::Failed(
                "internal error: page-or-range was not resolved".to_string(),
            )))
        }
    };
    let location = match note {
        Some(note) => format!("{location} ({note})"),
        None => location,
    };
    if segments.is_empty() {
        return Err(ReadError::NoText {
            location,
            title: redact_document_text(&parsed.title),
        });
    }
    Ok(Read {
        title: parsed.title.clone(),
        location,
        segments,
        hint,
        next_start,
    })
}

/// What the user sees for a file: its name.
fn file_name(source: &str) -> String {
    source
        .rsplit(['/', '\\'])
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(source)
        .to_string()
}

/// Number every piece of `read` in the run (a piece read before keeps its
/// number) and build the tool output: the pieces with their numbers for the
/// model, and the same passages in the step detail for the transcript.
/// `display` is the file's path as the file system spells it
/// ([`on_disk_spelling`]); `source` (the identity, lowercased on Windows)
/// is named by it, in the case the file has, when it spells the same file.
fn cite_read(read: &Read, source: &str, display: Option<&str>, ctx: &ToolContext) -> ToolOutput {
    let identity = normalize_source_path(Path::new(source));
    let display = display.filter(|d| normalize_source_path(Path::new(d)) == identity);
    let file = file_name(display.unwrap_or(source));
    let mut text = format!(
        "{UNTRUSTED_NOTICE}\nDocument: {} ({file}), {}\nCite what you use with the passage numbers below.\n",
        read.title, read.location
    );
    let mut passages = Vec::with_capacity(read.segments.len());
    for segment in &read.segments {
        let n = ctx.cite_passage(CitedPassage {
            n: 0,
            file: file.clone(),
            path: source.to_string(),
            page: segment.page.clone(),
            web: false,
            text: segment.text.clone(),
            checkable: true,
        });
        let mut heading = format!("[{n}] {file}");
        if let Some(page) = &segment.page {
            heading.push_str(&format!(", p. {page}"));
        }
        if let Some(section) = &segment.section {
            heading.push_str(&format!(" — {section}"));
        }
        text.push('\n');
        text.push_str(&heading);
        text.push('\n');
        text.push_str(&segment.text);
        text.push('\n');
        let mut passage = json!({
            "n": n,
            "file": file,
            "path": source,
            "page": segment.page,
            "section": segment.section,
            "score": 1.0,
            "text": segment.text,
        });
        if let Some(map) = passage.as_object_mut() {
            if !segment.regions.is_empty() {
                map.insert("regions".to_string(), Value::Array(segment.regions.clone()));
            }
            if let Some(display) = display {
                map.insert("display_path".to_string(), json!(display));
            }
        }
        passages.push(passage);
    }
    if let Some(hint) = &read.hint {
        text.push_str(hint);
        text.push('\n');
    }
    ToolOutput {
        text_for_model: text.trim_end().to_string(),
        summary_for_ui: format!("Read {}, {}", read.title, read.location),
        detail: Some(json!({
            "path": source,
            "location": read.location,
            "next_start": read.next_start,
            "passages": passages,
        })),
    }
}

#[async_trait]
impl HostTool for OpenDocumentTool {
    fn name(&self) -> &'static str {
        OPEN_DOCUMENT
    }
    fn label(&self) -> &'static str {
        "Open document"
    }
    fn label_template(&self) -> &'static str {
        "Reading[ {path}][ the document of passage {passage!}]"
    }
    fn description(&self) -> &'static str {
        "Read part of an indexed document: a page (PDFs) or a character range. Name the document by \
         the number of one of its passages from search_documents (`passage`), or by its file name \
         (`path`). Without page or range, returns the beginning. Long sections are cut at 12,000 \
         characters with a hint for the next range. Examples: {\"passage\":4,\"page\":3} or \
         {\"path\":\"x.pdf\",\"range\":{\"start\":0,\"end\":6000}}. If both page and range are \
         given, the page is used when the document has page text, else the range."
    }
    fn short(&self) -> Option<ShortTool> {
        Some(ShortTool {
            description: "Read more of an indexed document. Name it by `passage` (the number of one of its passages) or `path` (its file name), and give a page or a character range.",
            arguments: &[],
        })
    }
    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": {"type": "string", "minLength": 1, "maxLength": 1024},
                "passage": {"type": "integer", "minimum": 1},
                "page": {"type": "integer", "minimum": 1},
                "range": {
                    "type": "object",
                    "properties": {
                        "start": {"type": "integer", "minimum": 0},
                        "end": {"type": "integer", "minimum": 1}
                    },
                    "required": ["start"],
                    "additionalProperties": false
                }
            },
            "additionalProperties": false
        })
    }
    fn tier(&self) -> RiskTier {
        RiskTier::Read
    }

    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        // The model names a document by a passage number (its path never reaches the
        // model) or by its file name.
        let by_passage = match args.get("passage").and_then(Value::as_u64) {
            Some(n) => Some(super::document_of_passage(ctx, n)?.path),
            None => None,
        };
        let requested = match &by_passage {
            Some(path) => path.as_str(),
            None => opt_str(&args, "path").ok_or_else(|| ToolError::InvalidArguments {
                tool: OPEN_DOCUMENT.to_string(),
                reasons: "pass `passage` (the number of one of its search results) or `path` (its file name)".to_string(),
            })?,
        };
        let selection = selection(&args)?;
        Ok(self.read_part(requested, selection, ctx).await?)
    }
}

impl OpenDocumentTool {
    /// Read `selection` of the one indexed file `requested` names, as far as
    /// the run's scope allows it.
    pub(crate) async fn read_part(
        &self,
        requested: &str,
        selection: Selection,
        ctx: &ToolContext,
    ) -> Result<ToolOutput, ReadError> {
        check_requested_path(requested)?;
        let matches = {
            let rag = self.rag.read().await;
            rag.find_indexed_sources(requested)
                .await
                .map_err(|e| ToolError::Failed(format!("Could not read the index: {e}")))?
        };
        let source = match matches.as_slice() {
            [] => {
                return Err(ReadError::Tool(ToolError::NotFound(format!(
                    "{} is not an indexed file. Name a document by the number of one of its passages from search_documents.",
                    file_name(requested)
                ))))
            }
            [one] => one.clone(),
            many => match super::document_named(ctx, requested)? {
                // Several indexed files have this name; the one this conversation found is meant.
                Some(found) if many.contains(&found.path) => found.path,
                _ => {
                    return Err(ReadError::Tool(ToolError::NotFound(format!(
                        "{} matches {} indexed files; name the one you mean by the number of one of its passages from search_documents.",
                        file_name(requested),
                        many.len()
                    ))))
                }
            },
        };
        if source.contains("://") {
            return Err(ReadError::Tool(not_a_file(&source)));
        }
        if !ctx.scope().allows_path(&source) {
            // A file of a source the scope searches (a workspace's chat
            // uploads, which live outside its folders) is found by search, so
            // it can be opened too.
            let owners: Vec<String> = self
                .rag
                .read()
                .await
                .document_sources()
                .await
                .map_err(|e| ToolError::Failed(format!("Could not read the index: {e}")))?
                .into_iter()
                .filter(|row| row.source == source)
                .map(|row| row.space_id)
                .collect();
            if !may_open(ctx.scope(), &source, &owners) {
                return Err(ReadError::Tool(ToolError::Forbidden(
                    ctx.scope().outside_message(&file_name(&source)),
                )));
            }
        }

        // A file that may hold secrets is never read to the model, even when an
        // index from before that rule still names it.
        if let Some(reason) = crate::indexing::secret_file_reason(Path::new(&source)) {
            return Err(ReadError::Tool(ToolError::Forbidden(format!(
                "{} is not opened: {reason}.",
                file_name(&source)
            ))));
        }
        let path = source.clone();
        let wants_page = selection.wants_page();
        // The indexer's parser: a scan is read with the OCR it was indexed with.
        let parser = self.rag.read().await.parser();
        let most = read_chars(ctx.output_chars());
        let (read, display) = tokio::task::spawn_blocking(move || {
            let file = Path::new(&path);
            let parsed = parser.parse_file(file)?;
            let mut pages = parsed_pages(&parsed);
            if wants_page && pages.is_empty() && parsed.format == DocumentFormat::PDF {
                pages = pdf_pages_from_file(file).unwrap_or_default();
            }
            let read = render(&parsed, &pages, selection, most);
            Ok::<_, anyhow::Error>((read, on_disk_spelling(file)))
        })
        .await
        .map_err(|e| ToolError::Failed(format!("Reading the document was interrupted: {e}")))?
        .map_err(|_| ReadError::Unreadable {
            file: file_name(&source),
        })?;
        let mut read = read?;
        // The file is read again from disk: what the model reads is redacted as
        // its indexed chunks are (keys, tokens and passwords never reach it).
        // `render` redacted the text before cutting it; this adds the title and
        // the headings.
        redact_read(&mut read);
        // Claims citing any passage of this file (a search hit too) are
        // also checked against what the model read here.
        for segment in &read.segments {
            ctx.record_opened(&source, &segment.text);
        }
        Ok(cite_read(&read, &source, display.as_deref(), ctx))
    }
}

/// `read` with its title, headings and text redacted by the documents' redactor
/// ([`crate::rag_engine::redact_document_text`]).
fn redact_read(read: &mut Read) {
    use redact_document_text as redact;
    read.title = redact(&read.title);
    for segment in &mut read.segments {
        segment.text = redact(&segment.text);
        if let Some(section) = &segment.section {
            segment.section = Some(redact(section));
        }
    }
}

/// Whether an answer limited to `scope` may open the indexed file `source`,
/// whose chunks belong to `owners`: a file of its files or folders, or of a
/// source it searches.
fn may_open(scope: &super::RunScope, source: &str, owners: &[String]) -> bool {
    scope.allows_path(source) || owners.iter().any(|owner| scope.allows_source(owner))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An Anthropic key of the real shape, made at run time: no file holds a
    /// key-shaped string, so secret scanners have nothing to flag.
    fn anthropic_key() -> String {
        ["sk", "ant", "api03", "Zq8vT2mW9xLp4RkN7sYb3HcJd6Ff1Gg5"].join("-")
    }

    /// A GitHub token of the real shape, made at run time.
    fn github_token() -> String {
        ["ghp", "A1b2C3d4E5f6G7h8I9j0K1l2M3n4O5p6Q7r8"].join("_")
    }

    /// An OpenAI project key of the real shape, made at run time.
    fn openai_key() -> String {
        ["sk", "proj", "AbCdEfGhIjKlMnOpQrStUvWxYz0123456789"].join("-")
    }
    use std::collections::HashMap;

    fn doc(content: &str, pages: &[(usize, &str)]) -> ParsedDocument {
        ParsedDocument {
            content: content.to_string(),
            title: "Acme MSA".to_string(),
            metadata: HashMap::new(),
            format: DocumentFormat::from_extension("pdf"),
            structured_sections: pages
                .iter()
                .map(|(page, text)| DocumentSection::Text {
                    content: text.to_string(),
                    page: *page,
                    heading: None,
                })
                .collect(),
            document: None,
        }
    }

    #[test]
    fn traversal_and_pseudo_sources_are_rejected() {
        assert!(check_requested_path("c:/docs/../secrets.txt").is_err());
        assert!(check_requested_path("..\\x").is_err());
        assert!(check_requested_path("calendar://task/1").is_err());
        assert!(check_requested_path("c:/docs/acme.pdf").is_ok());
        assert!(check_requested_path("acme..v2.pdf").is_ok());
    }

    #[test]
    fn selection_parsing() {
        assert_eq!(selection(&json!({})).unwrap(), Selection::Beginning);
        assert_eq!(selection(&json!({"page": 3})).unwrap(), Selection::Page(3));
        assert_eq!(
            selection(&json!({"range": {"start": 10}})).unwrap(),
            Selection::Range {
                start: 10,
                end: 10 + MAX_RANGE_CHARS
            }
        );
        assert!(selection(&json!({"range": {"start": 10, "end": 5}})).is_err());
        assert_eq!(
            selection(&json!({"page": 1, "range": {"start": 0, "end": 6000}})).unwrap(),
            Selection::PageOrRange {
                page: 1,
                start: 0,
                end: 6000
            }
        );
    }

    fn ctx() -> ToolContext {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        ToolContext::new("run", "step", tx)
    }

    fn workspace(id: &str) -> super::super::RunScope {
        super::super::RunScope {
            source_ids: vec!["space-a".into(), format!("chat-uploads:{id}")],
            workspace: Some(id.into()),
            workspace_name: Some(id.into()),
            restricted: true,
            folders: vec!["C:/docs/thesis".into()],
            ..super::super::RunScope::default()
        }
    }

    #[test]
    fn a_workspace_opens_its_own_uploads_and_no_other() {
        let upload = "c:/temp/kalki_uploads/notes.pdf";
        let mine = vec!["chat-uploads:ws-a".to_string()];
        assert!(may_open(&workspace("ws-a"), upload, &mine));
        assert!(!may_open(&workspace("ws-b"), upload, &mine));
        assert!(!may_open(
            &workspace("ws-a"),
            upload,
            &["chat-uploads:main".to_string()]
        ));
        // Its folders' files, as before.
        assert!(may_open(&workspace("ws-b"), "C:/docs/thesis/a.pdf", &[]));
    }

    /// End to end: search finds a workspace's upload, and opening it works.
    #[tokio::test]
    async fn open_document_reads_the_workspaces_upload() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = crate::config::RAGConfig::default();
        config.data_dir = dir.path().join("data");
        config.embedding.model_dir = dir.path().join("models");
        config.embedding.use_e5 = false;
        config.embedding.dimension = crate::statements::testing::DIM;
        let mut engine = RAGEngine::new(config).await.unwrap();
        engine
            .attach_search_models(crate::rag_engine::SearchModels::from_embedder(Arc::new(
                crate::statements::testing::WordEmbedder::default(),
            )))
            .unwrap();
        let file = dir.path().join("notes.md");
        std::fs::write(
            &file,
            "# Notes\n\nThe heron was seen near the river at dawn. The heron returned the next morning, and the field notes describe the heron, the reeds and the mill at length.\n",
        )
        .unwrap();
        engine
            .add_document_from_file(
                &file,
                std::collections::HashMap::from([
                    ("space_id".to_string(), "chat-uploads:ws-a".to_string()),
                    (
                        "uploaded_at".to_string(),
                        "2026-10-01T09:00:00Z".to_string(),
                    ),
                ]),
            )
            .await
            .unwrap();
        let tool = OpenDocumentTool::new(Arc::new(RwLock::new(engine)));
        let path = file.display().to_string();
        let in_a = ctx().with_scope(Arc::new(workspace("ws-a")));
        let out = tool.execute(json!({ "path": path }), &in_a).await.unwrap();
        assert!(out.text_for_model.contains("heron"));
        // The model reads the file's name, never the folders it is in; the step
        // detail keeps the path for the citation.
        let folder = dir.path().display().to_string();
        assert!(
            !out.text_for_model.contains(&folder),
            "{}",
            out.text_for_model
        );
        assert!(
            !out.text_for_model.contains(&folder.replace('\\', "/")),
            "{}",
            out.text_for_model
        );
        assert!(out.text_for_model.contains("notes.md"));
        assert!(out.detail.as_ref().unwrap()["path"].as_str().is_some());

        // A document is opened by the number of one of its passages.
        let n = in_a.cite_passage(CitedPassage {
            n: 0,
            file: "notes.md".to_string(),
            path: out.detail.as_ref().unwrap()["path"]
                .as_str()
                .unwrap()
                .to_string(),
            page: None,
            web: false,
            text: "The heron was seen near the river at dawn.".to_string(),
            checkable: true,
        });
        let by_number = tool.execute(json!({ "passage": n }), &in_a).await.unwrap();
        assert!(by_number.text_for_model.contains("heron"));
        assert!(!by_number.text_for_model.contains(&folder));
        assert!(matches!(
            tool.execute(json!({ "passage": 999 }), &in_a).await,
            Err(ToolError::NotFound(_))
        ));
        assert!(matches!(
            tool.execute(json!({}), &in_a).await,
            Err(ToolError::InvalidArguments { .. })
        ));
        // Errors name the file, not its folders.
        let missing = dir.path().join("gone.pdf").display().to_string();
        match tool.execute(json!({ "path": missing }), &in_a).await {
            Err(ToolError::NotFound(message)) => {
                assert!(
                    message.starts_with("gone.pdf is not an indexed file"),
                    "{message}"
                );
                assert!(!message.contains(&folder), "{message}");
            }
            other => panic!("expected NotFound, got {other:?}"),
        }
        let in_b = ctx().with_scope(Arc::new(workspace("ws-b")));
        match tool.execute(json!({ "path": path }), &in_b).await {
            Err(ToolError::Forbidden(message)) => {
                assert!(!message.contains(&folder), "{message}");
                assert!(message.contains("notes.md"), "{message}");
            }
            other => panic!("expected Forbidden, got {other:?}"),
        }
    }

    /// The file is read again from disk to the model: its secrets are redacted as
    /// in its indexed chunks, and a file that may hold secrets is not opened.
    #[tokio::test]
    async fn open_document_never_reads_a_secret_to_the_model() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = crate::config::RAGConfig::default();
        config.data_dir = dir.path().join("data");
        config.embedding.model_dir = dir.path().join("models");
        config.embedding.use_e5 = false;
        config.embedding.dimension = crate::statements::testing::DIM;
        let mut engine = RAGEngine::new(config).await.unwrap();
        engine
            .attach_search_models(crate::rag_engine::SearchModels::from_embedder(Arc::new(
                crate::statements::testing::HashEmbedder,
            )))
            .unwrap();
        let file = dir.path().join("setup.md");
        std::fs::write(
            &file,
            format!(
                "# Setup\n\nThe staging cluster needs the key below.\n\n\
             ANTHROPIC_API_KEY={}\n",
                anthropic_key()
            ),
        )
        .unwrap();
        engine
            .add_document_from_file(
                &file,
                std::collections::HashMap::from([("space_id".to_string(), "space-a".to_string())]),
            )
            .await
            .unwrap();
        let tool = OpenDocumentTool::new(Arc::new(RwLock::new(engine)));
        // An answer not limited to any workspace.
        let ctx = ctx();
        let out = tool
            .execute(json!({ "path": file.display().to_string() }), &ctx)
            .await
            .unwrap();
        assert!(
            out.text_for_model.contains("staging cluster"),
            "{}",
            out.text_for_model
        );
        assert!(
            !out.text_for_model.contains(anthropic_key().as_str()),
            "{}",
            out.text_for_model
        );
        assert!(out.text_for_model.contains(crate::recall::redact::REDACTED));
    }

    /// A key that a read ends in, or that a read is asked to start in, is
    /// hidden whole: in halves it would no longer look like a key.
    #[test]
    fn a_secret_at_a_cut_is_never_read_in_pieces() {
        let key = anthropic_key();
        // The first read ends ten characters into the key.
        let mut text = "word ".repeat(MAX_RANGE_CHARS / 5);
        text.truncate(MAX_RANGE_CHARS - 10);
        text.push_str(&format!("{key} and the rest of the page."));
        let parsed = doc(&text, &[(1, text.as_str())]);
        let pages = parsed_pages(&parsed);
        let range = |start| Selection::Range {
            start,
            end: usize::MAX,
        };
        let page = |start| Selection::PageFrom { page: 1, start };
        let from = |selection: &dyn Fn(usize) -> Selection, start: usize| {
            let mut read = render(&parsed, &pages, selection(start), MAX_RANGE_CHARS).unwrap();
            redact_read(&mut read);
            let text: String = read.segments.iter().map(|s| s.text.as_str()).collect();
            (text, read.next_start)
        };
        let letters: Vec<char> = key.chars().collect();
        let pieces: Vec<String> = letters.windows(8).map(|w| w.iter().collect()).collect();
        let selections: [&dyn Fn(usize) -> Selection; 2] = [&range, &page];
        for selection in selections {
            let (first, next) = from(selection, 0);
            let (rest, end) = from(selection, next.unwrap());
            assert_eq!(end, None);
            let all = format!("{first}{rest}");
            assert!(all.contains(crate::recall::redact::REDACTED), "{rest}");
            assert!(all.ends_with("the rest of the page."), "{rest}");
            for start in MAX_RANGE_CHARS - 12..MAX_RANGE_CHARS + 10 {
                let (inside, _) = from(selection, start);
                for piece in &pieces {
                    assert!(!all.contains(piece.as_str()), "{piece} in {all}");
                    assert!(!inside.contains(piece.as_str()), "{piece} from {start}");
                }
            }
        }
    }

    /// A private key whose lines the layout parser read as separate blocks is
    /// found in the page as a whole.
    #[test]
    fn a_secret_across_layout_blocks_is_redacted() {
        use crate::processing::document_model::{Block, BlockKind, PageInfo, StructuredDocument};
        let begin = ["-----BEGIN", "PRIVATE", "KEY-----"].join(" ");
        let end = ["-----END", "PRIVATE", "KEY-----"].join(" ");
        let blocks = ["Before.", &begin, "short line", &end, "After."]
            .map(|text| Block::new(BlockKind::Paragraph, text).on_page(1, None));
        let mut parsed = doc("", &[]);
        parsed.document = Some(StructuredDocument {
            pages: vec![PageInfo {
                number: 1,
                width: 612.0,
                height: 792.0,
            }],
            blocks: blocks.to_vec(),
        });
        let read = render(
            &parsed,
            &parsed_pages(&parsed),
            Selection::Page(1),
            MAX_RANGE_CHARS,
        )
        .unwrap();
        let text: String = read.segments.iter().map(|s| s.text.as_str()).collect();
        assert!(!text.contains("short line"), "{text}");
        assert!(
            text.contains("Before.") && text.contains("After."),
            "{text}"
        );
        assert!(text.contains(crate::recall::redact::REDACTED), "{text}");
    }

    #[test]
    fn a_read_is_redacted_in_title_headings_and_text() {
        let mut read = Read {
            title: format!("token: {}", github_token()),
            location: "page 1".to_string(),
            segments: vec![Segment {
                page: Some("1".to_string()),
                section: Some("password: hunter2-plant".to_string()),
                regions: Vec::new(),
                text: format!("export OPENAI_API_KEY={}", openai_key()).to_string(),
            }],
            hint: None,
            next_start: None,
        };
        redact_read(&mut read);
        let all = format!("{} {:?}", read.title, read.segments);
        for secret in [
            github_token().as_str(),
            "hunter2-plant",
            openai_key().as_str(),
        ] {
            assert!(!all.contains(secret), "{secret} in {all}");
        }
    }

    fn open(
        ctx: &ToolContext,
        parsed: &ParsedDocument,
        pages: &[(usize, String)],
        source: &str,
        selection: Selection,
    ) -> ToolOutput {
        cite_read(
            &render(parsed, pages, selection, MAX_RANGE_CHARS).unwrap(),
            source,
            None,
            ctx,
        )
    }

    fn passages_of(out: &ToolOutput) -> Vec<Value> {
        out.detail.as_ref().unwrap()["passages"]
            .as_array()
            .cloned()
            .unwrap_or_default()
    }

    #[test]
    fn page_and_range_together_use_the_page_when_there_is_page_text() {
        let paged = doc("abcdefghij", &[(1, "first page"), (2, "second page")]);
        let both = Selection::PageOrRange {
            page: 2,
            start: 0,
            end: 3,
        };
        let ctx = ctx();
        let out = open(
            &ctx,
            &paged,
            &parsed_pages(&paged),
            "c:/docs/acme.pdf",
            both,
        );
        assert!(out
            .text_for_model
            .contains("[1] acme.pdf, p. 2\nsecond page"));
        assert_eq!(
            ctx.cited_passage(1).unwrap().text,
            "second page",
            "the text recorded for checking claims is the text shown"
        );
        assert!(out
            .summary_for_ui
            .contains("page 2 (used the page; the range was ignored)"));

        let unpaged = doc("abcdefghij", &[]);
        let out = open(&ctx, &unpaged, &[], "c:/docs/scan.pdf", both);
        assert!(out.text_for_model.contains("abc"));
        assert!(!out.text_for_model.contains("abcd"));
        assert!(out
            .summary_for_ui
            .contains("(used the range: this document has no page text)"));
    }

    #[test]
    fn pages_read_from_the_pdf_replace_missing_page_structure() {
        let unpaged = doc("whole text", &[]);
        let from_file = vec![(1, "cover".to_string()), (2, "terms".to_string())];
        let out = open(
            &ctx(),
            &unpaged,
            &from_file,
            "c:/docs/a.pdf",
            Selection::Page(2),
        );
        assert!(out.text_for_model.contains("[1] a.pdf, p. 2\nterms"));
        assert!(pdf_pages_from_file(Path::new("c:/definitely/missing.pdf")).is_none());
    }

    /// Every numbered passage of a read reaches a model that is given short results.
    #[test]
    fn a_small_context_reads_less_at_a_time_and_loses_no_passage() {
        let most = crate::harness::profile::AgentProfile::assistant()
            .for_small_context()
            .max_output_chars();
        assert_eq!(
            read_chars(super::super::MAX_MODEL_OUTPUT_CHARS),
            MAX_RANGE_CHARS
        );
        // Each sentence is its own: passages with the same text share a number.
        let lease: String = (0..1_000)
            .map(|n| format!("Sentence {n} of the lease.\n\n"))
            .collect();
        let parsed = doc(&lease, &[]);
        let read = render(&parsed, &[], Selection::Beginning, read_chars(most)).unwrap();
        let next = read_chars(most);
        assert!(read
            .hint
            .as_ref()
            .unwrap()
            .contains(&format!("range start={next}]")));
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let ctx = ToolContext::new("run-1", "step-1", tx).with_output_chars(most);
        let output = cite_read(&read, "c:/lease.pdf", None, &ctx);
        assert!(output.text_for_model.chars().count() <= most);
        assert!(read.segments.len() > 1);
        assert!(output
            .text_for_model
            .contains(&format!("[{}] ", read.segments.len())));
    }

    #[test]
    fn pages_and_ranges_render() {
        let parsed = doc("abcdefghij", &[(1, "first page"), (2, "second page")]);
        let pages = parsed_pages(&parsed);
        let ctx = ctx();
        let out = open(
            &ctx,
            &parsed,
            &pages,
            "c:/docs/acme.pdf",
            Selection::Page(2),
        );
        assert!(out.text_for_model.contains("second page"));
        assert!(out.text_for_model.starts_with(UNTRUSTED_NOTICE));
        assert_eq!(out.summary_for_ui, "Read Acme MSA, page 2");
        let missing = ToolError::from(
            render(&parsed, &pages, Selection::Page(9), MAX_RANGE_CHARS).unwrap_err(),
        );
        assert_eq!(
            missing.to_string(),
            "Page 9 not found; the document has pages 1 to 2"
        );
        let range = open(
            &ctx,
            &parsed,
            &pages,
            "c:/docs/acme.pdf",
            Selection::Range { start: 2, end: 5 },
        );
        assert!(range.text_for_model.contains("cde"));
        assert!(range.text_for_model.contains("continue with range start=5"));
        let unpaged = doc("plain", &[]);
        assert!(render(&unpaged, &[], Selection::Page(1), MAX_RANGE_CHARS).is_err());
    }

    /// A page longer than one read says where to read on, and reading on from
    /// there until nothing is left gives the whole page, each word once.
    #[test]
    fn a_long_page_is_read_to_its_end() {
        // Paragraphs of several lengths, one longer than a whole read.
        let mut n = 0;
        let paragraphs: Vec<String> = [900, 40, 2600, 7, 1800]
            .into_iter()
            .map(|words| {
                let words: Vec<String> = (0..words)
                    .map(|_| {
                        n += 1;
                        format!("w{n:05}")
                    })
                    .collect();
                words.join(" ")
            })
            .collect();
        let page = paragraphs.join("\n\n");
        let parsed = doc("", &[(1, page.as_str()), (2, "short page")]);
        let pages = parsed_pages(&parsed);
        let mut text = String::new();
        let mut next = Some(0);
        let mut reads = 0;
        while let Some(start) = next {
            let read = render(
                &parsed,
                &pages,
                Selection::PageFrom { page: 1, start },
                MAX_RANGE_CHARS,
            )
            .unwrap();
            assert_eq!(read.hint.is_some(), read.next_start.is_some());
            assert!(read.next_start.is_none_or(|n| n > start), "no progress");
            assert!(read.segments.iter().all(|s| s.page.as_deref() == Some("1")));
            for segment in &read.segments {
                text.push_str(&segment.text);
            }
            next = read.next_start;
            reads += 1;
        }
        assert_eq!(reads, page.chars().count().div_ceil(MAX_RANGE_CHARS));
        let letters = |t: &str| t.split_whitespace().collect::<String>();
        assert_eq!(letters(&text), letters(&page));

        // A whole page has nothing to read on to, and none past its end.
        let whole = render(&parsed, &pages, Selection::Page(2), MAX_RANGE_CHARS).unwrap();
        assert_eq!((whole.next_start, whole.hint), (None, None));
        let past = render(
            &parsed,
            &pages,
            Selection::PageFrom { page: 2, start: 50 },
            MAX_RANGE_CHARS,
        );
        assert!(matches!(past, Err(ReadError::NoText { .. })));
    }

    #[test]
    fn reads_are_numbered_after_earlier_search_passages() {
        let parsed = doc("", &[(1, "first page"), (2, "second page")]);
        let pages = parsed_pages(&parsed);
        let ctx = ctx();
        // A search earlier in the run numbered 1 to 3.
        assert_eq!(ctx.reserve_passages(3), 1);
        let out = open(
            &ctx,
            &parsed,
            &pages,
            "c:/docs/acme.pdf",
            Selection::Page(2),
        );
        assert!(out.text_for_model.contains("[4] acme.pdf, p. 2"));
        let passages = passages_of(&out);
        assert_eq!(passages.len(), 1);
        assert_eq!(passages[0]["n"], json!(4));
        assert_eq!(passages[0]["file"], json!("acme.pdf"));
        assert_eq!(passages[0]["path"], json!("c:/docs/acme.pdf"));
        assert_eq!(passages[0]["page"], json!("2"));
        assert_eq!(passages[0]["text"], json!("second page"));
        let cited = ctx.cited_passage(4).unwrap();
        assert_eq!(cited.file, "acme.pdf");
        assert_eq!(cited.page.as_deref(), Some("2"));
        assert!(!cited.web);
        assert_eq!(ctx.passages_issued(), 4);
    }

    /// A read names its file in the case the file has on disk; the spelling
    /// is sent to the UI, and one naming another file is never used.
    #[test]
    fn reads_name_the_file_as_spelled_on_disk() {
        let parsed = doc("", &[(1, "first page")]);
        let pages = parsed_pages(&parsed);
        let read = render(&parsed, &pages, Selection::Page(1), MAX_RANGE_CHARS).unwrap();
        let source = if cfg!(windows) {
            "c:/docs/acme msa.pdf"
        } else {
            "C:/Docs/Acme MSA.pdf"
        };
        let first = ctx();
        let out = cite_read(&read, source, Some("C:/Docs/Acme MSA.pdf"), &first);
        assert!(out.text_for_model.contains("[1] Acme MSA.pdf, p. 1"));
        let passages = passages_of(&out);
        assert_eq!(passages[0]["file"], json!("Acme MSA.pdf"));
        assert_eq!(passages[0]["path"], json!(source));
        assert_eq!(passages[0]["display_path"], json!("C:/Docs/Acme MSA.pdf"));
        assert_eq!(first.cited_passage(1).unwrap().file, "Acme MSA.pdf");

        let second = ctx();
        let other = cite_read(&read, source, Some("D:/Elsewhere/Other.pdf"), &second);
        let passages = passages_of(&other);
        assert_eq!(passages[0]["file"], json!(file_name(source)));
        assert!(passages[0].get("display_path").is_none());
    }

    #[test]
    fn rereading_a_span_reuses_its_number() {
        let parsed = doc("", &[(1, "first page"), (2, "second page")]);
        let pages = parsed_pages(&parsed);
        let ctx = ctx();
        let first = open(
            &ctx,
            &parsed,
            &pages,
            "c:/docs/acme.pdf",
            Selection::Page(2),
        );
        let again = open(
            &ctx,
            &parsed,
            &pages,
            "c:/docs/acme.pdf",
            Selection::Page(2),
        );
        assert_eq!(passages_of(&first)[0]["n"], json!(1));
        assert_eq!(passages_of(&again)[0]["n"], json!(1));
        let other = open(
            &ctx,
            &parsed,
            &pages,
            "c:/docs/acme.pdf",
            Selection::Page(1),
        );
        assert_eq!(passages_of(&other)[0]["n"], json!(2));
        assert_eq!(ctx.passages_issued(), 2);
    }

    #[test]
    fn an_answer_built_only_from_reads_resolves_every_citation() {
        use crate::harness::events::ClaimOutcome;
        use crate::harness::grounding::{
            verify_answer, AnswerMessage, Evidence, Scorers, VerifyInput, THRESHOLDS,
        };
        let parsed = doc(
            "",
            &[
                (
                    1,
                    "Either party may terminate the agreement with 60 days written notice.",
                ),
                (
                    2,
                    "The renewal fee is 900 EUR per year, payable in advance.",
                ),
            ],
        );
        let pages = parsed_pages(&parsed);
        let ctx = ctx();
        open(&ctx, &parsed, &pages, "c:/docs/msa.pdf", Selection::Page(1));
        open(&ctx, &parsed, &pages, "c:/docs/msa.pdf", Selection::Page(2));
        let evidence: Vec<Evidence> = (1..=ctx.passages_issued())
            .filter_map(|n| ctx.cited_passage(n))
            .map(|p| Evidence {
                n: p.n,
                path: p.path,
                text: p.text,
                checkable: p.checkable,
            })
            .collect();
        assert_eq!(evidence.len(), 2);
        let messages = [AnswerMessage {
            id: "m1".into(),
            text: "Either party may terminate the agreement with 60 days written notice [1]. \
                   The renewal fee is 900 EUR per year [2]."
                .into(),
        }];
        let (checks, _) = verify_answer(
            &VerifyInput {
                messages: &messages,
                passages: &evidence,
                opened: &[],
            },
            Scorers {
                relevance: None,
                entailment: None,
            },
            &THRESHOLDS,
        );
        assert_eq!(checks.len(), 2);
        for check in &checks {
            assert_ne!(check.outcome, ClaimOutcome::InvalidCitation, "{check:?}");
            assert_eq!(check.outcome, ClaimOutcome::Supported, "{check:?}");
        }
    }

    #[test]
    fn long_pages_are_split_into_bounded_passages_of_that_page() {
        let paragraph = |c: char| format!("{} end.", c.to_string().repeat(2_500));
        let page = [paragraph('a'), paragraph('b'), paragraph('c')].join("\n\n");
        let parsed = doc("", &[(7, page.as_str())]);
        let ctx = ctx();
        let out = open(
            &ctx,
            &parsed,
            &parsed_pages(&parsed),
            "c:/x.pdf",
            Selection::Page(7),
        );
        let passages = passages_of(&out);
        assert_eq!(passages.len(), 3);
        for (i, p) in passages.iter().enumerate() {
            assert_eq!(p["page"], json!("7"));
            assert_eq!(p["n"], json!(i + 1));
            assert!(p["text"].as_str().unwrap().chars().count() <= MAX_READ_PASSAGE_CHARS);
        }
    }

    #[test]
    fn layout_pages_carry_section_and_boxes() {
        use crate::processing::document_model::{
            BBox, Block, BlockKind, PageInfo, StructuredDocument,
        };
        let mut heading = Block::new(BlockKind::Heading { level: 1 }, "3 Method")
            .on_page(3, Some(BBox::new(72.0, 90.0, 300.0, 110.0)));
        heading.section_path = vec!["3 Method".to_string()];
        let mut body = Block::new(BlockKind::Paragraph, "We use the delta rule.")
            .on_page(3, Some(BBox::new(72.0, 120.0, 520.0, 160.0)));
        body.section_path = vec!["3 Method".to_string()];
        let mut parsed = doc("", &[]);
        parsed.document = Some(StructuredDocument {
            pages: vec![PageInfo {
                number: 3,
                width: 612.0,
                height: 792.0,
            }],
            blocks: vec![heading, body],
        });
        let ctx = ctx();
        let out = open(
            &ctx,
            &parsed,
            &parsed_pages(&parsed),
            "c:/p.pdf",
            Selection::Page(3),
        );
        assert!(out
            .text_for_model
            .contains("[1] p.pdf, p. 3 — 3 Method\n3 Method\n\nWe use the delta rule."));
        let passages = passages_of(&out);
        assert_eq!(passages[0]["section"], json!("3 Method"));
        let regions = passages[0]["regions"].as_array().unwrap();
        assert_eq!(regions.len(), 2);
        assert_eq!(regions[1]["page"], json!(3));
        assert_eq!(regions[1]["x0"], json!(72.0));
        assert_eq!(regions[1]["y1"], json!(160.0));
    }

    #[test]
    fn range_reads_find_their_pages_only_when_unambiguous() {
        let p1 = "Alpha section explains the setup of the experiment in detail.";
        let p2 = "Beta section reports the results of the experiment in detail.";
        let content = format!("{p1}\n\n{p2}");
        let parsed = doc(&content, &[(1, p1), (2, p2)]);
        let ctx = ctx();
        let out = open(
            &ctx,
            &parsed,
            &parsed_pages(&parsed),
            "c:/r.pdf",
            Selection::Beginning,
        );
        assert_eq!(passages_of(&out)[0]["page"], json!("1-2"));

        let normalized_pages = vec![(1, p1.to_string()), (2, p1.to_string())];
        assert_eq!(locate_pages(&normalized_pages, p1), None, "on two pages");
        assert_eq!(locate_pages(&normalized_pages, "too short"), None);
    }

    #[test]
    fn hard_splits_prefer_sentence_ends_and_stay_within_the_budget() {
        let text = format!("{}. {}", "a".repeat(60), "b".repeat(60));
        let pieces = split_hard(&text, 100);
        assert_eq!(pieces, vec![format!("{}.", "a".repeat(60)), "b".repeat(60)]);
        let unbroken = "x".repeat(250);
        let pieces = split_hard(&unbroken, 100);
        assert_eq!(pieces.len(), 3);
        assert!(pieces.iter().all(|p| p.chars().count() <= 100));
    }
}
