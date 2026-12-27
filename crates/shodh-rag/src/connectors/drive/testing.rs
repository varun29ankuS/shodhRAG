//! A Google for tests: a real HTTP server on this computer that answers as Google's
//! sign-in and the Drive API do. A test changes what Drive holds and how Google behaves
//! between requests. Like Google it gives back only the fields it was asked for.

use std::collections::{BTreeMap, VecDeque};
use std::io::Write as _;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use url::Url;

use super::api::{DriveApi, Session};
use super::oauth::{Client, Google, OAuth, SCOPE};
use super::token::Refresh;

pub const ROOT: &str = "root-of-mine";
pub const ACCOUNT: &str = "account-1";
pub const REFRESH: &str = "1//refresh-first";
pub const FOLDER: &str = "application/vnd.google-apps.folder";
pub const DOCUMENT: &str = "application/vnd.google-apps.document";
pub const SPREADSHEET: &str = "application/vnd.google-apps.spreadsheet";

/// An answer that is not Drive's usual one, for the next request whose path begins with
/// `path`.
#[derive(Debug, Clone)]
pub struct Forced {
    pub path: String,
    pub status: u16,
    /// Whole header lines, each with its line end.
    pub headers: String,
    pub body: String,
    /// The connection breaks before the end of the body.
    pub cut: bool,
}

impl Forced {
    pub fn error(path: &str, status: u16, reason: &str) -> Self {
        let body = json!({"error": {"code": status, "errors": [{"reason": reason}]}});
        Self {
            path: path.to_string(),
            status,
            headers: String::new(),
            body: body.to_string(),
            cut: false,
        }
    }
}

/// What Google holds and how it behaves.
pub struct World {
    pub files: Vec<Value>,
    /// Shared drives the person is a member of: id and name.
    pub drives: Vec<(String, String)>,
    /// What a download gives, by file id.
    pub contents: BTreeMap<String, Vec<u8>>,
    /// The logs of changes: the person's under an empty name.
    pub logs: BTreeMap<String, Vec<Value>>,
    /// Google does not know old change tokens any more.
    pub forgetful: bool,
    pub page: usize,
    pub incomplete: bool,
    pub forced: VecDeque<Forced>,
    pub account: String,
    /// The refresh token that is good, if any.
    pub refresh: Option<String>,
    /// Sent along with the next access token.
    pub new_refresh: Option<String>,
    /// How many access tokens were made; only the last is good.
    pub made: usize,
    pub scope: String,
    /// Of the sign-in under way, as the browser's page was opened with it.
    pub challenge: String,
    pub redirect: String,
    /// `METHOD /path?query` of every request.
    pub requests: Vec<String>,
    /// Tokens given back.
    pub revoked: Vec<String>,
}

impl Default for World {
    fn default() -> Self {
        Self {
            files: vec![folder(ROOT, "My Drive", "")],
            drives: Vec::new(),
            contents: BTreeMap::new(),
            logs: BTreeMap::new(),
            forgetful: false,
            page: 100,
            incomplete: false,
            forced: VecDeque::new(),
            account: ACCOUNT.to_string(),
            refresh: Some(REFRESH.to_string()),
            new_refresh: None,
            made: 0,
            scope: SCOPE.to_string(),
            challenge: String::new(),
            redirect: String::new(),
            requests: Vec::new(),
            revoked: Vec::new(),
        }
    }
}

impl World {
    /// Add or change a file, and note it in the log.
    pub fn put(&mut self, file: Value) {
        let id = file["id"].clone();
        let log = file["driveId"].as_str().unwrap_or_default().to_string();
        self.files.retain(|f| f["id"] != id);
        let change = json!({"removed": false, "fileId": id, "file": file});
        self.logs.entry(log).or_default().push(change);
        self.files.push(file);
    }

    /// Change some fields of a file, and note it in the log.
    pub fn alter(&mut self, id: &str, fields: Value) {
        let mut file = self
            .files
            .iter()
            .find(|f| f["id"] == id)
            .cloned()
            .expect("a file to change");
        for (name, value) in fields.as_object().expect("fields") {
            file[name] = value.clone();
        }
        self.put(file);
    }

    /// Delete a file for good.
    pub fn delete(&mut self, id: &str) {
        self.files.retain(|f| f["id"] != id);
        self.logs
            .entry(String::new())
            .or_default()
            .push(json!({"removed": true, "fileId": id}));
    }

    /// A text file with its content.
    pub fn write(&mut self, id: &str, name: &str, parent: &str, text: &str) {
        self.contents
            .insert(id.to_string(), text.as_bytes().to_vec());
        let mut item = file(id, name, "text/plain", parent);
        item["size"] = json!(text.len().to_string());
        item["md5Checksum"] = json!(hex::encode(&Sha256::digest(text.as_bytes())[..16]));
        self.put(item);
    }
}

pub fn file(id: &str, name: &str, mime: &str, parent: &str) -> Value {
    json!({
        "id": id,
        "name": name,
        "mimeType": mime,
        "modifiedTime": "2026-12-01T10:00:00.000Z",
        "parents": if parent.is_empty() { json!([]) } else { json!([parent]) },
        "trashed": false,
        "webViewLink": format!("https://drive.google.com/file/d/{id}/view"),
        "capabilities": {"canDownload": true, "canEdit": true},
        "owners": [{"emailAddress": "someone@example.org"}],
    })
}

pub fn folder(id: &str, name: &str, parent: &str) -> Value {
    file(id, name, FOLDER, parent)
}

fn zipped(parts: &[(&str, String)]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for (name, text) in parts {
        zip.start_file(*name, options).expect("an entry");
        zip.write_all(text.as_bytes()).expect("its text");
    }
    zip.finish().expect("a zip").into_inner()
}

/// A Word document of one paragraph.
pub fn word(text: &str) -> Vec<u8> {
    let body = format!(
        "<w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\">\
         <w:body><w:p><w:r><w:t>{text}</w:t></w:r></w:p></w:body></w:document>"
    );
    zipped(&[("word/document.xml", body)])
}

/// An Excel workbook: each sheet's name, and its rows of cells.
pub fn excel(sheets: &[(&str, &[&[&str]])]) -> Vec<u8> {
    const MAIN: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
    const RELATIONS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    const PACKAGE: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
    let (mut names, mut links, mut parts) = (String::new(), String::new(), Vec::new());
    for (n, (name, rows)) in sheets.iter().enumerate() {
        let n = n + 1;
        names.push_str(&format!(
            "<sheet name=\"{name}\" sheetId=\"{n}\" r:id=\"rId{n}\"/>"
        ));
        links.push_str(&format!(
            "<Relationship Id=\"rId{n}\" Type=\"{RELATIONS}/worksheet\" \
             Target=\"worksheets/sheet{n}.xml\"/>"
        ));
        let mut data = String::new();
        for (r, row) in rows.iter().enumerate() {
            data.push_str(&format!("<row r=\"{}\">", r + 1));
            for (c, cell) in row.iter().enumerate() {
                let column = char::from(b'A' + c as u8);
                data.push_str(&format!(
                    "<c r=\"{column}{}\" t=\"inlineStr\"><is><t>{cell}</t></is></c>",
                    r + 1
                ));
            }
            data.push_str("</row>");
        }
        parts.push((
            format!("xl/worksheets/sheet{n}.xml"),
            format!("<worksheet xmlns=\"{MAIN}\"><sheetData>{data}</sheetData></worksheet>"),
        ));
    }
    parts.push((
        "xl/workbook.xml".to_string(),
        format!(
            "<workbook xmlns=\"{MAIN}\" xmlns:r=\"{RELATIONS}\"><sheets>{names}</sheets></workbook>"
        ),
    ));
    parts.push((
        "xl/_rels/workbook.xml.rels".to_string(),
        format!("<Relationships xmlns=\"{PACKAGE}\">{links}</Relationships>"),
    ));
    parts.push((
        "_rels/.rels".to_string(),
        format!(
            "<Relationships xmlns=\"{PACKAGE}\"><Relationship Id=\"rId1\" \
             Type=\"{RELATIONS}/officeDocument\" Target=\"xl/workbook.xml\"/></Relationships>"
        ),
    ));
    let parts: Vec<(&str, String)> = parts
        .iter()
        .map(|(name, text)| (name.as_str(), text.clone()))
        .collect();
    zipped(&parts)
}

pub struct FakeGoogle {
    world: Arc<Mutex<World>>,
    port: u16,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for FakeGoogle {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct Request {
    method: String,
    path: String,
    query: Vec<(String, String)>,
    head: String,
    form: Vec<(String, String)>,
}

fn pairs(text: &str) -> Vec<(String, String)> {
    url::form_urlencoded::parse(text.as_bytes())
        .into_owned()
        .collect()
}

fn value_of<'a>(pairs: &'a [(String, String)], name: &str) -> Option<&'a str> {
    pairs
        .iter()
        .find(|(n, _)| n == name)
        .map(|(_, value)| value.as_str())
}

async fn read(stream: &mut tokio::net::TcpStream) -> Option<Request> {
    let mut bytes = Vec::new();
    let mut buffer = [0; 4096];
    let (head, mut body) = loop {
        let n = stream.read(&mut buffer).await.ok().filter(|n| *n > 0)?;
        bytes.extend_from_slice(&buffer[..n]);
        if let Some(at) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&bytes[..at]).into_owned();
            break (head, bytes[at + 4..].to_vec());
        }
    };
    let length = head
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse::<usize>().ok())?
        })
        .unwrap_or(0);
    while body.len() < length {
        let n = stream.read(&mut buffer).await.ok().filter(|n| *n > 0)?;
        body.extend_from_slice(&buffer[..n]);
    }
    let mut first = head.lines().next()?.split(' ');
    let method = first.next()?.to_string();
    let target = first.next()?.to_string();
    let (path, query) = target.split_once('?').unwrap_or((&target, ""));
    Some(Request {
        method,
        path: path.to_string(),
        query: pairs(query),
        form: pairs(&String::from_utf8_lossy(&body)),
        head,
    })
}

impl FakeGoogle {
    pub async fn open() -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.expect("a port");
        let port = listener.local_addr().expect("an address").port();
        let world = Arc::new(Mutex::new(World::default()));
        let shared = world.clone();
        let task = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let world = shared.clone();
                tokio::spawn(async move {
                    let Some(request) = read(&mut stream).await else {
                        return;
                    };
                    let bytes = respond(&mut lock(&world), &request);
                    // The client may stop reading early; that is its right.
                    let _ = stream.write_all(&bytes).await;
                    let _ = stream.shutdown().await;
                });
            }
        });
        Self { world, port, task }
    }

    pub fn world(&self) -> MutexGuard<'_, World> {
        lock(&self.world)
    }

    /// The requests since the last call.
    pub fn requests(&self) -> Vec<String> {
        std::mem::take(&mut self.world().requests)
    }

    pub fn addresses(&self) -> Google {
        let at = |path: &str| {
            Url::parse(&format!("http://127.0.0.1:{}{path}", self.port)).expect("an address")
        };
        Google {
            sign_in: at("/auth"),
            token: at("/token"),
            revoke: at("/revoke"),
            api: at("/drive/v3/"),
        }
    }

    pub fn oauth(&self) -> OAuth {
        let client = Client::new(Some("client-id"), Some("client-secret")).expect("a client");
        OAuth::new(client, self.addresses()).expect("a client")
    }

    pub fn session(&self) -> Session {
        let refresh = Refresh::new(REFRESH).expect("a token");
        Session::new(self.oauth(), refresh, Box::new(|_| {}))
    }

    /// The API, signed in, and quick to try again.
    pub fn api(&self) -> DriveApi {
        let pace = Duration::from_millis(1);
        DriveApi::with_pace(Arc::new(self.session()), pace).expect("a client")
    }

    /// Open Google's page as the browser does, and give where it sends the person when
    /// they allow it.
    pub fn allow(&self, address: &str) -> String {
        let page = Url::parse(address).expect("Google's page");
        let asked: Vec<(String, String)> = page.query_pairs().into_owned().collect();
        let of = |name: &str| value_of(&asked, name).unwrap_or_default().to_string();
        let mut world = self.world();
        world.challenge = of("code_challenge");
        world.redirect = of("redirect_uri");
        format!(
            "{}/?state={}&code=4/the-code",
            of("redirect_uri"),
            of("state")
        )
    }
}

/// Visit `address` as a browser does; the page it shows.
pub async fn visit(address: &str) -> String {
    let url = Url::parse(address).expect("an address");
    let port = url.port().expect("a port");
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .expect("the port is open");
    let target = &url[url::Position::BeforePath..];
    let request = format!("GET {target} HTTP/1.1\r\nhost: 127.0.0.1:{port}\r\n\r\n");
    stream.write_all(request.as_bytes()).await.expect("sent");
    let mut page = String::new();
    stream.read_to_string(&mut page).await.expect("a page");
    page
}

fn lock(world: &Mutex<World>) -> MutexGuard<'_, World> {
    world.lock().unwrap_or_else(|e| e.into_inner())
}

fn http(status: u16, headers: &str, body: &[u8], cut: bool) -> Vec<u8> {
    let length = body.len() + if cut { 1_000 } else { 0 };
    let mut answer = format!(
        "HTTP/1.1 {status} Status\r\n{headers}content-length: {length}\r\nconnection: close\r\n\r\n"
    )
    .into_bytes();
    answer.extend_from_slice(body);
    answer
}

fn ok(value: &Value) -> Vec<u8> {
    let kind = "content-type: application/json\r\n";
    http(200, kind, value.to_string().as_bytes(), false)
}

fn refuse(status: u16, reason: &str) -> Vec<u8> {
    let forced = Forced::error("", status, reason);
    http(status, "", forced.body.as_bytes(), false)
}

fn respond(world: &mut World, request: &Request) -> Vec<u8> {
    let query: Vec<String> = request
        .query
        .iter()
        .map(|(name, value)| format!("{name}={value}"))
        .collect();
    world.requests.push(format!(
        "{} {}?{}",
        request.method,
        request.path,
        query.join("&")
    ));
    if let Some(at) = world
        .forced
        .iter()
        .position(|forced| request.path.starts_with(&forced.path))
    {
        let forced = world.forced.remove(at).expect("it is there");
        return http(
            forced.status,
            &forced.headers,
            forced.body.as_bytes(),
            forced.cut,
        );
    }
    match request.path.as_str() {
        "/token" => token(world, &request.form),
        "/revoke" => {
            let given = value_of(&request.form, "token").unwrap_or_default();
            world.revoked.push(given.to_string());
            world.refresh = None;
            ok(&json!({}))
        }
        path => match path.strip_prefix("/drive/v3/") {
            Some(path) => drive(world, path, request),
            None => refuse(404, "notFound"),
        },
    }
}

fn token(world: &mut World, form: &[(String, String)]) -> Vec<u8> {
    let of = |name: &str| value_of(form, name).unwrap_or_default();
    let error = |status, word: &str| {
        let body = json!({"error": word, "error_description": "Bad Request"});
        http(status, "", body.to_string().as_bytes(), false)
    };
    if of("client_id") != "client-id" || of("client_secret") != "client-secret" {
        return error(401, "invalid_client");
    }
    let mut answer = Map::new();
    match of("grant_type") {
        "authorization_code" => {
            let proof = URL_SAFE_NO_PAD.encode(Sha256::digest(of("code_verifier").as_bytes()));
            if of("code") != "4/the-code"
                || proof != world.challenge
                || of("redirect_uri") != world.redirect
            {
                return error(400, "invalid_grant");
            }
            world.refresh = Some(REFRESH.to_string());
            answer.insert("refresh_token".to_string(), json!(REFRESH));
        }
        "refresh_token" => {
            if world.refresh.as_deref() != Some(of("refresh_token")) {
                return error(400, "invalid_grant");
            }
            if let Some(new) = world.new_refresh.take() {
                world.refresh = Some(new.clone());
                answer.insert("refresh_token".to_string(), json!(new));
            }
        }
        _ => return error(400, "unsupported_grant_type"),
    }
    world.made += 1;
    answer.insert(
        "access_token".to_string(),
        json!(format!("ya29.access-{}", world.made)),
    );
    answer.insert("expires_in".to_string(), json!(3599));
    answer.insert("scope".to_string(), json!(world.scope));
    answer.insert("token_type".to_string(), json!("Bearer"));
    ok(&Value::Object(answer))
}

/// `value` with only the fields that `asked` names (`a,b(c,d)`).
fn only(value: &Value, asked: &str) -> Value {
    match value {
        Value::Array(all) => all.iter().map(|one| only(one, asked)).collect(),
        Value::Object(all) => {
            let mut kept = Map::new();
            let mut rest = asked;
            while !rest.is_empty() {
                let end = rest.find([',', '(']).unwrap_or(rest.len());
                let name = rest[..end].trim();
                let mut inner = None;
                rest = &rest[end..];
                if rest.starts_with('(') {
                    let mut depth = 0;
                    let close = rest
                        .char_indices()
                        .find_map(|(at, c)| {
                            depth += i32::from(c == '(') - i32::from(c == ')');
                            (depth == 0).then_some(at)
                        })
                        .expect("fields with closed brackets");
                    inner = Some(&rest[1..close]);
                    rest = &rest[close + 1..];
                }
                rest = rest.strip_prefix(',').unwrap_or(rest);
                if let Some(value) = all.get(name) {
                    let value = inner.map_or_else(|| value.clone(), |inner| only(value, inner));
                    kept.insert(name.to_string(), value);
                }
            }
            Value::Object(kept)
        }
        other => other.clone(),
    }
}

/// Whether `file` is what the query looks for: terms joined by `and`, one of which may be
/// several joined by `or` in brackets.
fn fits(file: &Value, query: &str) -> bool {
    query.split(" and ").all(|part| {
        part.trim_start_matches('(')
            .trim_end_matches(')')
            .split(" or ")
            .any(|term| {
                let words: Vec<&str> = term.split_whitespace().collect();
                match words.as_slice() {
                    [id, "in", "parents"] => file["parents"]
                        .as_array()
                        .is_some_and(|all| all.iter().any(|p| *p == id.trim_matches('\''))),
                    ["trashed", "=", yes] => file["trashed"] == (*yes == "true"),
                    ["sharedWithMe", "=", "true"] => file["sharedWithMe"] == true,
                    ["mimeType", "=", mime] => file["mimeType"] == mime.trim_matches('\''),
                    _ => panic!("a query the fake does not know: {query}"),
                }
            })
    })
}

fn drive(world: &mut World, path: &str, request: &Request) -> Vec<u8> {
    if request.method != "GET" {
        return refuse(405, "methodNotAllowed");
    }
    let good = format!("authorization: Bearer ya29.access-{}", world.made);
    if world.made == 0 || !request.head.lines().any(|line| line == good) {
        return refuse(401, "authError");
    }
    let of = |name: &str| value_of(&request.query, name);
    let fields = of("fields").unwrap_or_default();
    let from: usize = of("pageToken").and_then(|t| t.parse().ok()).unwrap_or(0);
    // The items of a page, and where the next begins.
    let page = |all: Vec<Value>, size: usize| {
        let next = (from + size < all.len()).then(|| (from + size).to_string());
        let some: Vec<Value> = all.into_iter().skip(from).take(size).collect();
        (some, next)
    };
    let log = of("driveId").unwrap_or_default();
    match path {
        "about" => {
            let user = json!({
                "displayName": "Ann",
                "emailAddress": "ann@example.org",
                "permissionId": world.account,
            });
            ok(&only(&json!({ "user": user }), fields))
        }
        "drives" => {
            let all = world
                .drives
                .iter()
                .map(|(id, name)| json!({"id": id, "name": name}))
                .collect();
            let (some, next) = page(all, world.page);
            let mut answer = json!({ "drives": some });
            if let Some(next) = next {
                answer["nextPageToken"] = json!(next);
            }
            ok(&only(&answer, fields))
        }
        "changes/startPageToken" => {
            let at = world.logs.get(log).map_or(0, Vec::len);
            ok(&json!({"startPageToken": at.to_string()}))
        }
        "changes" => {
            if world.forgetful {
                return refuse(400, "invalid");
            }
            let all = world.logs.get(log).cloned().unwrap_or_default();
            let end = all.len();
            let (some, next) = page(all, world.page);
            let mut answer = json!({ "changes": some });
            match next {
                Some(next) => answer["nextPageToken"] = json!(next),
                None => answer["newStartPageToken"] = json!(end.to_string()),
            }
            ok(&only(&answer, fields))
        }
        "files" => {
            let whole = of("corpora") == Some("drive");
            let member = |file: &Value| world.drives.iter().any(|(id, _)| file["driveId"] == *id);
            let all = world
                .files
                .iter()
                .filter(|file| {
                    // Files of a shared drive are listed where that drive is asked.
                    if whole {
                        file["driveId"] == log
                    } else {
                        !member(file)
                    }
                })
                .filter(|file| fits(file, of("q").unwrap_or_default()))
                .cloned()
                .collect();
            let (some, next) = page(all, world.page);
            let mut answer = json!({"files": some, "incompleteSearch": world.incomplete});
            if let Some(next) = next {
                answer["nextPageToken"] = json!(next);
            }
            ok(&only(&answer, fields))
        }
        path => one(
            world,
            path.strip_prefix("files/").unwrap_or_default(),
            request,
        ),
    }
}

/// A single file: about it, itself, or exported.
fn one(world: &World, path: &str, request: &Request) -> Vec<u8> {
    let of = |name: &str| value_of(&request.query, name);
    let (id, export) = match path.strip_suffix("/export") {
        Some(id) => (id, true),
        None => (path, false),
    };
    let id = if id == "root" { ROOT } else { id };
    let Some(file) = world.files.iter().find(|f| f["id"] == id) else {
        return refuse(404, "notFound");
    };
    let native = file["mimeType"]
        .as_str()
        .is_some_and(|mime| mime.starts_with("application/vnd.google-apps."));
    let contents = world.contents.get(id);
    match (export, of("alt"), contents) {
        (false, None, _) => ok(&only(file, of("fields").unwrap_or_default())),
        (true, None, Some(bytes)) if native && of("mimeType").is_some() => {
            http(200, "", bytes, false)
        }
        (false, Some("media"), Some(bytes)) if !native => http(200, "", bytes, false),
        _ => refuse(403, "fileNotDownloadable"),
    }
}
