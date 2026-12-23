//! macOS and Linux: a Unix domain socket (mode 0600) in a folder of the
//! user's home that only the user can enter (mode 0700). The peer's user id
//! is checked on both ends.

use std::io;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use tokio::net::{UnixListener, UnixStream};

use super::{check_id, ConnectError};

pub type ServerStream = UnixStream;
pub type ClientStream = UnixStream;

/// Longest socket path every platform accepts (`sun_path` holds 104 bytes on
/// macOS and 108 on Linux, with the closing NUL).
const MAX_SOCKET_PATH: usize = 103;

/// The folder of the sockets, in the user's home: short enough for
/// [`MAX_SOCKET_PATH`], and the same whatever environment the other app
/// starts the bridge with.
const FOLDER: &str = ".shodh";

/// The socket of one user's Shodh profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    folder: PathBuf,
    socket: PathBuf,
}

impl Endpoint {
    /// The socket of the profile `id`.
    pub fn for_profile(id: &str) -> io::Result<Self> {
        check_id(id)?;
        let home = dirs::home_dir().ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, "the home folder is not known")
        })?;
        Self::at(home.join(FOLDER), &format!("library-{id}.sock"))
    }

    fn at(folder: PathBuf, name: &str) -> io::Result<Self> {
        let socket = folder.join(name);
        if socket.as_os_str().len() > MAX_SOCKET_PATH {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the home folder's path is too long for a local socket",
            ));
        }
        Ok(Self { folder, socket })
    }

    /// A socket in `dir`, for tests that run side by side.
    #[cfg(test)]
    pub(crate) fn for_test(dir: &Path) -> io::Result<Self> {
        Self::at(dir.join("s"), "l.sock")
    }
}

fn this_user() -> u32 {
    // SAFETY: geteuid cannot fail.
    unsafe { libc::geteuid() }
}

/// Whether `folder` is a real folder of this user that no one else can enter.
fn check_folder(folder: &Path) -> io::Result<()> {
    let meta = std::fs::symlink_metadata(folder)?;
    if meta.is_dir() && meta.uid() == this_user() && meta.mode() & 0o077 == 0 {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{} is open to other accounts", folder.display()),
        ))
    }
}

/// Make `folder` (or tighten this user's existing one) so only the user can
/// enter it.
fn private_folder(folder: &Path) -> io::Result<()> {
    match std::fs::DirBuilder::new().mode(0o700).create(folder) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            let meta = std::fs::symlink_metadata(folder)?;
            if meta.is_dir() && meta.uid() == this_user() && meta.mode() & 0o077 != 0 {
                std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o700))?;
            }
        }
        Err(e) => return Err(e),
    }
    check_folder(folder)
}

/// The app's end. Dropping it removes the socket.
pub struct Listener {
    inner: UnixListener,
    socket: PathBuf,
}

impl Drop for Listener {
    fn drop(&mut self) {
        if let Err(e) = std::fs::remove_file(&self.socket) {
            tracing::debug!(target: "shodh::library_mcp", error = %e, "the library socket was not removed");
        }
    }
}

impl Listener {
    /// Start listening. A socket left by a Shodh that ended without cleaning
    /// up is replaced; one that still answers is not.
    pub fn bind(endpoint: &Endpoint) -> io::Result<Self> {
        private_folder(&endpoint.folder)?;
        match std::fs::symlink_metadata(&endpoint.socket) {
            Ok(meta) => {
                let left_over = meta.file_type().is_socket()
                    && std::os::unix::net::UnixStream::connect(&endpoint.socket).is_err();
                if !left_over {
                    return Err(io::Error::new(
                        io::ErrorKind::AddrInUse,
                        "another Shodh is sharing this library",
                    ));
                }
                std::fs::remove_file(&endpoint.socket)?;
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        let listener = Self {
            inner: UnixListener::bind(&endpoint.socket)?,
            socket: endpoint.socket.clone(),
        };
        std::fs::set_permissions(&endpoint.socket, std::fs::Permissions::from_mode(0o600))?;
        Ok(listener)
    }

    /// The next bridge that connects; one of another user is an error.
    pub async fn accept(&mut self) -> io::Result<ServerStream> {
        let (stream, _) = self.inner.accept().await?;
        check_peer(&stream, this_user())?;
        Ok(stream)
    }
}

fn check_peer(stream: &UnixStream, user: u32) -> io::Result<()> {
    if stream.peer_cred()?.uid() == user {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "another account on this computer owns the other end",
        ))
    }
}

/// The bridge's end: connect only through this user's private folder, to a
/// process of this user.
pub async fn connect(endpoint: &Endpoint) -> Result<ClientStream, ConnectError> {
    let refused = |e: io::Error| ConnectError::Refused(e.to_string());
    match check_folder(&endpoint.folder) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(ConnectError::NotListening),
        Err(e) => return Err(refused(e)),
    }
    let stream = match UnixStream::connect(&endpoint.socket).await {
        Ok(stream) => stream,
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
            ) =>
        {
            return Err(ConnectError::NotListening)
        }
        Err(e) => return Err(refused(e)),
    };
    check_peer(&stream, this_user()).map_err(refused)?;
    Ok(stream)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mode(path: &Path) -> u32 {
        std::fs::symlink_metadata(path).unwrap().mode() & 0o777
    }

    #[tokio::test]
    async fn only_this_user_can_reach_the_socket() {
        let dir = tempfile::tempdir().unwrap();
        let endpoint = Endpoint::for_test(dir.path()).unwrap();
        // A folder others could enter is tightened before the socket exists.
        std::fs::create_dir(&endpoint.folder).unwrap();
        std::fs::set_permissions(&endpoint.folder, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut listener = Listener::bind(&endpoint).unwrap();
        assert_eq!(mode(&endpoint.folder), 0o700);
        assert_eq!(mode(&endpoint.socket), 0o600);
        let (served, client) = tokio::join!(listener.accept(), connect(&endpoint));
        let client = client.unwrap();
        // Kept open: macOS names the peer of a connected socket only.
        let _served = served.unwrap();
        // Both ends run this check with their own user id; another id fails it.
        assert!(check_peer(&client, this_user()).is_ok());
        assert!(check_peer(&client, this_user() + 1).is_err());
        drop(listener);
        assert!(!endpoint.socket.exists());
    }

    #[tokio::test]
    async fn the_bridge_refuses_a_folder_others_can_enter() {
        let dir = tempfile::tempdir().unwrap();
        let endpoint = Endpoint::for_test(dir.path()).unwrap();
        let _listener = Listener::bind(&endpoint).unwrap();
        std::fs::set_permissions(&endpoint.folder, std::fs::Permissions::from_mode(0o777)).unwrap();
        assert!(matches!(
            connect(&endpoint).await,
            Err(ConnectError::Refused(_))
        ));
    }

    #[tokio::test]
    async fn a_left_over_socket_is_replaced_and_a_live_one_is_not() {
        let dir = tempfile::tempdir().unwrap();
        let endpoint = Endpoint::for_test(dir.path()).unwrap();
        private_folder(&endpoint.folder).unwrap();
        // std's listener leaves its socket behind when dropped, as a crash does.
        drop(std::os::unix::net::UnixListener::bind(&endpoint.socket).unwrap());
        assert_eq!(
            connect(&endpoint).await.unwrap_err(),
            ConnectError::NotListening
        );
        let live = Listener::bind(&endpoint).unwrap();
        assert!(Listener::bind(&endpoint).is_err());
        drop(live);
        assert!(Listener::bind(&endpoint).is_ok());
    }

    #[test]
    fn a_path_too_long_for_a_socket_is_an_error() {
        let long = PathBuf::from(format!("/{}", "a".repeat(120)));
        assert!(Endpoint::at(long, "library-main.sock").is_err());
    }
}
