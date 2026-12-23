//! A Zotero for tests: a real HTTP server on this computer that answers as Zotero's local
//! API does (the shapes are those of `server_localAPI.js` and `toResponseJSON` in Zotero 7
//! to 10). A test changes what the library holds and how Zotero behaves between requests.

use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use url::Url;

use super::api::ZoteroApi;

/// How the app behaves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mood {
    #[default]
    Answers,
    /// The person has not allowed other apps.
    Off,
    /// Zotero 6: a server without this API.
    Old,
    /// Just opened: it lists, and has not loaded its styles.
    Opening,
    /// A moment later: it writes references, and takes a question for BibTeX without ever
    /// answering it.
    Loading,
    /// It takes a question about one item without ever answering it.
    Stuck,
    /// The answer breaks off in the middle.
    CutShort,
    /// The answer is whole JSON and says there is more than it holds.
    Partial,
}

#[derive(Default)]
pub struct World {
    pub mood: Mood,
    /// Set for Zotero 10 and later.
    pub server_id: Option<String>,
    pub version: u64,
    pub items: Vec<Value>,
    pub collections: Vec<Value>,
    pub groups: Vec<(u64, String, Vec<Value>)>,
    /// `METHOD /path?query` of every request.
    pub requests: Vec<String>,
}

pub struct FakeZotero {
    world: Arc<Mutex<World>>,
    pub base: String,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for FakeZotero {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl FakeZotero {
    pub async fn open() -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.expect("a port");
        let port = listener.local_addr().expect("an address").port();
        let world = Arc::new(Mutex::new(World::default()));
        let shared = world.clone();
        let task = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let world = shared.clone();
                tokio::spawn(async move {
                    let mut request = Vec::new();
                    let mut buffer = [0; 4096];
                    while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                        match stream.read(&mut buffer).await {
                            Ok(n) if n > 0 => request.extend_from_slice(&buffer[..n]),
                            _ => return,
                        }
                    }
                    let request = String::from_utf8_lossy(&request).into_owned();
                    let mood = lock(&world).mood;
                    if (mood == Mood::Loading && request.contains("include=bibtex"))
                        || (mood == Mood::Stuck && request.contains("include="))
                    {
                        return std::future::pending().await;
                    }
                    let bytes = respond(&mut lock(&world), &request);
                    // The client may stop reading early; that is its right.
                    let _ = stream.write_all(&bytes).await;
                    let _ = stream.shutdown().await;
                });
            }
        });
        Self {
            world,
            base: format!("http://127.0.0.1:{port}/api/"),
            task,
        }
    }

    pub fn api(&self) -> ZoteroApi {
        ZoteroApi::at(&self.base).expect("an address")
    }

    pub fn world(&self) -> MutexGuard<'_, World> {
        lock(&self.world)
    }

    /// The requests since the last call.
    pub fn requests(&self) -> Vec<String> {
        std::mem::take(&mut self.world().requests)
    }
}

fn lock(world: &Mutex<World>) -> MutexGuard<'_, World> {
    world.lock().unwrap_or_else(|e| e.into_inner())
}

fn respond(world: &mut World, request: &str) -> Vec<u8> {
    let mut lines = request.lines();
    let first = lines.next().unwrap_or_default();
    let (method, rest) = first.split_once(' ').unwrap_or_default();
    let target = rest.split(' ').next().unwrap_or_default();
    world.requests.push(format!("{method} {target}"));
    let header = |name: &str| {
        request.lines().skip(1).find_map(|line| {
            let (label, value) = line.split_once(':')?;
            label
                .eq_ignore_ascii_case(name)
                .then(|| value.trim().to_string())
        })
    };
    let plain = |status: &str, text: &str| http(status, "content-type: text/plain\r\n", text);
    if world.mood == Mood::Old {
        return plain("404 Not Found", "No endpoint found");
    }
    let mut marks = "zotero-api-version: 3\r\nzotero-schema-version: 32\r\n".to_string();
    if let Some(id) = &world.server_id {
        marks.push_str(&format!("zotero-server-id: {id}\r\n"));
    }
    if world.mood == Mood::Off {
        return http("403 Forbidden", &marks, "Local API is not enabled");
    }
    assert_eq!(method, "GET", "Zotero is only ever read");
    // Zotero drops what looks like a web page's request.
    let agent = header("user-agent").unwrap_or_default();
    assert!(!agent.starts_with("Mozilla/") && header("origin").is_none());
    assert_eq!(header("zotero-api-version").as_deref(), Some("3"));

    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let path = path.strip_prefix("/api/").unwrap_or_default();
    if path == "users/0/groups" {
        let groups = world
            .groups
            .iter()
            .map(|(id, name, _)| json!({"id": id, "version": 3, "data": {"id": id, "name": name}}))
            .collect();
        return list(world, &marks, groups);
    }
    let (items, rest) = match path.strip_prefix("groups/").and_then(|p| p.split_once('/')) {
        Some((id, rest)) => match world.groups.iter().find(|g| g.0.to_string() == id) {
            Some(group) => (group.2.clone(), rest),
            None => return http("404 Not Found", &marks, "Not found"),
        },
        None => (
            world.items.clone(),
            path.strip_prefix("users/0/").unwrap_or_default(),
        ),
    };
    let parts: Vec<&str> = rest.split('/').collect();
    match parts.as_slice() {
        ["collections"] => {
            let collections = world.collections.clone();
            list(world, &marks, collections)
        }
        ["items"] => {
            // Zotero 10 compares with a version that moves with every change; earlier ones
            // compare with the version last synced, which a change here does not move.
            let known = header("if-modified-since-version").and_then(|v| v.parse::<u64>().ok());
            if known.is_some_and(|known| world.version <= known) {
                return http("304 Not Modified", &marks, "");
            }
            list(world, &marks, items)
        }
        ["items", key, "file", "view", "url"] => {
            let item = items.iter().find(|i| i["key"] == *key);
            match item.map(|i| i["data"]["path"].as_str().unwrap_or_default()) {
                Some(path) => {
                    let url = Url::from_file_path(path);
                    let body = url.map(|u| u.to_string()).unwrap_or("false".into());
                    http("200 OK", &marks, &body)
                }
                None => http("404 Not Found", &marks, "Not found"),
            }
        }
        ["items", _] if world.mood == Mood::Opening => http(
            "500 Internal Server Error",
            "x-zotero-version: 11.0\r\n",
            "",
        ),
        ["items", key] => match items.iter().find(|i| i["key"] == *key) {
            Some(item) => {
                let title = item["data"]["title"].as_str().unwrap_or_default();
                let style = query
                    .split('&')
                    .find_map(|q| q.strip_prefix("style="))
                    .unwrap_or_default();
                // Only what was asked for, as Zotero does.
                let mut body = json!({"key": key, "version": 1});
                let asked = query.split('&').find_map(|q| q.strip_prefix("include="));
                for part in asked.unwrap_or_default().split("%2C") {
                    body[part] = match part {
                        "bib" => format!("<div class=\"csl-bib-body\"><div class=\"csl-entry\">Yang &amp; Wang (2024). <i>{title}</i>. [{style}]</div></div>"),
                        "citation" => "<span>(Yang &amp; Wang, 2024)</span>".to_string(),
                        "bibtex" => format!("\n@article{{yang_delta_2024,\n\ttitle = {{{title}}},\n}}\n"),
                        other => panic!("nobody asks for {other:?}"),
                    }
                    .into();
                }
                http("200 OK", &marks, &body.to_string())
            }
            None => http("404 Not Found", &marks, "Not found"),
        },
        _ => plain("404 Not Found", "No endpoint found"),
    }
}

fn list(world: &World, marks: &str, items: Vec<Value>) -> Vec<u8> {
    let total = items.len() + usize::from(world.mood == Mood::Partial);
    let headers = format!(
        "{marks}content-type: application/json\r\ntotal-results: {total}\r\nlast-modified-version: {}\r\n",
        world.version
    );
    let mut answer = http("200 OK", &headers, &Value::from(items).to_string());
    if world.mood == Mood::CutShort {
        answer.truncate(answer.len() - 10);
    }
    answer
}

fn http(status: &str, headers: &str, body: &str) -> Vec<u8> {
    format!(
        "HTTP/1.1 {status}\r\n{headers}content-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}

/// An object as the API wraps it; `data` holds its fields.
pub fn object(key: &str, mut data: Value) -> Value {
    data["key"] = json!(key);
    data["version"] = json!(1);
    json!({
        "key": key,
        "version": 1,
        "library": {"type": "user", "id": 0, "name": "My Library"},
        "links": {},
        "meta": {},
        "data": data,
    })
}

/// A journal article by Songlin Yang and Bailin Wang.
pub fn article(key: &str, title: &str, doi: &str, collections: &[&str]) -> Value {
    let mut item = object(
        key,
        json!({
            "itemType": "journalArticle",
            "title": title,
            "creators": [
                {"creatorType": "author", "firstName": "Songlin", "lastName": "Yang"},
                {"creatorType": "author", "firstName": "Bailin", "lastName": "Wang"},
                {"creatorType": "editor", "firstName": "Ed", "lastName": "Itor"}
            ],
            "abstractNote": "", "publicationTitle": "Journal of Rows", "date": "June 10, 2024",
            "DOI": doi, "url": "", "extra": "", "tags": [], "collections": collections,
            "relations": {}, "dateAdded": "2026-01-01T00:00:00Z"
        }),
    );
    item["meta"] = json!({"creatorSummary": "Yang and Wang", "parsedDate": "2024-06-10"});
    item
}

/// A PDF Zotero keeps at `path`, whether or not it is there.
pub fn stored_pdf(key: &str, parent: &str, path: &Path) -> Value {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    let mut item = object(
        key,
        json!({
            "itemType": "attachment", "parentItem": parent, "linkMode": "imported_file",
            "title": "Full Text PDF", "contentType": "application/pdf", "charset": "",
            "filename": name, "note": "", "tags": [], "relations": {},
            "dateAdded": "2026-01-01T00:00:01Z"
        }),
    );
    if let Ok(url) = Url::from_file_path(path) {
        item["links"] =
            json!({"enclosure": {"href": url.as_str(), "type": "application/pdf", "title": name}});
    }
    item
}

/// A PDF linked from elsewhere.
pub fn linked_pdf(key: &str, parent: &str, path: &Path) -> Value {
    object(
        key,
        json!({
            "itemType": "attachment", "parentItem": parent, "linkMode": "linked_file",
            "title": "PDF", "contentType": "application/pdf", "charset": "",
            "path": path.display().to_string(), "note": "", "tags": [], "relations": {},
            "dateAdded": "2026-01-01T00:00:02Z"
        }),
    )
}

pub fn note(key: &str, parent: &str, html: &str) -> Value {
    object(
        key,
        json!({"itemType": "note", "parentItem": parent, "note": html, "tags": [], "relations": {}}),
    )
}

pub fn highlight(key: &str, attachment: &str, page: &str, text: &str, comment: &str) -> Value {
    object(
        key,
        json!({
            "itemType": "annotation", "parentItem": attachment, "annotationType": "highlight",
            "annotationAuthorName": "", "annotationText": text, "annotationComment": comment,
            "annotationColor": "#ffd400", "annotationPageLabel": page,
            "annotationSortIndex": format!("0000{page}|000010|00100"),
            "annotationPosition": "{}", "tags": [], "relations": {}
        }),
    )
}

pub fn collection(key: &str, name: &str, parent: Option<&str>) -> Value {
    let parent = parent.map_or(json!(false), |p| json!(p));
    object(
        key,
        json!({"name": name, "parentCollection": parent, "relations": {}}),
    )
}

/// A PDF of one page that says `words`.
pub fn write_pdf(path: &Path, words: &str) {
    use crate::processing::pdf_fixtures::{build_pdf, text};
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder).expect("a folder");
    }
    let page = vec![
        text(72.0, 720.0, 12.0, words),
        text(
            72.0,
            700.0,
            12.0,
            "This page has enough words to be read as the text of a paper.",
        ),
    ];
    std::fs::write(path, build_pdf(&[page], None)).expect("a file");
}
