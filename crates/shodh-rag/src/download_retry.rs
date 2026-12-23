//! When an interrupted download is tried again: which failures pass by themselves, how
//! often, and how long to wait. The downloads themselves are in
//! [`crate::embeddings::model_store`] and [`crate::harness::sidecar`].

use std::time::Duration;

use chrono::{DateTime, Utc};
use reqwest::header::{HeaderMap, RETRY_AFTER};
use reqwest::StatusCode;

/// The waits before each new try.
const WAITS: [Duration; 4] = [
    Duration::from_secs(2),
    Duration::from_secs(5),
    Duration::from_secs(15),
    Duration::from_secs(30),
];

/// The longest wait a server may ask for (`Retry-After`). Asked for more, the download
/// ends with its reason: going on sooner would ignore the server, and nobody should watch
/// a download that stands still for an hour.
const LONGEST_WAIT: Duration = Duration::from_secs(120);

/// After this many new bytes the tries start over: a large file may well meet more than a
/// few dropped connections on its way.
const PROGRESS: u64 = 1 << 20;

/// A failure that may pass by itself.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Temporary {
    /// How long the server asked to be left alone.
    pub after: Option<Duration>,
}

/// The tries left to one file.
#[derive(Debug)]
pub struct Retries {
    used: usize,
    furthest: u64,
}

impl Retries {
    /// For a file of which `arrived` bytes are on disk.
    pub fn new(arrived: u64) -> Self {
        Self {
            used: 0,
            furthest: arrived,
        }
    }

    /// How long to wait before the next try, or `None` to give up. `arrived` is how much
    /// of the file is on disk now.
    pub fn wait(&mut self, failure: Temporary, arrived: u64) -> Option<Duration> {
        if arrived >= self.furthest.saturating_add(PROGRESS) {
            self.used = 0;
            self.furthest = arrived;
        }
        let wait = failure
            .after
            .unwrap_or_default()
            .max(*WAITS.get(self.used)?);
        self.used += 1;
        (wait <= LONGEST_WAIT).then_some(wait)
    }
}

/// Whether an HTTP error status may pass: a time-out, too many requests, or the server's
/// own trouble. A missing or refused file does not.
pub fn of_status(status: StatusCode, headers: &HeaderMap) -> Option<Temporary> {
    let passes = status.is_server_error()
        || matches!(
            status,
            StatusCode::REQUEST_TIMEOUT | StatusCode::TOO_MANY_REQUESTS
        );
    passes.then(|| Temporary {
        after: headers
            .get(RETRY_AFTER)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| retry_after(value, Utc::now())),
    })
}

/// Whether a request that got no answer may get one later: no connection, no reply in
/// time, or a connection that broke. A request that can't be made as it is does not.
pub fn of_request(error: &reqwest::Error) -> Option<Temporary> {
    let never = error.is_builder() || error.is_redirect();
    (!never && (error.is_connect() || error.is_timeout() || error.is_request()))
        .then(Temporary::default)
}

/// `Retry-After`: seconds, or the time to come back at.
fn retry_after(value: &str, now: DateTime<Utc>) -> Option<Duration> {
    let value = value.trim();
    if let Ok(seconds) = value.parse() {
        return Some(Duration::from_secs(seconds));
    }
    let at = DateTime::parse_from_rfc2822(value).ok()?;
    Some((at.with_timezone(&Utc) - now).to_std().unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOON: Temporary = Temporary { after: None };

    fn asks(seconds: u64) -> Temporary {
        Temporary {
            after: Some(Duration::from_secs(seconds)),
        }
    }

    #[test]
    fn the_waits_grow_and_end() {
        let mut retries = Retries::new(0);
        for wait in WAITS {
            assert_eq!(retries.wait(SOON, 0), Some(wait));
        }
        assert!(WAITS.windows(2).all(|w| w[0] < w[1]));
        assert_eq!(retries.wait(SOON, PROGRESS - 1), None);
        assert_eq!(
            retries.wait(SOON, PROGRESS),
            Some(WAITS[0]),
            "it got further"
        );
        assert_eq!(
            retries.wait(SOON, PROGRESS),
            Some(WAITS[1]),
            "from there on, not from the start"
        );
    }

    #[test]
    fn a_server_that_asks_for_time_gets_it_or_the_download_ends() {
        let mut retries = Retries::new(0);
        assert_eq!(retries.wait(asks(40), 0), Some(Duration::from_secs(40)));
        assert_eq!(retries.wait(asks(0), 0), Some(WAITS[1]), "never sooner");
        assert_eq!(retries.wait(asks(120), 0), Some(LONGEST_WAIT));
        assert_eq!(retries.wait(asks(121), 0), None);
    }

    #[test]
    fn retry_after_is_seconds_or_a_time() {
        let now = DateTime::parse_from_rfc2822("Wed, 21 Oct 2026 07:28:00 GMT")
            .unwrap()
            .with_timezone(&Utc);
        let read = |value| retry_after(value, now).map(|d| d.as_secs());
        assert_eq!(read(" 30 "), Some(30));
        assert_eq!(read("Wed, 21 Oct 2026 07:29:30 GMT"), Some(90));
        assert_eq!(read("Wed, 21 Oct 2026 07:00:00 GMT"), Some(0), "gone by");
        assert_eq!(read("soon"), None);
        assert_eq!(read("-5"), None);
    }

    #[test]
    fn only_failures_that_pass_are_tried_again() {
        let mut headers = HeaderMap::new();
        for passes in [408, 429, 500, 502, 503, 504] {
            let status = StatusCode::from_u16(passes).unwrap();
            assert_eq!(of_status(status, &headers), Some(SOON), "{passes}");
        }
        for stays in [400, 401, 403, 404, 410, 416, 451] {
            let status = StatusCode::from_u16(stays).unwrap();
            assert_eq!(of_status(status, &headers), None, "{stays}");
        }
        headers.insert(RETRY_AFTER, "7".parse().unwrap());
        assert_eq!(
            of_status(StatusCode::TOO_MANY_REQUESTS, &headers),
            Some(asks(7))
        );
    }

    #[tokio::test]
    async fn a_refused_connection_may_pass_and_a_malformed_request_does_not() {
        // A port that was free a moment ago, on this computer: nothing listens there.
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .and_then(|l| l.local_addr())
            .unwrap()
            .port();
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let refused = client.get(format!("http://127.0.0.1:{port}/")).send().await;
        assert_eq!(of_request(&refused.unwrap_err()), Some(SOON));
        let malformed = client.get("not an address").send().await;
        assert_eq!(of_request(&malformed.unwrap_err()), None);
    }
}
