//! Google's tokens. A token is only given out to be sent to Google ([`Refresh::secret`],
//! [`Access::secret`]): it is not printed, not compared in messages and not serialised.

use std::fmt;

/// The longest refresh token kept. Google's say up to 512 bytes; the Windows credential
/// store takes 2,560 bytes, two for each character.
const MAX_REFRESH: usize = 1_024;
/// Google says up to 2,048 bytes.
const MAX_ACCESS: usize = 8_192;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("Google's sign-in is not in a form Shodh knows")]
pub struct BadToken;

/// Google's tokens hold letters, digits and marks (`/` among them), never a space or a
/// line break, which could end a header.
fn check(text: &str, longest: usize) -> Result<String, BadToken> {
    let text = text.trim();
    let whole = !text.is_empty() && text.len() <= longest;
    if whole && text.bytes().all(|b| b.is_ascii_graphic()) {
        Ok(text.to_string())
    } else {
        Err(BadToken)
    }
}

/// The lasting half of a sign-in. Kept in the system's credential store.
#[derive(Clone, PartialEq, Eq)]
pub struct Refresh(String);

impl Refresh {
    pub fn new(text: &str) -> Result<Self, BadToken> {
        check(text, MAX_REFRESH).map(Self)
    }

    /// For Google and the credential store only.
    pub fn secret(&self) -> &str {
        &self.0
    }
}

/// The hour's pass to the Drive API. Kept in memory only.
#[derive(Clone, PartialEq, Eq)]
pub struct Access(String);

impl Access {
    pub fn new(text: &str) -> Result<Self, BadToken> {
        check(text, MAX_ACCESS).map(Self)
    }

    /// For Google only.
    pub fn secret(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Refresh {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

impl fmt::Debug for Access {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}
