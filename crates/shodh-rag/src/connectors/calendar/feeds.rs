//! The copies of linked calendars this computer holds.
//!
//! Each calendar has a random id. Under it the password store holds the address, and the
//! folder holds the last good copy (`<id>.ics`) and what is known about it (`<id>.json`).
//! Neither file holds the address. A copy is read when it is first asked for.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};

use super::address::SecretAddress;
use super::feed::{self, FeedError, Fetch, Validators};
use super::parse::{parse, Calendar};
use crate::harness::web::client::SafeClient;

/// Where the addresses are kept: the system's password store in the app.
pub trait Secrets: Send + Sync {
    fn load(&self, id: &str) -> Result<Option<String>, String>;
    fn store(&self, id: &str, address: &str) -> Result<(), String>;
    fn remove(&self, id: &str) -> Result<(), String>;
}

/// How current a copy is.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Freshness {
    validators: Validators,
    /// When the service last gave this copy, or said it is still the current one.
    pub updated: Option<DateTime<Utc>>,
    /// When it was last asked.
    pub tried: Option<DateTime<Utc>>,
    /// Why the last try failed; the copy is then an older one.
    pub error: Option<FeedError>,
}

/// A copy of a calendar.
#[derive(Debug, Clone, Default)]
pub struct Held {
    pub calendar: Arc<Calendar>,
    pub freshness: Freshness,
}

/// A feed that was fetched and read, before it is linked.
pub struct Checked {
    body: String,
    validators: Validators,
    pub calendar: Calendar,
}

pub struct Feeds {
    dir: PathBuf,
    client: SafeClient,
    secrets: Arc<dyn Secrets>,
    held: Mutex<HashMap<String, Held>>,
    /// One fetch at a time: two askers share one request.
    turn: tokio::sync::Mutex<()>,
}

impl Feeds {
    /// The copies kept in `dir`. Nothing is read or fetched yet.
    pub fn new(dir: &Path, secrets: Arc<dyn Secrets>) -> Self {
        Self::with_client(dir, secrets, feed::client())
    }

    pub(super) fn with_client(dir: &Path, secrets: Arc<dyn Secrets>, client: SafeClient) -> Self {
        Self {
            dir: dir.to_path_buf(),
            client,
            secrets,
            held: Mutex::new(HashMap::new()),
            turn: tokio::sync::Mutex::new(()),
        }
    }

    /// Fetch and read the feed at `address` without keeping anything.
    pub async fn check(&self, address: &SecretAddress) -> Result<Checked, FeedError> {
        match feed::fetch(&self.client, address, &Validators::default()).await? {
            Fetch::New { body, validators } => {
                let (body, calendar) = read(body).await?;
                Ok(Checked {
                    body,
                    validators,
                    calendar,
                })
            }
            Fetch::Unchanged => Err(FeedError::NotACalendar),
        }
    }

    /// The calendar among `ids` that already has `address`.
    pub async fn linked_as(
        &self,
        ids: Vec<String>,
        address: &SecretAddress,
    ) -> Result<Option<String>, String> {
        let (secrets, address) = (self.secrets.clone(), address.clone());
        blocking(move || {
            for id in ids {
                if secrets.load(&id)?.as_deref() == Some(address.expose()) {
                    return Ok(Some(id));
                }
            }
            Ok(None)
        })
        .await
    }

    /// Link `checked` as `id`: its address goes to the password store, its copy to disk.
    pub async fn keep(
        &self,
        id: &str,
        address: &SecretAddress,
        checked: Checked,
        now: DateTime<Utc>,
    ) -> Result<(), String> {
        let _turn = self.turn.lock().await;
        let (secrets, address, name) = (self.secrets.clone(), address.clone(), id.to_string());
        blocking(move || secrets.store(&name, address.expose())).await?;
        let freshness = Freshness {
            validators: checked.validators,
            updated: Some(now),
            tried: Some(now),
            error: None,
        };
        self.write(id, Some(checked.body), freshness.clone())
            .await
            .map_err(|e| format!("The calendar could not be saved: {e}"))?;
        self.hold(
            id,
            Held {
                calendar: Arc::new(checked.calendar),
                freshness,
            },
        );
        Ok(())
    }

    /// The copy of `id`, as last fetched. An empty one when there is none.
    pub async fn held(&self, id: &str) -> Held {
        if let Some(held) = self.lock().get(id) {
            return held.clone();
        }
        let (body, notes) = (self.file(id, "ics"), self.file(id, "json"));
        let read = tokio::task::spawn_blocking(move || {
            let freshness = std::fs::read(notes)
                .ok()
                .and_then(|text| serde_json::from_slice::<Freshness>(&text).ok());
            let calendar = std::fs::read_to_string(body)
                .ok()
                .and_then(|text| parse(&text).ok());
            match calendar {
                Some(calendar) => Held {
                    calendar: Arc::new(calendar),
                    freshness: freshness.unwrap_or_default(),
                },
                // Without its copy, what is known about it says nothing: fetch it whole.
                None => Held::default(),
            }
        })
        .await
        .unwrap_or_default();
        self.lock().entry(id.to_string()).or_insert(read).clone()
    }

    /// Ask the service for a newer copy of `id`, unless it was asked less than `patience`
    /// ago. Whatever goes wrong, the copy held stays.
    pub async fn refresh(&self, id: &str, patience: Duration, now: DateTime<Utc>) -> Held {
        let _turn = self.turn.lock().await;
        let mut held = self.held(id).await;
        // A clock set back must not stop refreshing.
        let waited = held
            .freshness
            .tried
            .is_none_or(|tried| tried > now || now - tried >= patience);
        if !waited {
            return held;
        }
        let mut body = None;
        held.freshness.tried = Some(now);
        match self.fetch(id, &held.freshness.validators).await {
            Ok(None) => {
                held.freshness.updated = Some(now);
                held.freshness.error = None;
            }
            Ok(Some((text, validators, calendar))) => {
                body = Some(text);
                held.calendar = Arc::new(calendar);
                held.freshness = Freshness {
                    validators,
                    updated: Some(now),
                    tried: Some(now),
                    error: None,
                };
            }
            Err(error) => held.freshness.error = Some(error),
        }
        if held.freshness.updated.is_none()
            && held.freshness.error == Some(FeedError::AddressMissing)
        {
            // Neither an address nor a copy: it was unlinked while this waited its turn.
            return held;
        }
        if let Err(e) = self.write(id, body, held.freshness.clone()).await {
            tracing::warn!(target: "shodh::calendar", error = %e, "a linked calendar's copy could not be saved");
        }
        self.hold(id, held.clone());
        held
    }

    async fn fetch(
        &self,
        id: &str,
        validators: &Validators,
    ) -> Result<Option<(String, Validators, Calendar)>, FeedError> {
        let (secrets, name) = (self.secrets.clone(), id.to_string());
        let stored = blocking(move || secrets.load(&name)).await;
        let address = match stored {
            Ok(Some(text)) => SecretAddress::parse(&text).map_err(|_| FeedError::AddressMissing)?,
            Ok(None) => return Err(FeedError::AddressMissing),
            Err(e) => {
                tracing::warn!(target: "shodh::calendar", error = %e, "a linked calendar's address could not be read");
                return Err(FeedError::AddressMissing);
            }
        };
        match feed::fetch(&self.client, &address, validators).await? {
            Fetch::Unchanged => Ok(None),
            Fetch::New { body, validators } => {
                let (body, calendar) = read(body).await?;
                Ok(Some((body, validators, calendar)))
            }
        }
    }

    /// Forget `id`: its address and its copy.
    pub async fn forget(&self, id: &str) -> Result<(), String> {
        let _turn = self.turn.lock().await;
        self.lock().remove(id);
        let (secrets, name) = (self.secrets.clone(), id.to_string());
        let files = [self.file(id, "ics"), self.file(id, "json")];
        blocking(move || {
            secrets.remove(&name)?;
            for file in files {
                match std::fs::remove_file(&file) {
                    Ok(()) => {}
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                    Err(e) => return Err(format!("The calendar's copy could not be deleted: {e}")),
                }
            }
            Ok(())
        })
        .await
    }

    async fn write(
        &self,
        id: &str,
        body: Option<String>,
        freshness: Freshness,
    ) -> Result<(), String> {
        let (dir, copy, notes) = (
            self.dir.clone(),
            self.file(id, "ics"),
            self.file(id, "json"),
        );
        blocking(move || {
            let save = || -> io::Result<()> {
                std::fs::create_dir_all(&dir)?;
                if let Some(body) = body {
                    replace(&copy, body.as_bytes())?;
                }
                replace(&notes, &serde_json::to_vec(&freshness)?)
            };
            save().map_err(|e| e.to_string())
        })
        .await
    }

    fn hold(&self, id: &str, held: Held) {
        self.lock().insert(id.to_string(), held);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Held>> {
        self.held.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn file(&self, id: &str, extension: &str) -> PathBuf {
        self.dir.join(format!("{id}.{extension}"))
    }
}

/// Read a feed away from the threads that serve the app: a large one takes a moment.
async fn read(body: String) -> Result<(String, Calendar), FeedError> {
    tokio::task::spawn_blocking(move || {
        let calendar = parse(&body).map_err(|_| FeedError::Damaged)?;
        Ok((body, calendar))
    })
    .await
    .unwrap_or(Err(FeedError::Damaged))
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| e.to_string())?
}

/// Replace a file whole, so a crash leaves the old one or the new one.
fn replace(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let new = path.with_extension("new");
    std::fs::write(&new, bytes)?;
    std::fs::rename(&new, path)
}
