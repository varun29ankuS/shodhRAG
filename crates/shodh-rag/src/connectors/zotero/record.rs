//! A paper as text for the Library, so that a question finds it by its authors, tags, notes
//! and highlights as well as by the words of its PDF. A change in Zotero re-reads only this
//! text, not the PDF.

use std::collections::HashMap;

use super::api::Library;
use super::paper::Paper;

/// Longest record. A paper with more notes than this is cut at the end.
const MAX_CHARS: usize = 200_000;

fn people(paper: &Paper) -> String {
    let names: Vec<String> = paper.authors.iter().map(|a| a.display()).collect();
    names.join(", ")
}

pub fn text(paper: &Paper) -> String {
    let mut out = format!("{}\n", paper.title);
    let mut line = |label: &str, text: &str| {
        if !text.is_empty() {
            out.push_str(&format!("{label}: {text}\n"));
        }
    };
    line("Authors", &people(paper));
    line(
        "Year",
        &paper.year.map(|y| y.to_string()).unwrap_or_default(),
    );
    line("Published in", &paper.venue);
    line("DOI", paper.doi.as_deref().unwrap_or_default());
    line("arXiv", paper.arxiv.as_deref().unwrap_or_default());
    line(
        // Not "Citation key: …", which the Library's redactor takes for a password.
        "Cited as",
        paper.citation_key.as_deref().unwrap_or_default(),
    );
    line("Tags", &paper.tags.join(", "));
    if !paper.abstract_text.is_empty() {
        out.push_str(&format!("\nAbstract\n{}\n", paper.abstract_text));
    }
    if !paper.notes.is_empty() {
        out.push_str("\nNotes in Zotero\n");
        for note in &paper.notes {
            out.push_str(&format!("{note}\n\n"));
        }
    }
    if !paper.highlights.is_empty() {
        out.push_str("\nHighlights in Zotero\n");
        for mark in &paper.highlights {
            let page = match mark.page.as_str() {
                "" => String::new(),
                page => format!("Page {page}: "),
            };
            let words = match (mark.text.as_str(), mark.comment.as_str()) {
                (text, "") => format!("“{text}”"),
                ("", comment) => comment.to_string(),
                (text, comment) => format!("“{text}” ({comment})"),
            };
            out.push_str(&format!("{page}{words}\n"));
        }
    }
    match out.char_indices().nth(MAX_CHARS) {
        Some((end, _)) => out[..end].to_string(),
        None => out,
    }
}

/// What both the record and the PDF are indexed with.
pub fn about(paper: &Paper, library: Library) -> HashMap<String, String> {
    let mut about = HashMap::from([
        ("space_id".to_string(), super::SPACE.to_string()),
        ("title".to_string(), paper.title.clone()),
        ("zotero_item".to_string(), library.link(&paper.key)),
    ]);
    let mut add = |name: &str, value: String| {
        if !value.is_empty() {
            about.insert(name.to_string(), value);
        }
    };
    add("authors", people(paper));
    add(
        "year",
        paper.year.map(|y| y.to_string()).unwrap_or_default(),
    );
    add("doi", paper.doi.clone().unwrap_or_default());
    add(
        "citation_key",
        paper.citation_key.clone().unwrap_or_default(),
    );
    add("tags", paper.tags.join(","));
    about
}
