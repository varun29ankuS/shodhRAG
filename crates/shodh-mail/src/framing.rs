//! A limit on what one IMAP command may make the app hold.
//!
//! The IMAP library reserves the memory a server announces for a literal (`{500000000}`)
//! before the bytes arrive, up to 512 MB. [`Guarded`] sits under it, follows the protocol's
//! framing, and fails the read as soon as a command's answer goes, or announces it will go,
//! over the budget set for it. A read is checked before the library sees any of it,
//! so an announcement is refused before the library acts on it.

use std::io;
use std::pin::Pin;
use std::task::{ready, Context, Poll};

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

/// The longest line outside a literal.
const MAX_LINE: usize = 4 * 1024 * 1024;

/// A mail server's stream.
pub(crate) trait Wire: AsyncRead + AsyncWrite + Unpin + Send + std::fmt::Debug {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send + std::fmt::Debug> Wire for T {}

/// Follows lines and literals and counts their bytes against a budget.
#[derive(Debug)]
struct Frames {
    left: u64,
    literal: u64,
    /// The end of the current line: enough to hold `{4294967295+}\r\n`.
    tail: Vec<u8>,
    line: usize,
}

impl Frames {
    fn new() -> Self {
        Self {
            left: 0,
            literal: 0,
            tail: Vec::with_capacity(32),
            line: 0,
        }
    }

    fn take(&mut self, mut bytes: &[u8]) -> io::Result<()> {
        let over = || io::Error::new(io::ErrorKind::InvalidData, "answer over the limit");
        self.left = self.left.checked_sub(bytes.len() as u64).ok_or_else(over)?;
        while !bytes.is_empty() {
            if self.literal > 0 {
                let skip = self.literal.min(bytes.len() as u64);
                self.literal -= skip;
                bytes = &bytes[skip as usize..];
                continue;
            }
            let byte = bytes[0];
            bytes = &bytes[1..];
            self.line += 1;
            if self.line > MAX_LINE {
                return Err(over());
            }
            if self.tail.len() == 32 {
                self.tail.remove(0);
            }
            self.tail.push(byte);
            if byte == b'\n' {
                if let Some(size) = announced(&self.tail) {
                    if size > self.left {
                        return Err(over());
                    }
                    self.literal = size;
                }
                self.tail.clear();
                self.line = 0;
            }
        }
        Ok(())
    }
}

/// The literal size a line's end announces: `{123}\r\n`. A number too long to fit is as good
/// as the largest.
fn announced(line: &[u8]) -> Option<u64> {
    let line = line.strip_suffix(b"\n")?;
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    let line = line.strip_suffix(b"}")?;
    let line = line.strip_suffix(b"+").unwrap_or(line);
    let digits = line.iter().rev().take_while(|b| b.is_ascii_digit()).count();
    let start = line.len() - digits;
    if digits == 0 {
        return None;
    }
    if start == 0 {
        // The brace fell out of the window: the number is absurdly long.
        return Some(u64::MAX);
    }
    if line[start - 1] != b'{' {
        return None;
    }
    std::str::from_utf8(&line[start..])
        .ok()
        .map(|n| n.parse().unwrap_or(u64::MAX))
}

/// A stream whose answers are held to a budget. See the module's documentation.
#[derive(Debug)]
pub(crate) struct Guarded<S> {
    inner: S,
    frames: Frames,
}

impl<S> Guarded<S> {
    pub(crate) fn new(inner: S) -> Self {
        Self {
            inner,
            frames: Frames::new(),
        }
    }

    /// The next answers may be `bytes` long together.
    pub(crate) fn allow(&mut self, bytes: u64) {
        self.frames.left = bytes;
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for Guarded<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        ready!(Pin::new(&mut self.inner).poll_read(cx, buf))?;
        let result = self.frames.take(&buf.filled()[before..]);
        if result.is_err() {
            // Nothing of a refused answer is handed on.
            buf.set_filled(before);
        }
        Poll::Ready(result)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Guarded<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frames(left: u64) -> Frames {
        let mut frames = Frames::new();
        frames.left = left;
        frames
    }

    #[test]
    fn an_announced_literal_over_the_budget_is_refused_before_it_arrives() {
        let line = b"* 1 FETCH (BODY[] {500000000}\r\n";
        assert!(frames(1_000_000).take(line).is_err());
        assert!(frames(600_000_000).take(line).is_ok());
        // However the line is cut into reads, and however absurd the number.
        let mut split = frames(1_000);
        let mut refused = false;
        for byte in b"* 1 FETCH (BODY[] {99999999999999999999999999999999999999999}\r\n" {
            refused |= split.take(&[*byte]).is_err();
        }
        assert!(refused);
    }

    #[test]
    fn braces_inside_a_literal_are_content() {
        let mut frames = frames(200);
        frames
            .take(b"* 1 FETCH (BODY[] {13}\r\n{999999999}\r\n)\r\n")
            .unwrap();
        // The 13 bytes were the message; the framing is back at line level.
        assert_eq!(frames.literal, 0);
        assert!(frames.take(b"x {999999999}\r\n").is_err());
    }

    #[test]
    fn a_line_without_end_and_a_long_answer_stop_at_the_budget() {
        assert!(frames(10).take(b"0123456789a").is_err());
        let mut long = frames(u64::MAX);
        let chunk = vec![b'a'; 1024 * 1024];
        assert!((0..5).any(|_| long.take(&chunk).is_err()));
    }
}
