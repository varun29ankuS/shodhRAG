//! The local channel between the bridge and the app: a named pipe on Windows,
//! a Unix domain socket elsewhere. Both ends check that the other belongs to
//! the same user: the server through the channel's permissions (and the
//! peer's user id on Unix), the bridge through the channel's owner, so
//! another account that takes the name first never receives a question.

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod win;

#[cfg(unix)]
pub use unix::{connect, ClientStream, Endpoint, Listener, ServerStream};
#[cfg(windows)]
pub use win::{connect, ClientStream, Endpoint, Listener, ServerStream};

/// Why the bridge could not reach the app.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ConnectError {
    /// Nothing listens: Shodh is closed, or sharing is off.
    #[error("nothing is listening")]
    NotListening,
    /// Something is there, but it is not this user's Shodh, or it refused.
    #[error("{0}")]
    Refused(String),
}

/// Whether `id` can be part of a pipe or socket name.
fn check_id(id: &str) -> std::io::Result<()> {
    let plain = !id.is_empty()
        && id.len() <= 64
        && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    if plain {
        Ok(())
    } else {
        Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "the profile's id cannot name a local channel",
        ))
    }
}
