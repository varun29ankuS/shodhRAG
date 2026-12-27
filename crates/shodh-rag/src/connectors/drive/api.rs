//! The requests to the Drive API (<https://developers.google.com/workspace/drive/api/reference/rest/v3>):
//! GET only. What answers is either the whole of what was asked, or an error: a list that
//! breaks off, or that Google says is not complete, is never handed on as a list.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use rand::Rng;
use reqwest::header::{AUTHORIZATION, RETRY_AFTER};
use reqwest::Response;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt;
use url::Url;

use super::is_file_id;
use super::oauth::{Granted, OAuth, OAuthError};
use super::token::{Access, Refresh};

const FOLDER: &str = "application/vnd.google-apps.folder";
const SHORTCUT: &str = "application/vnd.google-apps.shortcut";

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// The longest silence within an answer.
const READ_TIMEOUT: Duration = Duration::from_secs(60);
/// The most of an answer that is a list or an error, not a file.
const MAX_JSON: usize = 64 * 1024 * 1024;
/// How often one request is tried, and the longest wait between two tries.
const TRIES: u32 = 5;
const LONGEST_WAIT: Duration = Duration::from_secs(60);
const PAGE: &str = "1000";
/// Folders asked about in one request.
const FOLDERS_AT_ONCE: usize = 25;
/// The most Google exports of one document.
pub const EXPORT_LIMIT: &str = "10 MB";

/// What is asked of each file. An answer holds only what was asked for.
const FILE_FIELDS: &str = "id,name,mimeType,size,md5Checksum,modifiedTime,parents,driveId,trashed,\
     webViewLink,shortcutDetails(targetId,targetMimeType),capabilities(canDownload)";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[serde(rename_all = "camelCase", tag = "kind", content = "detail")]
pub enum DriveError {
    /// The sign-in ended: revoked, expired, or the password was changed.
    #[error("Google needs you to sign in again.")]
    Reconnect,
    #[error("Google Drive could not be reached: {0}")]
    Offline(String),
    #[error("Google asks Shodh to wait. It tries again later.")]
    Busy,
    #[error("Google Drive did not list everything. Nothing was changed.")]
    Incomplete,
    #[error("Google Drive's answer could not be read. Nothing was changed.")]
    Unreadable,
    #[error("It is not in Google Drive any more.")]
    NotFound,
    /// Google's no, in words for the person.
    #[error("{0}")]
    Refused(String),
    #[error("The file could not be put aside to be read: {0}")]
    Disk(String),
    #[error("{0}")]
    TooLarge(String),
}

impl DriveError {
    /// Whether it is about the one file asked for, and the others can go on.
    pub fn of_one_file(&self) -> bool {
        matches!(self, Self::NotFound | Self::Refused(_) | Self::TooLarge(_))
    }
}

impl From<OAuthError> for DriveError {
    fn from(error: OAuthError) -> Self {
        match error {
            OAuthError::Refused => Self::Reconnect,
            OAuthError::Offline(reason) => Self::Offline(reason),
            OAuthError::Unreadable => Self::Unreadable,
            other => Self::Refused(other.to_string()),
        }
    }
}

// ── The sign-in in use ──────────────────────────────────────────────

/// Told when Google replaces the refresh token, which it rarely does.
pub type OnNewToken = Box<dyn Fn(&Refresh) + Send + Sync>;

struct Held {
    refresh: Refresh,
    access: Option<(Access, DateTime<Utc>)>,
}

/// The tokens of a signed-in account. The access token lives here and nowhere else.
pub struct Session {
    oauth: OAuth,
    /// Locked while Google is asked, so two requests never renew at once.
    held: tokio::sync::Mutex<Held>,
    on_new: OnNewToken,
}

impl fmt::Debug for Session {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Session([REDACTED])")
    }
}

impl Session {
    /// From the credential store: the first request asks for an access token.
    pub fn new(oauth: OAuth, refresh: Refresh, on_new: OnNewToken) -> Self {
        Self {
            oauth,
            held: tokio::sync::Mutex::new(Held {
                refresh,
                access: None,
            }),
            on_new,
        }
    }

    /// Straight from a sign-in.
    pub fn granted(oauth: OAuth, granted: Granted, on_new: OnNewToken) -> Self {
        Self {
            oauth,
            held: tokio::sync::Mutex::new(Held {
                refresh: granted.refresh,
                access: Some((granted.access, granted.until)),
            }),
            on_new,
        }
    }

    /// An access token, other than `refused` when Google just refused that one.
    async fn access(&self, refused: Option<&Access>) -> Result<Access, OAuthError> {
        let mut held = self.held.lock().await;
        if let Some((access, until)) = &held.access {
            if *until > Utc::now() && refused != Some(access) {
                return Ok(access.clone());
            }
        }
        let renewed = self.oauth.renew(&held.refresh).await?;
        if let Some(new) = renewed.refresh.filter(|new| *new != held.refresh) {
            (self.on_new)(&new);
            held.refresh = new;
        }
        held.access = Some((renewed.access.clone(), renewed.until));
        Ok(renewed.access)
    }

    pub async fn refresh_token(&self) -> Refresh {
        self.held.lock().await.refresh.clone()
    }

    /// Give the sign-in back to Google.
    pub async fn revoke(&self) -> Result<(), OAuthError> {
        let refresh = self.refresh_token().await;
        self.oauth.revoke(&refresh).await
    }
}

// ── What the API answers ────────────────────────────────────────────

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Shortcut {
    target_id: Option<String>,
    target_mime_type: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Capabilities {
    can_download: Option<bool>,
}

/// A file or folder as Drive lists it.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    pub id: String,
    pub name: String,
    pub mime_type: String,
    /// Bytes, as text; none for Google's own documents.
    size: Option<String>,
    md5_checksum: Option<String>,
    modified_time: Option<String>,
    #[serde(default)]
    pub parents: Vec<String>,
    pub drive_id: Option<String>,
    #[serde(default)]
    pub trashed: bool,
    pub web_view_link: Option<String>,
    shortcut_details: Option<Shortcut>,
    capabilities: Option<Capabilities>,
}

impl Item {
    pub fn size(&self) -> Option<u64> {
        self.size.as_deref()?.parse().ok()
    }

    /// Changes when the content does.
    pub fn stamp(&self) -> String {
        match (&self.md5_checksum, &self.modified_time) {
            (Some(sum), _) => format!("md5:{sum}"),
            (None, Some(time)) => format!("time:{time}"),
            (None, None) => String::new(),
        }
    }

    pub fn is_folder(&self) -> bool {
        self.mime_type == FOLDER
    }

    pub fn may_download(&self) -> bool {
        self.capabilities
            .as_ref()
            .and_then(|c| c.can_download)
            .unwrap_or(true)
    }

    /// The file a shortcut leads to: `Some(None)` when it leads to a folder or nowhere.
    fn shortcut(&self) -> Option<Option<&str>> {
        if self.mime_type != SHORTCUT {
            return None;
        }
        let details = self.shortcut_details.as_ref();
        let file = details.filter(|d| d.target_mime_type.as_deref() != Some(FOLDER));
        Some(file.and_then(|d| d.target_id.as_deref()))
    }
}

/// `files` and `incompleteSearch` have to be there: an answer without them is not a list.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FilePage {
    files: Vec<Item>,
    incomplete_search: bool,
    next_page_token: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SharedDrive {
    id: String,
    name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DrivePage {
    drives: Vec<SharedDrive>,
    next_page_token: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Change {
    #[serde(default)]
    pub removed: bool,
    pub file_id: Option<String>,
    pub file: Option<Item>,
    /// Set when the change is to a shared drive itself.
    pub drive_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChangePage {
    changes: Vec<Change>,
    next_page_token: Option<String>,
    new_start_page_token: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StartToken {
    start_page_token: String,
}

/// The signed-in account.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct User {
    /// Google's id of the account within Drive.
    pub permission_id: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub email_address: String,
}

#[derive(Deserialize)]
struct About {
    user: User,
}

// ── What the person chose ───────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PlaceKind {
    Folder,
    /// A shared drive, whole. Its `id` is the drive's.
    Drive,
}

/// A folder or shared drive to read, with all that is in it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Place {
    pub kind: PlaceKind,
    pub id: String,
    /// As it was called when it was chosen.
    pub name: String,
    /// The shared drive a folder is in, when the person is a member of it (a folder of
    /// another one can be shared with them alone).
    #[serde(default)]
    pub drive: Option<String>,
}

impl Place {
    pub fn is_sound(&self) -> bool {
        is_file_id(&self.id) && self.drive.as_deref().is_none_or(is_file_id)
    }

    fn folder(item: Item, drive: Option<String>) -> Self {
        Self {
            kind: PlaceKind::Folder,
            id: item.id,
            name: item.name,
            drive,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "is", content = "places")]
pub enum Choice {
    /// My Drive, what is shared with the person, and every shared drive.
    Everything,
    Places(Vec<Place>),
}

/// What there is to choose from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Places {
    /// The root folder of My Drive.
    pub mine: Place,
    pub shared: Vec<Place>,
    pub drives: Vec<Place>,
}

/// Everything in what was chosen, complete.
#[derive(Debug, Default)]
pub struct Listing {
    pub files: BTreeMap<String, Item>,
    /// Shortcuts that lead to a folder, or to a file the person cannot open.
    pub shortcuts: BTreeMap<String, Item>,
    pub folders: BTreeSet<String>,
    /// Names of the chosen places that are not in Drive any more.
    pub gone: Vec<String>,
}

// ── The client ──────────────────────────────────────────────────────

#[derive(Clone)]
pub struct DriveApi {
    http: reqwest::Client,
    base: Url,
    session: Arc<Session>,
    /// The first wait after a refusal; it doubles.
    pace: Duration,
}

impl fmt::Debug for DriveApi {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DriveApi").finish_non_exhaustive()
    }
}

/// Google sends a download on to another of its own hosts, at most.
fn is_googles(url: &Url) -> bool {
    let host = url.host_str().unwrap_or_default();
    let ours = ["googleapis.com", "googleusercontent.com", "google.com"];
    url.scheme() == "https"
        && ours
            .iter()
            .any(|domain| host == *domain || host.ends_with(&format!(".{domain}")))
}

fn offline(error: reqwest::Error) -> DriveError {
    DriveError::Offline(error.without_url().to_string())
}

/// What to do about an answer that is not 200.
enum Trouble {
    /// Ask again, after what Google says when it says.
    Wait(Option<Duration>, DriveError),
    Renew,
    Stop(DriveError),
}

impl DriveApi {
    pub fn new(session: Arc<Session>) -> Result<Self, String> {
        Self::with_pace(session, Duration::from_secs(1))
    }

    pub fn with_pace(session: Arc<Session>, pace: Duration) -> Result<Self, String> {
        let follow = reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() < 5 && is_googles(attempt.url()) {
                attempt.follow()
            } else {
                attempt.stop()
            }
        });
        let http = reqwest::Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .read_timeout(READ_TIMEOUT)
            .redirect(follow)
            .user_agent(concat!("Shodh/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| e.without_url().to_string())?;
        Ok(Self {
            http,
            base: session.oauth.google().api.clone(),
            session,
            pace,
        })
    }

    pub fn session(&self) -> &Arc<Session> {
        &self.session
    }

    /// GET `path`, again and again as Google asks for it.
    async fn get(&self, path: &str, query: &[(&str, &str)]) -> Result<Response, DriveError> {
        let mut url = self.base.join(path).map_err(|_| DriveError::Unreadable)?;
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }
        let mut refused: Option<Access> = None;
        let mut tries = 0;
        loop {
            let access = self.session.access(refused.as_ref()).await?;
            let sent = self
                .http
                .get(url.clone())
                .header(AUTHORIZATION, format!("Bearer {}", access.secret()))
                .send()
                .await;
            let trouble = match sent {
                Ok(answer) if answer.status().as_u16() == 200 => return Ok(answer),
                Ok(answer) => trouble(answer).await,
                Err(error) => Trouble::Wait(None, offline(error)),
            };
            match trouble {
                Trouble::Stop(error) => return Err(error),
                // Once: a second refusal is of a token Google has just made.
                Trouble::Renew if refused.is_some() => return Err(DriveError::Reconnect),
                Trouble::Renew => refused = Some(access),
                Trouble::Wait(asked, error) => {
                    tries += 1;
                    if tries >= TRIES {
                        return Err(error);
                    }
                    tokio::time::sleep(self.wait(tries, asked)).await;
                }
            }
        }
    }

    /// Before try `tries + 1`: doubling, with a part left to chance so that many
    /// computers do not come back at once; never sooner than Google asked.
    fn wait(&self, tries: u32, asked: Option<Duration>) -> Duration {
        let doubled = self.pace * 2u32.pow(tries.saturating_sub(1).min(8));
        let chance = self.pace.mul_f64(rand::thread_rng().gen_range(0.0..1.0));
        (doubled + chance)
            .max(asked.unwrap_or_default())
            .min(LONGEST_WAIT)
    }

    async fn json<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, &str)],
    ) -> Result<T, DriveError> {
        let answer = self.get(path, query).await?;
        let body = body(answer, MAX_JSON).await?;
        serde_json::from_slice(&body).map_err(|_| DriveError::Unreadable)
    }

    pub async fn user(&self) -> Result<User, DriveError> {
        let fields = "user(displayName,emailAddress,permissionId)";
        let about: About = self.json("about", &[("fields", fields)]).await?;
        if about.user.permission_id.is_empty() {
            return Err(DriveError::Unreadable);
        }
        Ok(about.user)
    }

    async fn item(&self, id: &str) -> Result<Item, DriveError> {
        let query = [("fields", FILE_FIELDS), ("supportsAllDrives", "true")];
        let item: Item = self.json(&format!("files/{id}"), &query).await?;
        sound(item)
    }

    /// All files that `query` finds, within the shared drive when one is given.
    async fn find(&self, query: &str, drive: Option<&str>) -> Result<Vec<Item>, DriveError> {
        let fields = format!("nextPageToken,incompleteSearch,files({FILE_FIELDS})");
        let mut found = Vec::new();
        let mut page: Option<String> = None;
        loop {
            let mut asked = vec![
                ("q", query),
                ("fields", fields.as_str()),
                ("pageSize", PAGE),
                ("spaces", "drive"),
                ("supportsAllDrives", "true"),
                ("includeItemsFromAllDrives", "true"),
            ];
            if let Some(drive) = drive {
                asked.extend([("corpora", "drive"), ("driveId", drive)]);
            }
            if let Some(page) = &page {
                asked.push(("pageToken", page));
            }
            let answer: FilePage = self.json("files", &asked).await?;
            if answer.incomplete_search {
                return Err(DriveError::Incomplete);
            }
            for item in answer.files {
                found.push(sound(item)?);
            }
            page = next(page, answer.next_page_token)?;
            if page.is_none() {
                return Ok(found);
            }
        }
    }

    async fn drives(&self) -> Result<Vec<SharedDrive>, DriveError> {
        let mut found = Vec::new();
        let mut page: Option<String> = None;
        loop {
            let mut asked = vec![
                ("fields", "nextPageToken,drives(id,name)"),
                ("pageSize", "100"),
            ];
            if let Some(page) = &page {
                asked.push(("pageToken", page));
            }
            let answer: DrivePage = self.json("drives", &asked).await?;
            if answer.drives.iter().any(|d| !is_file_id(&d.id)) {
                return Err(DriveError::Unreadable);
            }
            found.extend(answer.drives);
            page = next(page, answer.next_page_token)?;
            if page.is_none() {
                return Ok(found);
            }
        }
    }

    // ── Choosing ────────────────────────────────────────────────────

    pub async fn places(&self) -> Result<Places, DriveError> {
        let shared = format!("sharedWithMe = true and trashed = false and mimeType = '{FOLDER}'");
        let drives = self.drives().await?;
        let mut shared: Vec<Place> = self
            .find(&shared, None)
            .await?
            .into_iter()
            .map(|item| {
                let member = |id: &String| drives.iter().any(|drive| drive.id == *id);
                let drive = item.drive_id.clone().filter(member);
                Place::folder(item, drive)
            })
            .collect();
        by_name(&mut shared);
        let mut drives: Vec<Place> = drives
            .into_iter()
            .map(|drive| Place {
                kind: PlaceKind::Drive,
                id: drive.id,
                name: drive.name,
                drive: None,
            })
            .collect();
        by_name(&mut drives);
        Ok(Places {
            mine: Place::folder(self.item("root").await?, None),
            shared,
            drives,
        })
    }

    /// The folders right inside `place`.
    pub async fn folders_in(&self, place: &Place) -> Result<Vec<Place>, DriveError> {
        let query = format!(
            "'{}' in parents and trashed = false and mimeType = '{FOLDER}'",
            place.id
        );
        let drive = match place.kind {
            PlaceKind::Drive => Some(place.id.as_str()),
            PlaceKind::Folder => place.drive.as_deref(),
        };
        let found = self.find(&query, drive).await?;
        let mut folders: Vec<Place> = found
            .into_iter()
            .map(|item| Place::folder(item, drive.map(str::to_string)))
            .collect();
        by_name(&mut folders);
        Ok(folders)
    }

    // ── Listing ─────────────────────────────────────────────────────

    /// The shared drives `choice` reaches into, of those the person is a member of. Each has
    /// a log of changes of its own.
    pub async fn drives_of(&self, choice: &Choice) -> Result<BTreeSet<String>, DriveError> {
        let reaches = |id: &str| match choice {
            Choice::Everything => true,
            Choice::Places(places) => places.iter().any(|place| match place.kind {
                PlaceKind::Drive => place.id == id,
                PlaceKind::Folder => place.drive.as_deref() == Some(id),
            }),
        };
        let none = match choice {
            Choice::Everything => false,
            Choice::Places(places) => places
                .iter()
                .all(|place| place.kind == PlaceKind::Folder && place.drive.is_none()),
        };
        if none {
            return Ok(BTreeSet::new());
        }
        let member = self.drives().await?.into_iter().map(|drive| drive.id);
        Ok(member.filter(|id| reaches(id)).collect())
    }

    /// Everything in `choice`, or an error: never a part of it. `member` is what
    /// [`Self::drives_of`] says.
    pub async fn listing(
        &self,
        choice: &Choice,
        member: &BTreeSet<String>,
    ) -> Result<Listing, DriveError> {
        let mut listing = Listing::default();
        let mut shortcuts = Vec::new();
        // Folders to look into, by the shared drive they are in.
        let mut ahead: BTreeMap<Option<String>, VecDeque<String>> = BTreeMap::new();
        let mut drives = Vec::new();
        let mut found = Vec::new();
        match choice {
            Choice::Everything => {
                found.push(self.item("root").await?);
                found.extend(
                    self.find("sharedWithMe = true and trashed = false", None)
                        .await?,
                );
                drives.extend(member.iter().cloned());
            }
            Choice::Places(places) => {
                for place in places {
                    let there = match place.kind {
                        PlaceKind::Folder => match self.item(&place.id).await {
                            Ok(item) if item.trashed || !item.is_folder() => false,
                            Ok(item) => {
                                found.push(item);
                                true
                            }
                            Err(DriveError::NotFound) => false,
                            Err(error) => return Err(error),
                        },
                        PlaceKind::Drive => {
                            let there = member.contains(&place.id);
                            if there {
                                drives.push(place.id.clone());
                            }
                            there
                        }
                    };
                    if !there {
                        listing.gone.push(place.name.clone());
                    }
                }
            }
        }
        for drive in drives {
            // The drive's own root folder has the drive's id.
            listing.folders.insert(drive.clone());
            for item in self.find("trashed = false", Some(&drive)).await? {
                // Whole, so its folders need no look of their own.
                if item.is_folder() {
                    listing.folders.insert(item.id);
                } else {
                    listing.take(item, &mut shortcuts);
                }
            }
        }
        loop {
            for item in found.drain(..) {
                if !item.is_folder() {
                    listing.take(item, &mut shortcuts);
                } else if !item.trashed && listing.folders.insert(item.id.clone()) {
                    let drive = item.drive_id.filter(|id| member.contains(id));
                    ahead.entry(drive).or_default().push_back(item.id);
                }
            }
            let Some((drive, mut folders)) = ahead.pop_first() else {
                break;
            };
            let some: Vec<String> = folders
                .drain(..folders.len().min(FOLDERS_AT_ONCE))
                .map(|id| format!("'{id}' in parents"))
                .collect();
            let query = format!("({}) and trashed = false", some.join(" or "));
            found = self.find(&query, drive.as_deref()).await?;
            if !folders.is_empty() {
                ahead.insert(drive, folders);
            }
        }
        for item in shortcuts {
            let target = item.shortcut().flatten().map(str::to_string);
            let file = match target {
                Some(id) if listing.files.contains_key(&id) => continue,
                Some(id) if is_file_id(&id) => match self.item(&id).await {
                    Ok(file) if !file.trashed && !file.is_folder() => Some(file),
                    Ok(_) => None,
                    Err(error) if error.of_one_file() => None,
                    Err(error) => return Err(error),
                },
                _ => None,
            };
            match file {
                Some(file) => listing.files.insert(file.id.clone(), file),
                None => listing.shortcuts.insert(item.id.clone(), item),
            };
        }
        Ok(listing)
    }

    // ── What changed ────────────────────────────────────────────────

    /// Where the changes from now on begin, for the person's own log or a shared drive's.
    pub async fn now(&self, drive: Option<&str>) -> Result<String, DriveError> {
        let mut asked = vec![("fields", "startPageToken"), ("supportsAllDrives", "true")];
        if let Some(drive) = drive {
            asked.push(("driveId", drive));
        }
        let token: StartToken = self.json("changes/startPageToken", &asked).await?;
        Ok(token.start_page_token)
    }

    /// What changed since `token`, and the token for the next time.
    pub async fn changes(
        &self,
        drive: Option<&str>,
        token: &str,
    ) -> Result<(Vec<Change>, String), DriveError> {
        let fields = format!(
            "nextPageToken,newStartPageToken,changes(removed,fileId,driveId,file({FILE_FIELDS}))"
        );
        let mut found = Vec::new();
        let mut page = token.to_string();
        loop {
            let mut asked = vec![
                ("pageToken", page.as_str()),
                ("fields", fields.as_str()),
                ("pageSize", PAGE),
                ("spaces", "drive"),
                ("includeRemoved", "true"),
                ("supportsAllDrives", "true"),
                ("includeItemsFromAllDrives", "true"),
            ];
            if let Some(drive) = drive {
                asked.push(("driveId", drive));
            }
            let answer: ChangePage = self.json("changes", &asked).await?;
            found.extend(answer.changes);
            match (answer.next_page_token, answer.new_start_page_token) {
                (Some(next), _) if next != page => page = next,
                (None, Some(token)) => return Ok((found, token)),
                _ => return Err(DriveError::Unreadable),
            }
        }
    }

    // ── Files ───────────────────────────────────────────────────────

    /// The file `id` as it is, to `to`. No more than `limit` bytes are written.
    pub async fn download(&self, id: &str, limit: u64, to: &Path) -> Result<(), DriveError> {
        let query = [("alt", "media"), ("supportsAllDrives", "true")];
        self.fetch(&format!("files/{id}"), &query, limit, to).await
    }

    /// A document of Google's own, as a file of type `mime`.
    pub async fn export(
        &self,
        id: &str,
        mime: &str,
        limit: u64,
        to: &Path,
    ) -> Result<(), DriveError> {
        let path = format!("files/{id}/export");
        self.fetch(&path, &[("mimeType", mime)], limit, to).await
    }

    async fn fetch(
        &self,
        path: &str,
        query: &[(&str, &str)],
        limit: u64,
        to: &Path,
    ) -> Result<(), DriveError> {
        let mut tries = 0;
        loop {
            let answer = self.get(path, query).await?;
            match write(answer, limit, to).await {
                // Broken off in the middle: from the start again.
                Err(DriveError::Offline(reason)) => {
                    tries += 1;
                    if tries >= TRIES {
                        return Err(DriveError::Offline(reason));
                    }
                    tokio::time::sleep(self.wait(tries, None)).await;
                }
                done => return done,
            }
        }
    }
}

impl Listing {
    fn take(&mut self, item: Item, shortcuts: &mut Vec<Item>) {
        if item.trashed {
            return;
        }
        if item.shortcut().is_some() {
            shortcuts.push(item);
        } else {
            self.files.insert(item.id.clone(), item);
        }
    }
}

fn by_name(places: &mut [Place]) {
    places.sort_by_key(|place| place.name.to_lowercase());
}

/// An item whose id can be used.
fn sound(item: Item) -> Result<Item, DriveError> {
    let ids = item.drive_id.iter().chain(&item.parents);
    if is_file_id(&item.id) && ids.into_iter().all(|id| is_file_id(id)) {
        Ok(item)
    } else {
        Err(DriveError::Unreadable)
    }
}

/// The next page to ask for. The same one again would never end.
fn next(this: Option<String>, next: Option<String>) -> Result<Option<String>, DriveError> {
    if next.is_some() && next == this {
        return Err(DriveError::Unreadable);
    }
    Ok(next)
}

async fn body(mut answer: Response, most: usize) -> Result<Vec<u8>, DriveError> {
    let mut body = Vec::new();
    while let Some(part) = answer.chunk().await.map_err(offline)? {
        if body.len() + part.len() > most {
            return Err(DriveError::Unreadable);
        }
        body.extend_from_slice(&part);
    }
    Ok(body)
}

async fn write(mut answer: Response, limit: u64, to: &Path) -> Result<(), DriveError> {
    let disk = |e: std::io::Error| DriveError::Disk(e.to_string());
    let mut file = tokio::fs::File::create(to).await.map_err(disk)?;
    let mut written = 0;
    while let Some(part) = answer.chunk().await.map_err(offline)? {
        written += part.len() as u64;
        if written > limit {
            let megabytes = limit / crate::processing::limits::MIB;
            return Err(DriveError::TooLarge(format!(
                "Too large to index (limit {megabytes} MB)"
            )));
        }
        file.write_all(&part).await.map_err(disk)?;
    }
    file.flush().await.map_err(disk)
}

/// The seconds or the date of a `Retry-After`.
fn retry_after(answer: &Response) -> Option<Duration> {
    let value = answer.headers().get(RETRY_AFTER)?.to_str().ok()?.trim();
    if let Ok(seconds) = value.parse() {
        return Some(Duration::from_secs(seconds));
    }
    let at = DateTime::parse_from_rfc2822(value).ok()?;
    (at.with_timezone(&Utc) - Utc::now()).to_std().ok()
}

async fn trouble(answer: Response) -> Trouble {
    let status = answer.status().as_u16();
    let asked = retry_after(&answer);
    match status {
        401 => return Trouble::Renew,
        404 => return Trouble::Stop(DriveError::NotFound),
        429 => return Trouble::Wait(asked, DriveError::Busy),
        500..=599 => {
            let error = DriveError::Offline(format!("HTTP {status}"));
            return Trouble::Wait(asked, error);
        }
        _ => {}
    }
    let reason = body(answer, MAX_JSON)
        .await
        .ok()
        .and_then(|body| serde_json::from_slice::<serde_json::Value>(&body).ok())
        .and_then(|value| {
            let reason = value["error"]["errors"][0]["reason"].as_str()?;
            Some(reason.to_string())
        })
        .unwrap_or_default();
    if status != 403 {
        // A page or changes token Google no longer takes comes here too (400, 410).
        return Trouble::Stop(DriveError::Refused(format!("Google refused it ({status})")));
    }
    let words = match reason.as_str() {
        "rateLimitExceeded" | "userRateLimitExceeded" | "sharingRateLimitExceeded" => {
            return Trouble::Wait(asked, DriveError::Busy);
        }
        // Tomorrow, not in a minute.
        "dailyLimitExceeded" | "quotaExceeded" => return Trouble::Stop(DriveError::Busy),
        "exportSizeLimitExceeded" => {
            format!("Too large for Google to export (limit {EXPORT_LIMIT})")
        }
        "cannotDownloadAbusiveFile" => "Google says this file is harmful".to_string(),
        "cannotDownloadFile" | "downloadQuotaExceeded" | "fileNotDownloadable" => {
            "Google does not let this file be downloaded".to_string()
        }
        "cannotExportFile" | "fileNotExportable" => {
            "Google does not let this file be exported".to_string()
        }
        "domainPolicy" => "Your organisation does not allow it".to_string(),
        "insufficientFilePermissions" | "appNotAuthorizedToFile" | "forbidden" => {
            "Its owner does not allow it".to_string()
        }
        "accessNotConfigured" => {
            "Google Drive is not switched on for this copy of Shodh".to_string()
        }
        _ => "Google refused it (403)".to_string(),
    };
    Trouble::Stop(DriveError::Refused(words))
}
