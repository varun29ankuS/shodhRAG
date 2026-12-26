//! What Zotero's API answers, as papers: an item with its files, notes and highlights.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use url::Url;

use super::api::{Collection, Key};
use crate::harness::web::html::html_to_text;
use crate::harness::web::papers::{normalize_arxiv_id, normalize_doi};
use crate::research::citations::reference::AuthorName;

/// Longest text kept of one field, note or highlight.
const MAX_TEXT_CHARS: usize = 20_000;

/// What of a library the person chose.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Part {
    Whole,
    /// These collections, with the ones inside them.
    Collections(Vec<Key>),
}

/// A PDF of a paper.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PdfFile {
    pub key: Key,
    pub name: String,
    /// Linked from elsewhere on the computer; else Zotero keeps the file itself.
    pub linked: bool,
    /// Where Zotero says it is or should be. Not part of the paper: moving Zotero's folder
    /// changes no paper.
    #[serde(skip)]
    pub place: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Highlight {
    pub page: String,
    pub text: String,
    pub comment: String,
}

/// An item at the top of a Zotero library.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Paper {
    pub key: Key,
    pub title: String,
    pub authors: Vec<AuthorName>,
    pub year: Option<i32>,
    /// The journal, conference, publisher or site.
    pub venue: String,
    pub doi: Option<String>,
    pub arxiv: Option<String>,
    pub url: String,
    pub citation_key: Option<String>,
    pub abstract_text: String,
    pub tags: Vec<String>,
    pub notes: Vec<String>,
    pub highlights: Vec<Highlight>,
    pub pdfs: Vec<PdfFile>,
    /// A reference can be written for it (not a loose file or note).
    pub citable: bool,
}

impl Paper {
    /// Changes when anything about the paper does.
    pub fn fingerprint(&self) -> String {
        let text = serde_json::to_vec(self).unwrap_or_default();
        hex::encode(&Sha256::digest(&text)[..16])
    }
}

/// Whether an object is in the trash (`true`, or `1` in older versions).
pub(super) fn deleted(data: &Value) -> bool {
    data["deleted"].as_bool().unwrap_or(false) || data["deleted"].as_u64().is_some_and(|n| n > 0)
}

fn field(data: &Value, name: &str) -> String {
    let text = data[name].as_str().unwrap_or_default().trim();
    text.chars().take(MAX_TEXT_CHARS).collect()
}

fn first_field(data: &Value, names: &[&str]) -> String {
    names
        .iter()
        .map(|name| field(data, name))
        .find(|text| !text.is_empty())
        .unwrap_or_default()
}

fn key(value: &Value) -> Option<Key> {
    value.as_str()?.parse().ok()
}

/// A line `name: value` of the Extra field, where Zotero users and Better BibTeX keep what
/// has no field of its own.
fn extra(data: &Value, name: &str) -> Option<String> {
    data["extra"].as_str()?.lines().find_map(|line| {
        let (label, value) = line.split_once(':')?;
        (label.trim().eq_ignore_ascii_case(name) && !value.trim().is_empty())
            .then(|| value.trim().to_string())
    })
}

/// The people in the first of these roles that has any.
fn authors(data: &Value) -> Vec<AuthorName> {
    let people = data["creators"].as_array().map_or(&[][..], Vec::as_slice);
    let first = people.first().and_then(|p| p["creatorType"].as_str());
    let has = |role: &str| people.iter().any(|p| p["creatorType"] == role);
    let Some(role) = (if has("author") { Some("author") } else { first }) else {
        return Vec::new();
    };
    people
        .iter()
        .filter(|p| p["creatorType"] == role)
        .filter_map(|p| {
            // An organisation has `name` alone.
            let family = first_field(p, &["lastName", "name"]);
            (!family.is_empty()).then(|| AuthorName {
                given: field(p, "firstName"),
                family,
            })
        })
        .collect()
}

/// The year Zotero read from the date, or the first one the date holds.
fn year(item: &Value) -> Option<i32> {
    let of = |text: &str| {
        text.split(|c: char| !c.is_ascii_digit())
            .find(|digits| digits.len() == 4)
            .and_then(|digits| digits.parse().ok())
    };
    item["meta"]["parsedDate"]
        .as_str()
        .and_then(of)
        .or_else(|| of(item["data"]["date"].as_str()?))
}

fn arxiv(data: &Value, doi: Option<&str>) -> Option<String> {
    let named = |text: String| {
        text.to_ascii_lowercase()
            .contains("arxiv")
            .then(|| normalize_arxiv_id(&text))
            .flatten()
    };
    named(field(data, "archiveID"))
        .or_else(|| extra(data, "arXiv").and_then(|id| normalize_arxiv_id(&id)))
        .or_else(|| named(doi?.to_string()))
        .or_else(|| named(field(data, "url")))
}

fn pdf(item: &Value, key: Key) -> Option<PdfFile> {
    let data = &item["data"];
    let linked = match data["linkMode"].as_str()? {
        "imported_file" | "imported_url" => false,
        "linked_file" => true,
        // A web link has no file.
        _ => return None,
    };
    let path = first_field(data, &["filename", "path"]);
    let name = path.rsplit(['/', '\\', ':']).next().unwrap_or_default();
    let is_pdf = data["contentType"] == "application/pdf"
        || (field(data, "contentType").is_empty() && name.to_ascii_lowercase().ends_with(".pdf"));
    is_pdf.then(|| PdfFile {
        key,
        name: if name.is_empty() {
            field(data, "title")
        } else {
            name.to_string()
        },
        linked,
        place: item["links"]["enclosure"]["href"]
            .as_str()
            .and_then(|url| Url::parse(url).ok())
            .filter(|url| url.scheme() == "file")
            .and_then(|url| url.to_file_path().ok()),
    })
}

/// The chosen collections and everything inside them.
fn inside(chosen: &[Key], collections: &[Collection]) -> HashSet<Key> {
    let mut found: HashSet<Key> = chosen.iter().cloned().collect();
    loop {
        let before = found.len();
        for collection in collections {
            if collection
                .parent
                .as_ref()
                .is_some_and(|p| found.contains(p))
            {
                found.insert(collection.key.clone());
            }
        }
        if found.len() == before {
            return found;
        }
    }
}

/// The papers of a library's full listing that are in `part`, in the listing's order.
/// `None` when the listing is not what Zotero documents.
pub fn papers(items: &[Value], part: &Part, collections: &[Collection]) -> Option<Vec<Paper>> {
    let mut children: HashMap<Key, Vec<(Key, &Value)>> = HashMap::new();
    let mut top = Vec::new();
    for item in items {
        let data = &item["data"];
        let own = key(&data["key"]).or_else(|| key(&item["key"]))?;
        if deleted(data) {
            continue;
        }
        match key(&data["parentItem"]) {
            Some(parent) => children.entry(parent).or_default().push((own, item)),
            None => top.push((own, item)),
        }
    }
    let chosen = match part {
        Part::Whole => None,
        Part::Collections(chosen) => Some(inside(chosen, collections)),
    };
    let wanted = |data: &Value| {
        chosen.as_ref().is_none_or(|chosen| {
            data["collections"]
                .as_array()
                .is_some_and(|in_| in_.iter().filter_map(key).any(|k| chosen.contains(&k)))
        })
    };
    Some(
        top.into_iter()
            .filter(|(_, item)| wanted(&item["data"]))
            .map(|(key, item)| paper(key, item, &children))
            .collect(),
    )
}

fn paper(key: Key, item: &Value, children: &HashMap<Key, Vec<(Key, &Value)>>) -> Paper {
    let data = &item["data"];
    let kind = data["itemType"].as_str().unwrap_or_default();
    let mut notes = Vec::new();
    let mut files = Vec::new();
    match kind {
        "note" => notes.push(item),
        "attachment" => files.push((key.clone(), item)),
        _ => {}
    }
    for (own, child) in children.get(&key).into_iter().flatten() {
        match child["data"]["itemType"].as_str() {
            Some("note") => notes.push(child),
            Some("attachment") => files.push((own.clone(), child)),
            _ => {}
        }
    }
    // Oldest first: the paper itself comes before what was added to it later.
    files.sort_by_key(|(key, f)| (field(&f["data"], "dateAdded"), key.clone()));
    let mut marks: Vec<&Value> = files
        .iter()
        .flat_map(|(key, _)| children.get(key).into_iter().flatten())
        .map(|(_, item)| &item["data"])
        .filter(|d| d["itemType"] == "annotation")
        .collect();
    marks.sort_by_key(|d| field(d, "annotationSortIndex"));
    // Notes written in a file's own window.
    let in_files = files.iter().map(|(_, f)| *f).filter(|_| kind != "note");
    let mut notes: Vec<(String, String)> = notes
        .into_iter()
        .chain(in_files)
        .map(|n| &n["data"])
        .map(|d| (field(d, "dateAdded"), html_to_text(&field(d, "note"))))
        .filter(|(_, text)| !text.is_empty())
        .collect();
    notes.sort();

    let doi = [field(data, "DOI"), extra(data, "DOI").unwrap_or_default()]
        .iter()
        .find_map(|doi| normalize_doi(doi));
    let mut tags: Vec<String> = data["tags"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|t| field(t, "tag"))
        .filter(|t| !t.is_empty())
        .collect();
    tags.sort();
    let title = first_field(
        data,
        &["title", "caseName", "subject", "nameOfAct", "filename"],
    );
    Paper {
        title: if title.is_empty() {
            // A loose note is called what it begins with.
            let line = notes.first().and_then(|(_, text)| text.lines().next());
            line.unwrap_or("Untitled").chars().take(120).collect()
        } else {
            title
        },
        authors: authors(data),
        year: year(item),
        venue: first_field(
            data,
            &[
                "publicationTitle",
                "proceedingsTitle",
                "conferenceName",
                "bookTitle",
                "repository",
                "university",
                "institution",
                "publisher",
                "websiteTitle",
                "blogTitle",
            ],
        ),
        arxiv: arxiv(data, doi.as_deref()),
        doi,
        url: field(data, "url"),
        citation_key: Some(field(data, "citationKey"))
            .filter(|k| !k.is_empty())
            .or_else(|| extra(data, "Citation Key")),
        abstract_text: field(data, "abstractNote"),
        tags,
        notes: notes.into_iter().map(|(_, text)| text).collect(),
        highlights: marks
            .into_iter()
            .map(|d| Highlight {
                page: field(d, "annotationPageLabel"),
                text: field(d, "annotationText"),
                comment: field(d, "annotationComment"),
            })
            .filter(|h| !h.text.is_empty() || !h.comment.is_empty())
            .collect(),
        pdfs: files
            .into_iter()
            .filter_map(|(key, item)| pdf(item, key))
            .collect(),
        citable: !matches!(kind, "note" | "attachment"),
        key,
    }
}
