//! A calendar's private address.

use std::fmt;

use url::Url;

/// Longest address accepted.
const MAX_CHARS: usize = 2_048;

/// A calendar's private address: whoever has it can read the calendar. It is never printed
/// (`Debug` hides it, and there is no `Display` or `Serialize`); [`SecretAddress::expose`]
/// is for the password store and the request itself.
#[derive(Clone, PartialEq, Eq)]
pub struct SecretAddress(Url);

/// Why a pasted address cannot be used. The texts never repeat the address.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AddressError {
    #[error("Paste the calendar's address first.")]
    Empty,
    #[error("That is not a calendar address. It starts with https:// or webcal://.")]
    NotAnAddress,
    #[error("That address is not secure. Use the one that starts with https://.")]
    NotSecure,
    #[error("Addresses with a user name or password are not supported.")]
    Credentials,
    #[error("That is the calendar's web page. Copy the secret address in iCal format.")]
    WebPage,
}

impl SecretAddress {
    /// Read a pasted address. `webcal://` is the same address over HTTPS.
    pub fn parse(pasted: &str) -> Result<Self, AddressError> {
        let text = pasted.trim();
        if text.is_empty() {
            return Err(AddressError::Empty);
        }
        if text.chars().count() > MAX_CHARS || text.chars().any(char::is_whitespace) {
            return Err(AddressError::NotAnAddress);
        }
        let (scheme, rest) = text.split_once("://").ok_or(AddressError::NotAnAddress)?;
        let secure = match scheme.to_ascii_lowercase().as_str() {
            "https" | "webcal" | "webcals" => format!("https://{rest}"),
            "http" => return Err(AddressError::NotSecure),
            _ => return Err(AddressError::NotAnAddress),
        };
        let mut url = Url::parse(&secure).map_err(|_| AddressError::NotAnAddress)?;
        if !url.username().is_empty() || url.password().is_some() {
            return Err(AddressError::Credentials);
        }
        if url.host_str().is_none_or(str::is_empty) {
            return Err(AddressError::NotAnAddress);
        }
        url.set_fragment(None);
        let address = Self(url);
        if address.is_web_page() {
            return Err(AddressError::WebPage);
        }
        Ok(address)
    }

    /// The page a person sees in the browser instead of the feed: an easy wrong paste.
    fn is_web_page(&self) -> bool {
        let path = self.0.path();
        match self.host() {
            "calendar.google.com" => !path.contains("/ical/"),
            "outlook.live.com" | "outlook.office.com" | "outlook.office365.com" => {
                !path.to_ascii_lowercase().ends_with(".ics")
            }
            _ => false,
        }
    }

    /// The server's name, which is not secret: `calendar.google.com`.
    pub fn host(&self) -> &str {
        self.0.host_str().unwrap_or_default()
    }

    /// The address itself, for the password store and the request.
    pub fn expose(&self) -> &str {
        self.0.as_str()
    }
}

impl fmt::Debug for SecretAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SecretAddress({}, [REDACTED])", self.host())
    }
}
