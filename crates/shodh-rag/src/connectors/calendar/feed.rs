//! Fetching a calendar's feed.

use std::time::Duration;

use super::address::SecretAddress;
use crate::harness::web::client::{SafeClient, WebError};

/// Largest feed read.
pub const MAX_FEED_BYTES: u64 = 20 * 1024 * 1024;
/// Longest a request may take.
const TIMEOUT: Duration = Duration::from_secs(20);

/// What the server said about the copy we hold, sent back so it can answer "not changed".
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Validators {
    pub etag: Option<String>,
    pub last_modified: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fetch {
    /// The copy we hold is current.
    Unchanged,
    New {
        body: String,
        validators: Validators,
    },
}

/// Why a feed could not be read. Built from [`WebError`] by kind only: that error's text can
/// contain the address, which must reach no log, event or model.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, thiserror::Error, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "camelCase")]
pub enum FeedError {
    #[error("No connection to the calendar.")]
    Offline,
    #[error("The calendar took too long to answer.")]
    Timeout,
    #[error("The address no longer works. Paste the current one.")]
    AddressRefused,
    /// Not in the password store any more, or it cannot be read.
    #[error("The saved address is missing. Paste it again.")]
    AddressMissing,
    #[error("The calendar service is busy. Shodh tries again later.")]
    Busy,
    #[error("This calendar is too large to read.")]
    TooLarge,
    #[error("That address does not lead to a calendar.")]
    NotACalendar,
    #[error("The calendar arrived incomplete. Shodh tries again later.")]
    Damaged,
    #[error("That address leads somewhere Shodh does not connect to.")]
    Blocked,
}

impl From<&WebError> for FeedError {
    fn from(error: &WebError) -> Self {
        match error {
            WebError::Unresolvable(_) | WebError::Unreachable(_) | WebError::Http(_) => {
                Self::Offline
            }
            WebError::Timeout => Self::Timeout,
            WebError::TooLarge { .. } => Self::TooLarge,
            WebError::Blocked { .. }
            | WebError::NotHttps(_)
            | WebError::Credentials
            | WebError::UnsupportedScheme(_) => Self::Blocked,
            WebError::Status { status } => of_status(*status),
            WebError::InvalidUrl(_)
            | WebError::Redirected(_)
            | WebError::TooManyRedirects
            | WebError::BadRedirect => Self::NotACalendar,
        }
    }
}

fn of_status(status: u16) -> FeedError {
    match status {
        401 | 403 | 404 | 410 => FeedError::AddressRefused,
        408 | 429 | 500..=599 => FeedError::Busy,
        _ => FeedError::NotACalendar,
    }
}

/// The client feeds are fetched with: public addresses over HTTPS only, every redirect
/// checked again.
pub fn client() -> SafeClient {
    restricted(SafeClient::system())
}

/// `client` with the limits every feed request has.
pub(super) fn restricted(client: SafeClient) -> SafeClient {
    client.https_only().with_timeout(TIMEOUT)
}

/// Fetch the feed at `address`, unless it is what `held` describes.
pub async fn fetch(
    client: &SafeClient,
    address: &SecretAddress,
    held: &Validators,
) -> Result<Fetch, FeedError> {
    let mut headers = vec![("accept".to_string(), "text/calendar, */*;q=0.1".to_string())];
    if let Some(etag) = &held.etag {
        headers.push(("if-none-match".into(), etag.clone()));
    }
    if let Some(date) = &held.last_modified {
        headers.push(("if-modified-since".into(), date.clone()));
    }
    let answer = client
        .get(address.expose(), headers)
        .await
        .map_err(|e| FeedError::from(&e))?;
    match answer.status {
        304 if *held != Validators::default() => return Ok(Fetch::Unchanged),
        200 => {}
        other => return Err(of_status(other)),
    }
    let validators = Validators {
        etag: answer.header("etag").map(str::to_string),
        last_modified: answer.header("last-modified").map(str::to_string),
    };
    let bytes = answer
        .read_capped(MAX_FEED_BYTES)
        .await
        .map_err(|e| FeedError::from(&e))?;
    let body = String::from_utf8_lossy(&bytes).into_owned();
    let start = body.trim_start_matches('\u{feff}').trim_start();
    if !start
        .get(..15)
        .is_some_and(|s| s.eq_ignore_ascii_case("BEGIN:VCALENDAR"))
    {
        return Err(FeedError::NotACalendar);
    }
    Ok(Fetch::New { body, validators })
}
