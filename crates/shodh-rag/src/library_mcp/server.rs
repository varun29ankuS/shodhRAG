//! The app's end: accepts bridges on the local channel, checks and limits
//! every request, runs it ([`super::library`]) and records it before the
//! answer leaves.

use std::collections::VecDeque;
use std::io;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use tokio::io::BufReader;
use tokio::sync::{RwLock, Semaphore};
use tokio::task::{JoinHandle, JoinSet};
use tokio_util::sync::CancellationToken;

use super::endpoint::{Endpoint, Listener, ServerStream};
use super::library::{self, Outcome};
use super::lock;
use super::wire::{
    read_line, write_line, Ask, Client, Line, Reply, Request, MAX_REQUEST_BYTES, WIRE_VERSION,
};
use crate::harness::truncate_chars;
use crate::RAGEngine;

const LOG: &str = "shodh::library_mcp";

/// Bridges connected at once; one more waits to be accepted.
const MAX_CONNECTIONS: usize = 32;
/// Requests worked on at once: a read parses its file again, and may read a
/// scan, so more would only slow the app down.
const MAX_RUNNING: usize = 4;
/// Requests answered per [`RATE_WINDOW`], from all apps together (an app
/// chooses its own name, so a limit per name would be no limit).
const MAX_PER_WINDOW: usize = 120;
const RATE_WINDOW: Duration = Duration::from_secs(60);
/// How long a connected bridge may take to send its request.
const REQUEST_WAIT: Duration = Duration::from_secs(10);
/// How long one request may take, waiting for a free place included.
const ANSWER_WAIT: Duration = Duration::from_secs(120);
/// How long the bridge has to take the reply before the connection closes.
const TAKE_WAIT: Duration = Duration::from_secs(10);
/// Pause after a failed accept, so an error that stays does not spin.
const ACCEPT_PAUSE: Duration = Duration::from_millis(200);
/// Longest name of another app shown and recorded.
const MAX_CLIENT_NAME: usize = 40;

/// What the person shares, as it is right now.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SharedScope {
    /// The sources (`space_id`s) of the shared workspaces.
    pub source_ids: Vec<String>,
    /// Single files of the shared workspaces, as paths.
    pub files: Vec<String>,
}

/// One request, as the Activity log keeps it: never the question, a document
/// or a path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Activity {
    /// The other app's own name for itself, cleaned ([`client_name`]).
    pub client: String,
    /// `connect`, or the tool's name ([`library::TOOLS`]); `unknown` for
    /// anything else.
    pub tool: &'static str,
    pub outcome: Outcome,
}

/// What the server needs from the app.
#[async_trait]
pub trait LibraryHost: Send + Sync + 'static {
    /// What is shared now, or why nothing is (shown to the other app). Asked
    /// before a request runs and again before its answer leaves.
    async fn scope(&self) -> Result<SharedScope, String>;
    fn engine(&self) -> Arc<RwLock<RAGEngine>>;
    fn record(&self, activity: Activity);
}

/// The other app's name for itself as one short line of visible text. It is
/// untrusted: control, formatting and direction characters are dropped.
pub fn client_name(name: &str) -> String {
    let visible: String = name
        .chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .filter(|&c| !c.is_control() && !invisible(c))
        .take(MAX_CLIENT_NAME * 8)
        .collect();
    let words: Vec<&str> = visible.split_whitespace().collect();
    if words.is_empty() {
        "Unknown app".to_string()
    } else {
        truncate_chars(&words.join(" "), MAX_CLIENT_NAME)
    }
}

/// Characters that show nothing, or change how the text around them shows.
fn invisible(c: char) -> bool {
    matches!(c,
        '\u{00AD}' | '\u{034F}' | '\u{061C}' | '\u{115F}' | '\u{1160}' | '\u{17B4}' | '\u{17B5}'
        | '\u{180B}'..='\u{180F}' | '\u{200B}'..='\u{200F}' | '\u{2028}'..='\u{202E}'
        | '\u{2060}'..='\u{206F}' | '\u{3164}' | '\u{FE00}'..='\u{FE0F}' | '\u{FEFF}'
        | '\u{FFA0}' | '\u{FFF0}'..='\u{FFFB}' | '\u{E0000}'..='\u{E0FFF}')
}

/// A sliding window over the last requests.
#[derive(Default)]
struct Rate {
    recent: VecDeque<Instant>,
    /// The window's first refusal was recorded.
    told: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum Pace {
    Go,
    /// Over the limit; `record` for the first refusal only, so a flood of
    /// requests does not become a flood of Activity entries.
    Wait {
        record: bool,
    },
}

impl Rate {
    fn check(&mut self, now: Instant) -> Pace {
        while self
            .recent
            .front()
            .is_some_and(|t| now.duration_since(*t) >= RATE_WINDOW)
        {
            self.recent.pop_front();
        }
        if self.recent.len() < MAX_PER_WINDOW {
            self.recent.push_back(now);
            self.told = false;
            return Pace::Go;
        }
        let record = !self.told;
        self.told = true;
        Pace::Wait { record }
    }
}

struct Shared {
    host: Arc<dyn LibraryHost>,
    running: Arc<Semaphore>,
    rate: Mutex<Rate>,
}

/// An Activity entry that is written whatever happens to its request: a
/// request the other app gave up on, or that sharing being turned off ended,
/// is recorded as stopped.
struct Entry {
    host: Arc<dyn LibraryHost>,
    activity: Option<Activity>,
}

impl Entry {
    fn finish(mut self, outcome: Outcome) {
        if let Some(activity) = &mut self.activity {
            activity.outcome = outcome;
        }
    }
}

impl Drop for Entry {
    fn drop(&mut self) {
        if let Some(activity) = self.activity.take() {
            self.host.record(activity);
        }
    }
}

/// The running server.
pub struct Server {
    stop: CancellationToken,
    task: JoinHandle<()>,
}

impl Server {
    /// Listen on `endpoint` for bridges. Must run inside a Tokio runtime.
    pub fn start(endpoint: &Endpoint, host: Arc<dyn LibraryHost>) -> io::Result<Self> {
        let listener = Listener::bind(endpoint)?;
        let stop = CancellationToken::new();
        let shared = Arc::new(Shared {
            host,
            running: Arc::new(Semaphore::new(MAX_RUNNING)),
            rate: Mutex::default(),
        });
        let task = tokio::spawn(accept_loop(listener, shared, stop.clone()));
        tracing::info!(target: LOG, "the library is shared with other apps on this computer");
        Ok(Self { stop, task })
    }

    /// Whether the server still listens.
    pub fn is_running(&self) -> bool {
        !self.task.is_finished()
    }

    /// Close every connection and the channel, without waiting for it.
    pub fn close(&self) {
        self.stop.cancel();
    }

    /// Close every connection and the channel; both are gone when this
    /// returns, so a new server can take the name.
    pub async fn stop(self) {
        self.stop.cancel();
        if let Err(e) = self.task.await {
            tracing::warn!(target: LOG, error = %e, "the library server ended abnormally");
        }
        tracing::info!(target: LOG, "the library is no longer shared");
    }
}

async fn accept_loop(mut listener: Listener, shared: Arc<Shared>, stop: CancellationToken) {
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            () = stop.cancelled() => break,
            Some(_) = connections.join_next(), if !connections.is_empty() => {}
            accepted = listener.accept(), if connections.len() < MAX_CONNECTIONS => match accepted {
                Ok(stream) => {
                    connections.spawn(connection(stream, shared.clone()));
                }
                Err(e) => {
                    tracing::debug!(target: LOG, error = %e, "a connection was not accepted");
                    tokio::time::sleep(ACCEPT_PAUSE).await;
                }
            },
        }
    }
    connections.shutdown().await;
}

/// One connection: a request, then its reply.
async fn connection(stream: ServerStream, shared: Arc<Shared>) {
    let (reader, mut writer) = tokio::io::split(stream);
    let mut reader = BufReader::new(reader);
    let line = tokio::time::timeout(REQUEST_WAIT, read_line(&mut reader, MAX_REQUEST_BYTES)).await;
    let reply = match line {
        Ok(Ok(Line::Full(line))) => {
            tokio::select! {
                reply = answer(&line, &shared) => reply,
                // The bridge sends nothing after its request: the connection
                // ending means the other app gave up.
                _ = read_line(&mut reader, 0) => return,
            }
        }
        Ok(Ok(Line::TooLong)) => refuse_unread(&shared, "The request is too long."),
        Ok(Ok(Line::End) | Err(_)) | Err(_) => return,
    };
    if let Err(e) = write_line(&mut writer, &reply).await {
        tracing::debug!(target: LOG, error = %e, "an answer was not delivered");
        return;
    }
    // Closing a pipe can drop what the other end has not read yet, so the
    // bridge closes first.
    let _ = tokio::time::timeout(TAKE_WAIT, read_line(&mut reader, 0)).await;
}

/// Refuse a request that could not be read.
fn refuse_unread(shared: &Shared, why: &str) -> Reply {
    let record = match lock(&shared.rate).check(Instant::now()) {
        Pace::Go => true,
        Pace::Wait { record } => record,
    };
    if record {
        shared.host.record(Activity {
            client: client_name(""),
            tool: library::UNKNOWN_TOOL,
            outcome: Outcome::Refused(why.to_string()),
        });
    }
    Reply::error(why)
}

async fn answer(line: &[u8], shared: &Arc<Shared>) -> Reply {
    let Ok(request) = serde_json::from_slice::<Request>(line) else {
        return refuse_unread(shared, "The request could not be read.");
    };
    if request.v != WIRE_VERSION {
        return refuse_unread(
            shared,
            "Shodh was updated. Reconnect to it from this app, or restart this app.",
        );
    }
    let Request { client, ask, .. } = request;
    let Client { name, .. } = client;
    let mut activity = Activity {
        client: client_name(&name),
        tool: match &ask {
            Ask::Hello => library::CONNECT,
            Ask::Tool { tool, .. } => library::known_tool(tool),
        },
        outcome: Outcome::Stopped,
    };
    match lock(&shared.rate).check(Instant::now()) {
        Pace::Go => {}
        Pace::Wait { record } => {
            let why = "Too many requests. Wait a minute and try again.";
            if record {
                activity.outcome = Outcome::Refused(why.to_string());
                shared.host.record(activity);
            }
            return Reply::error(why);
        }
    }
    let entry = Entry {
        host: shared.host.clone(),
        activity: Some(activity),
    };
    let (tool, args) = match ask {
        Ask::Hello => {
            entry.finish(Outcome::Done { documents: 0 });
            return Reply {
                text: String::new(),
                is_error: false,
            };
        }
        Ask::Tool { tool, args } => (tool, args),
    };
    // The work runs in a task of its own that keeps its place until it ends:
    // reading a file cannot be interrupted, so requests given up on still
    // count against MAX_RUNNING.
    let host = shared.host.clone();
    let running = shared.running.clone();
    let work = async move {
        let Ok(place) = running.acquire_owned().await else {
            return library::Answer::failed();
        };
        let work = tokio::spawn(async move {
            let answer = library::run(host.as_ref(), &tool, args).await;
            drop(place);
            answer
        });
        work.await.unwrap_or_else(|e| {
            tracing::warn!(target: LOG, error = %e, "a library request ended abnormally");
            library::Answer::failed()
        })
    };
    let answer = tokio::time::timeout(ANSWER_WAIT, work)
        .await
        .unwrap_or_else(|_| library::Answer::refused("Shodh took too long to answer. Try again."));
    // Recorded before the answer leaves.
    let is_error = !matches!(answer.outcome, Outcome::Done { .. });
    entry.finish(answer.outcome);
    Reply {
        text: answer.text,
        is_error,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_client_name_is_one_short_visible_line() {
        assert_eq!(client_name("claude-code"), "claude-code");
        assert_eq!(client_name("  Claude\n\tCode  "), "Claude Code");
        assert_eq!(client_name("a\u{202E}b\u{200B}c\u{1b}[31md"), "abc[31md");
        assert_eq!(client_name(""), "Unknown app");
        assert_eq!(client_name("\u{200B}\u{FEFF}"), "Unknown app");
        assert_eq!(
            client_name(&"x".repeat(10_000)).chars().count(),
            MAX_CLIENT_NAME
        );
    }

    #[test]
    fn a_flood_is_refused_and_recorded_once() {
        let mut rate = Rate::default();
        let start = Instant::now();
        for _ in 0..MAX_PER_WINDOW {
            assert_eq!(rate.check(start), Pace::Go);
        }
        assert_eq!(rate.check(start), Pace::Wait { record: true });
        assert_eq!(rate.check(start), Pace::Wait { record: false });
        assert_eq!(rate.check(start + RATE_WINDOW), Pace::Go);
    }
}
