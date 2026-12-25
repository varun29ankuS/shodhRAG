//! What the bridge and the app say to each other: one request and one reply
//! per connection, each one line of JSON. Private to Shodh, and versioned: a
//! bridge started before an update can still be running after it.
//!
//! Lines are read with a limit, so neither end holds more of a message than
//! it accepts.

use std::io;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt};

/// Version of [`Request`] and [`Reply`].
pub const WIRE_VERSION: u32 = 1;

/// Longest request the app reads from a bridge.
pub const MAX_REQUEST_BYTES: usize = 64 * 1024;

/// Longest reply a bridge reads from the app.
pub const MAX_REPLY_BYTES: usize = 1024 * 1024;

/// The other app, as it names itself. Untrusted text: only the app cleans it
/// ([`super::server::client_name`]), because only the app shows and records it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Client {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub version: String,
}

/// What a bridge asks.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Ask {
    /// The other app connected.
    Hello,
    /// The other app called a tool.
    Tool { tool: String, args: Value },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Request {
    pub v: u32,
    #[serde(default)]
    pub client: Client,
    pub ask: Ask,
}

/// The app's answer: text for the calling model, and whether it is an error.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reply {
    pub text: String,
    pub is_error: bool,
}

impl Reply {
    pub fn error(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            is_error: true,
        }
    }
}

/// One line read with a limit.
#[derive(Debug, PartialEq, Eq)]
pub enum Line {
    /// The line, without its newline.
    Full(Vec<u8>),
    /// The line was longer than the limit; it was read past and dropped.
    TooLong,
    /// The other end closed.
    End,
}

/// The next line of `reader`, holding at most `max` bytes of it.
pub async fn read_line(reader: &mut (impl AsyncBufRead + Unpin), max: usize) -> io::Result<Line> {
    let mut line = Vec::new();
    let mut too_long = false;
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            return Ok(match (too_long, line.is_empty()) {
                (true, _) => Line::TooLong,
                (false, true) => Line::End,
                (false, false) => Line::Full(line),
            });
        }
        let newline = available.iter().position(|&b| b == b'\n');
        let part = &available[..newline.unwrap_or(available.len())];
        if line.len() + part.len() > max {
            too_long = true;
            line = Vec::new();
        }
        if !too_long {
            line.extend_from_slice(part);
        }
        let used = part.len() + usize::from(newline.is_some());
        reader.consume(used);
        if newline.is_some() {
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            return Ok(if too_long {
                Line::TooLong
            } else {
                Line::Full(line)
            });
        }
    }
}

/// Write `message` as one line. JSON escapes every newline inside it.
pub async fn write_line(
    writer: &mut (impl AsyncWrite + Unpin),
    message: &impl Serialize,
) -> io::Result<()> {
    let mut line = serde_json::to_vec(message)?;
    line.push(b'\n');
    writer.write_all(&line).await?;
    writer.flush().await
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::BufReader;

    #[tokio::test]
    async fn lines_are_read_whole_or_dropped_whole() {
        let text = format!("one\r\n\n{}\ntwo\nlast", "x".repeat(50));
        // A small buffer, so lines arrive in parts.
        let mut reader = BufReader::with_capacity(4, text.as_bytes());
        let mut lines = Vec::new();
        loop {
            match read_line(&mut reader, 10).await.unwrap() {
                Line::End => break,
                line => lines.push(line),
            }
        }
        assert_eq!(
            lines,
            vec![
                Line::Full(b"one".to_vec()),
                Line::Full(Vec::new()),
                Line::TooLong,
                Line::Full(b"two".to_vec()),
                Line::Full(b"last".to_vec()),
            ]
        );
    }

    #[test]
    fn requests_round_trip() {
        let request = Request {
            v: WIRE_VERSION,
            client: Client {
                name: "claude-code".into(),
                version: "2".into(),
            },
            ask: Ask::Tool {
                tool: "search_library".into(),
                args: serde_json::json!({"query": "a\nb"}),
            },
        };
        let text = serde_json::to_string(&request).unwrap();
        assert!(!text.contains('\n'));
        assert_eq!(serde_json::from_str::<Request>(&text).unwrap(), request);
    }
}
