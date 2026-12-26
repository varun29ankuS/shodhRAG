//! Talking to Tally: this computer only, one request at a time.
//!
//! Tally works on one request at a time and freezes for the person using it meanwhile, and
//! hanging up does not stop it. So a request holds its turn until Tally has answered it,
//! even when nobody waits for the answer any more; and after one that timed out, the next
//! first asks `/status` whether Tally is free again. Nothing is ever sent twice.

use std::net::Ipv4Addr;
use std::sync::Arc;
use std::time::Duration;

use reqwest::header::CONTENT_TYPE;
use tokio::sync::{oneshot, Mutex};
use tokio::time::timeout;

use crate::error::TallyError;
use crate::request::Request;
use crate::xml;

/// How long and how much.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// To reach the port.
    pub connect: Duration,
    /// For a whole answer.
    pub answer: Duration,
    /// For `/status`.
    pub status: Duration,
    /// For the requests before this one.
    pub queue: Duration,
    /// The most bytes of one answer.
    pub bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            connect: Duration::from_secs(3),
            answer: Duration::from_secs(90),
            status: Duration::from_secs(8),
            queue: Duration::from_secs(100),
            bytes: 64 * 1024 * 1024,
        }
    }
}

/// Whether the last request ran out of time and Tally may still be working on it.
#[derive(Default)]
struct Turn {
    unanswered: bool,
}

struct Inner {
    http: reqwest::Client,
    address: String,
    limits: Limits,
    turn: Mutex<Turn>,
}

/// Tally's server on one port of this computer.
#[derive(Clone)]
pub struct Client {
    inner: Arc<Inner>,
}

impl Client {
    /// Nothing is sent yet.
    pub fn new(port: u16, limits: Limits) -> Result<Self, TallyError> {
        let http = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            // A kept connection could make the library send a request again.
            .pool_max_idle_per_host(0)
            .connect_timeout(limits.connect)
            .http1_only()
            .build()
            .map_err(|_| TallyError::BadRequest("The connection could not be set up.".into()))?;
        Ok(Self {
            inner: Arc::new(Inner {
                http,
                address: format!("http://{}:{port}", Ipv4Addr::LOCALHOST),
                limits,
                turn: Mutex::default(),
            }),
        })
    }

    /// Sends `request` when its turn comes and returns the answer's text. Dropping this
    /// before then sends nothing; dropping it later leaves Tally to finish.
    pub async fn send(&self, request: Request) -> Result<String, TallyError> {
        let (answer, waiting) = oneshot::channel();
        let inner = self.inner.clone();
        tokio::spawn(async move {
            let Ok(mut turn) = timeout(inner.limits.queue, inner.turn.lock()).await else {
                let _ = answer.send(Err(TallyError::Busy));
                return;
            };
            if answer.is_closed() {
                return;
            }
            let result = inner.take_turn(&request, &mut turn).await;
            // Nobody may be waiting any more; the turn was still this request's.
            let _ = answer.send(result);
        });
        waiting.await.unwrap_or(Err(TallyError::Busy))
    }
}

impl Inner {
    async fn take_turn(&self, request: &Request, turn: &mut Turn) -> Result<String, TallyError> {
        if turn.unanswered && *request != Request::Status {
            self.ask(&Request::Status, turn).await?;
        }
        self.ask(request, turn).await
    }

    async fn ask(&self, request: &Request, turn: &mut Turn) -> Result<String, TallyError> {
        let limit = match request {
            Request::Status => self.limits.status,
            _ => self.limits.answer,
        };
        // Until Tally has answered, it may be working on this.
        turn.unanswered = true;
        match timeout(limit, self.exchange(request)).await {
            Err(_) => Err(TallyError::Busy),
            Ok(Err(TallyError::TooLarge)) => Err(TallyError::TooLarge),
            Ok(result) => {
                turn.unanswered = false;
                result
            }
        }
    }

    async fn exchange(&self, request: &Request) -> Result<String, TallyError> {
        let builder = match request.body() {
            None => self.http.get(format!("{}/status", self.address)),
            // UTF-16 with its mark: in any other charset Tally answers `?` for Indian
            // scripts and the rupee sign.
            Some(body) => self
                .http
                .post(&self.address)
                .header(CONTENT_TYPE, "text/xml; charset=utf-16")
                .body(
                    std::iter::once(0xFEFF)
                        .chain(body.encode_utf16())
                        .flat_map(u16::to_le_bytes)
                        .collect::<Vec<u8>>(),
                ),
        };
        let mut response = builder.send().await.map_err(|e| {
            if e.is_connect() {
                TallyError::NotRunning
            } else if *request == Request::Status {
                TallyError::OtherProgram
            } else {
                TallyError::BrokenAnswer("no answer")
            }
        })?;
        // A redirect is not followed: Tally sends none.
        if !response.status().is_success() {
            return Err(TallyError::OtherProgram);
        }
        let charset = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| TallyError::BrokenAnswer("cut short"))?
        {
            if bytes.len() + chunk.len() > self.limits.bytes {
                return Err(TallyError::TooLarge);
            }
            bytes.extend_from_slice(&chunk);
        }
        xml::decode(&bytes, charset.as_deref())
    }
}
