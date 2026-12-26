//! Zotero's local API (<https://www.zotero.org/support/dev/web_api/v3/local_api>): the web
//! API's version 3, served by the app itself on `127.0.0.1:23119`. The library of the
//! person at the computer is user `0`.

use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use url::Url;

use crate::harness::web::client::{Fetched, SafeClient, WebError};
use crate::harness::web::html::html_to_text;

/// Where Zotero listens.
pub const LOCAL: &str = "http://127.0.0.1:23119/api/";

/// Zotero answers a whole library at once, and builds the answer first.
const TIMEOUT: Duration = Duration::from_secs(120);
/// How long someone waits for each part of a reference. A Zotero that has just opened can
/// take the question and not answer it.
const PATIENCE: Duration = Duration::from_secs(20);
const MAX_LISTING: u64 = 256 * 1024 * 1024;
const MAX_ANSWER: u64 = 4 * 1024 * 1024;

/// Why Zotero could not be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[serde(rename_all = "camelCase")]
pub enum ZoteroError {
    #[error("Zotero is not open.")]
    Closed,
    #[error("Zotero does not let other apps read it yet.")]
    Off,
    #[error("This Zotero is too old. Shodh needs Zotero 7 or later.")]
    TooOld,
    #[error("Zotero took too long to answer.")]
    Slow,
    #[error("Zotero is not ready yet. Try again in a moment.")]
    NotReady,
    #[error("Zotero gave an answer Shodh could not read.")]
    Unreadable,
    #[error("The Zotero library is too large to read.")]
    TooLarge,
    #[error("Zotero no longer has this item.")]
    Missing,
}

impl From<WebError> for ZoteroError {
    fn from(error: WebError) -> Self {
        match error {
            WebError::Unreachable(_) => Self::Closed,
            WebError::Timeout => Self::Slow,
            WebError::TooLarge { .. } => Self::TooLarge,
            _ => Self::Unreadable,
        }
    }
}

/// The key of an item or a collection: eight capitals and digits.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Key(String);

impl Key {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for Key {
    type Err = String;
    fn from_str(text: &str) -> Result<Self, String> {
        let valid = text.len() == 8
            && text
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit());
        valid
            .then(|| Self(text.to_string()))
            .ok_or_else(|| "not a Zotero key".to_string())
    }
}

impl TryFrom<String> for Key {
    type Error = String;
    fn try_from(text: String) -> Result<Self, String> {
        text.parse()
    }
}

impl From<Key> for String {
    fn from(key: Key) -> Self {
        key.0
    }
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A library: the person's own, or a group's. Written `mine` or `group:<number>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum Library {
    Mine,
    Group(u64),
}

impl Library {
    fn path(self) -> String {
        match self {
            Self::Mine => "users/0".to_string(),
            Self::Group(id) => format!("groups/{id}"),
        }
    }

    /// The address that shows `item` in Zotero.
    pub fn link(self, item: &Key) -> String {
        let library = match self {
            Self::Mine => "library".to_string(),
            Self::Group(id) => format!("groups/{id}"),
        };
        format!("{}{library}/items/{item}", super::LINK_PREFIX)
    }
}

/// The library and item of an address [`Library::link`] made, and of nothing else.
pub fn parse_link(link: &str) -> Option<(Library, Key)> {
    let (library, item) = link
        .strip_prefix(super::LINK_PREFIX)?
        .split_once("/items/")?;
    let library = match library.strip_prefix("groups/") {
        Some(id) => Library::Group(id.parse().ok()?),
        None => (library == "library").then_some(Library::Mine)?,
    };
    let item = item.parse().ok()?;
    (library.link(&item) == link).then_some((library, item))
}

impl fmt::Display for Library {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Mine => f.write_str("mine"),
            Self::Group(id) => write!(f, "group:{id}"),
        }
    }
}

impl TryFrom<String> for Library {
    type Error = String;
    fn try_from(text: String) -> Result<Self, String> {
        match text.strip_prefix("group:") {
            Some(id) => id.parse().map(Self::Group).map_err(|e| e.to_string()),
            None if text == "mine" => Ok(Self::Mine),
            None => Err("not a Zotero library".to_string()),
        }
    }
}

impl From<Library> for String {
    fn from(library: Library) -> Self {
        library.to_string()
    }
}

/// A group library.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub id: u64,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Collection {
    pub key: Key,
    pub name: String,
    pub parent: Option<Key>,
}

/// The styles a reference can be written in. All of them come with Zotero: it downloads a
/// style it does not have, from an address when it is given one, so this list is closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Style {
    #[default]
    Apa,
    Mla,
    Chicago,
    Harvard,
    Ieee,
    Nature,
    Ama,
    Acs,
}

impl Style {
    pub const NAMES: [&'static str; 8] = [
        "apa", "mla", "chicago", "harvard", "ieee", "nature", "ama", "acs",
    ];

    fn id(self) -> &'static str {
        match self {
            Self::Apa => "apa",
            Self::Mla => "modern-language-association",
            Self::Chicago => "chicago-author-date",
            Self::Harvard => "harvard-cite-them-right",
            Self::Ieee => "ieee",
            Self::Nature => "nature",
            Self::Ama => "american-medical-association",
            Self::Acs => "american-chemical-society",
        }
    }
}

/// An item as Zotero writes it in a style.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Reference {
    /// The entry of a reference list.
    pub entry: String,
    /// The mark in the text.
    pub in_text: String,
    /// `None` when Zotero did not give it, or not in time.
    pub bibtex: Option<String>,
}

/// A list Zotero gave in full.
#[derive(Debug, Clone, PartialEq)]
pub struct Listing {
    pub items: Vec<Value>,
    /// Which Zotero answered. Zotero 10 and later say so.
    pub server: Option<String>,
    /// The library's version, only when `server` is known: before Zotero 10 it did not
    /// change with the person's own edits.
    pub version: Option<u64>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Listed {
    /// The library still has the version asked about.
    Unchanged {
        server: Option<String>,
    },
    All(Listing),
}

/// Zotero on this computer.
#[derive(Clone)]
pub struct ZoteroApi {
    base: Url,
    client: SafeClient,
    pub(super) patience: Duration,
}

impl ZoteroApi {
    /// The Zotero app of the person at this computer.
    pub fn local() -> Result<Self, String> {
        Self::at(LOCAL)
    }

    /// A Zotero answering at `base`, which ends in `/api/`.
    pub fn at(base: &str) -> Result<Self, String> {
        let base = Url::parse(base).map_err(|e| e.to_string())?;
        let client = SafeClient::system()
            .trusting(&base)
            .without_redirects()
            .with_timeout(TIMEOUT);
        Ok(Self {
            base,
            client,
            patience: PATIENCE,
        })
    }

    async fn get(
        &self,
        path: &str,
        query: &[(&str, &str)],
        known: Option<u64>,
    ) -> Result<Fetched, ZoteroError> {
        let mut url = self.base.join(path).map_err(|_| ZoteroError::Unreadable)?;
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }
        let mut headers = vec![("Zotero-API-Version".to_string(), "3".to_string())];
        if let Some(version) = known {
            headers.push(("If-Modified-Since-Version".to_string(), version.to_string()));
        }
        let answer = self.client.get(url.as_str(), headers).await?;
        // Zotero marks every answer of this API; another program on the port does not.
        let ours = answer.header("zotero-api-version").is_some();
        match answer.status {
            200 | 304 if ours => Ok(answer),
            403 => Err(ZoteroError::Off),
            404 if ours => Err(ZoteroError::Missing),
            // Zotero 6 has the server and not the API: "No endpoint found".
            404 => Err(ZoteroError::TooOld),
            // It listens before it has loaded its styles and translators, and until then a
            // reference fails.
            500 if answer.header("x-zotero-version").is_some() => Err(ZoteroError::NotReady),
            _ => Err(ZoteroError::Unreadable),
        }
    }

    async fn list(&self, path: &str, known: Option<u64>) -> Result<Listed, ZoteroError> {
        let answer = self.get(path, &[], known).await?;
        let server = answer.header("zotero-server-id").map(str::to_string);
        if answer.status == 304 {
            return Ok(Listed::Unchanged { server });
        }
        let version = server
            .as_ref()
            .and_then(|_| answer.header("last-modified-version")?.parse().ok());
        let total = answer
            .header("total-results")
            .and_then(|n| n.parse::<usize>().ok());
        let body = answer.read_capped(MAX_LISTING).await?;
        let items =
            tokio::task::spawn_blocking(move || serde_json::from_slice::<Vec<Value>>(&body))
                .await
                .map_err(|_| ZoteroError::Unreadable)?
                .map_err(|_| ZoteroError::Unreadable)?;
        // Items are taken out of the Library on the word of this list: it has to be whole.
        if total.is_some_and(|total| total != items.len()) {
            return Err(ZoteroError::Unreadable);
        }
        Ok(Listed::All(Listing {
            items,
            server,
            version,
        }))
    }

    async fn whole(&self, path: &str) -> Result<Listing, ZoteroError> {
        match self.list(path, None).await? {
            Listed::All(listing) => Ok(listing),
            Listed::Unchanged { .. } => Err(ZoteroError::Unreadable),
        }
    }

    /// The person's group libraries. Also the quickest way to see whether Zotero answers.
    pub async fn groups(&self) -> Result<Vec<Group>, ZoteroError> {
        let listing = self.whole("users/0/groups").await?;
        listing
            .items
            .iter()
            .map(|group| {
                let id = group["id"].as_u64().ok_or(ZoteroError::Unreadable)?;
                let name = group["data"]["name"].as_str().unwrap_or_default().trim();
                Ok(Group {
                    id,
                    name: if name.is_empty() {
                        format!("Group {id}")
                    } else {
                        name.to_string()
                    },
                })
            })
            .collect()
    }

    pub async fn collections(&self, library: Library) -> Result<Vec<Collection>, ZoteroError> {
        let listing = self
            .whole(&format!("{}/collections", library.path()))
            .await?;
        listing
            .items
            .iter()
            .filter(|c| !super::paper::deleted(&c["data"]))
            .map(|collection| {
                let data = &collection["data"];
                let key = data["key"].as_str().and_then(|k| k.parse().ok());
                Ok(Collection {
                    key: key.ok_or(ZoteroError::Unreadable)?,
                    name: data["name"].as_str().unwrap_or_default().to_string(),
                    // `false` at the top.
                    parent: data["parentCollection"]
                        .as_str()
                        .and_then(|k| k.parse().ok()),
                })
            })
            .collect()
    }

    /// Everything in a library: papers, files, notes and highlights, without the trash.
    /// With `known`, only whether it changed since that version.
    pub async fn items(&self, library: Library, known: Option<u64>) -> Result<Listed, ZoteroError> {
        self.list(&format!("{}/items", library.path()), known).await
    }

    /// Where the file of `attachment` is or should be. `None` when Zotero cannot say (a
    /// linked file outside the folder it is linked from).
    pub async fn file(
        &self,
        library: Library,
        attachment: &Key,
    ) -> Result<Option<PathBuf>, ZoteroError> {
        let path = format!("{}/items/{attachment}/file/view/url", library.path());
        let answer = match self.get(&path, &[], None).await {
            Ok(answer) => answer,
            // Only this file: whether Zotero as a whole answers shows in the listings.
            Err(ZoteroError::NotReady | ZoteroError::Unreadable | ZoteroError::Missing) => {
                return Ok(None)
            }
            Err(e) => return Err(e),
        };
        let url = answer.read_capped(MAX_ANSWER).await?;
        Ok(std::str::from_utf8(&url)
            .ok()
            .and_then(|url| Url::parse(url.trim()).ok())
            .filter(|url| url.scheme() == "file")
            .and_then(|url| url.to_file_path().ok()))
    }

    pub async fn reference(
        &self,
        library: Library,
        item: &Key,
        style: Style,
    ) -> Result<Reference, ZoteroError> {
        let path = format!("{}/items/{item}", library.path());
        let written = [
            ("include", "bib,citation"),
            ("style", style.id()),
            ("locale", "en-US"),
        ];
        let body = self.item(&path, &written).await?;
        let line = |field: &str| {
            let text = html_to_text(body[field].as_str().unwrap_or_default());
            text.split_whitespace().collect::<Vec<_>>().join(" ")
        };
        let (entry, in_text) = (line("bib"), line("citation"));
        if entry.is_empty() {
            return Err(ZoteroError::Unreadable);
        }
        // Asked for apart: it comes from another part of Zotero, which can be the slower one,
        // and the reference is worth having without it.
        let bibtex = match self.item(&path, &[("include", "bibtex")]).await {
            Ok(body) => body["bibtex"].as_str().map(|b| b.trim().to_string()),
            Err(e) => {
                tracing::info!(target: "shodh::zotero", error = %e, "a reference without its BibTeX");
                None
            }
        };
        Ok(Reference {
            entry,
            in_text,
            bibtex: bibtex.filter(|b| !b.is_empty()),
        })
    }

    async fn item(&self, path: &str, query: &[(&str, &str)]) -> Result<Value, ZoteroError> {
        let body = async {
            let answer = self.get(path, query, None).await?;
            Ok::<_, ZoteroError>(answer.read_capped(MAX_ANSWER).await?)
        };
        let body = tokio::time::timeout(self.patience, body)
            .await
            .map_err(|_| ZoteroError::NotReady)??;
        serde_json::from_slice(&body).map_err(|_| ZoteroError::Unreadable)
    }
}

/// The key BibTeX gives an entry: `@article{yang2024, …`.
pub fn bibtex_key(bibtex: &str) -> Option<&str> {
    let (_, rest) = bibtex.trim_start().strip_prefix('@')?.split_once('{')?;
    let key = rest.split([',', '\n']).next()?.trim();
    (!key.is_empty()).then_some(key)
}
