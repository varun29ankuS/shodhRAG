//! Mail for Shodh: read a mailbox over IMAP without any way to change it, send a finished
//! message over SMTP, turn hostile messages into safe text, and find a domain's servers.
//!
//! Nothing here knows the app: no settings, no prompts, no tools. What the callers rely on:
//!
//! - TLS always, with the system's certificate checks ([`imap`], [`smtp`]). There is no switch
//!   for a plain connection, and a server that will not start TLS gets no password.
//! - A folder is opened with `EXAMINE` and messages are fetched with `BODY.PEEK`: reading
//!   changes no flag. No code sends `STORE`, `EXPUNGE`, `MOVE`, `COPY` or `DELETE`.
//! - [`smtp::send`] sends the bytes and the envelope it is given, unchanged.
//! - Errors ([`MailError`]) never hold message text, a password or an address.

pub mod address;
pub mod client;
pub mod compose;
pub mod discover;
mod error;
mod framing;
pub mod html;
pub mod imap;
pub mod message;
pub mod settings;
pub mod smtp;
pub mod text;

pub use error::MailError;

/// The result of anything that talks to a mail server.
pub type Result<T> = std::result::Result<T, MailError>;
