//! Windows: a named pipe owned by the current user, whose protected access
//! list grants that user alone. Remote clients are rejected, and the server
//! must create the first instance of the name (so it never joins a pipe
//! another account made).

use std::ffi::c_void;
use std::io;
use std::os::windows::io::AsRawHandle;
use std::time::Duration;

use tokio::net::windows::named_pipe::{
    ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions,
};
use windows::core::{HSTRING, PWSTR};
use windows::Win32::Foundation::{
    LocalFree, ERROR_FILE_NOT_FOUND, ERROR_PIPE_BUSY, ERROR_SUCCESS, HANDLE, HLOCAL,
};
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo,
    SDDL_REVISION_1, SE_KERNEL_OBJECT,
};
use windows::Win32::Security::{
    OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES, TOKEN_USER,
};

use super::{check_id, ConnectError};

pub type ServerStream = NamedPipeServer;
pub type ClientStream = NamedPipeClient;

/// How often, and how long, the bridge waits for a free pipe instance.
const BUSY_WAIT: Duration = Duration::from_millis(50);
const BUSY_TRIES: u32 = 40;

/// The pipe of one user's Shodh profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    name: String,
    /// The user's SID, as text.
    user: String,
}

impl Endpoint {
    /// The pipe of the profile `id`. Its name holds the user's SID, read from
    /// the process token: the other app may start the bridge with none of the
    /// user's environment variables.
    pub fn for_profile(id: &str) -> io::Result<Self> {
        check_id(id)?;
        let user = current_user_sid()?;
        Ok(Self {
            name: format!(r"\\.\pipe\shodh-library-{user}-{id}"),
            user,
        })
    }

    /// A pipe named after `dir`, for tests that run side by side.
    #[cfg(test)]
    pub(crate) fn for_test(dir: &std::path::Path) -> io::Result<Self> {
        use sha2::Digest;
        let digest = sha2::Sha256::digest(dir.as_os_str().as_encoded_bytes());
        Self::for_profile(&format!("test-{}", hex::encode(&digest[..12])))
    }

    #[cfg(test)]
    pub(crate) fn name(&self) -> &str {
        &self.name
    }
}

/// Text Windows allocated with `LocalAlloc`, copied and freed.
fn take_local_text(text: PWSTR) -> io::Result<String> {
    // SAFETY: the caller got a NUL-terminated string from a Win32 call that
    // succeeded; it is freed once, after the copy.
    let copied = unsafe { text.to_string() };
    // SAFETY: as above; the memory came from LocalAlloc.
    unsafe { LocalFree(HLOCAL(text.0.cast::<c_void>())) };
    copied.map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

fn sid_text(sid: PSID) -> io::Result<String> {
    let mut text = PWSTR::null();
    // SAFETY: `sid` is valid for the call; Windows allocates the text.
    unsafe { ConvertSidToStringSidW(sid, &mut text) }?;
    take_local_text(text)
}

fn current_user_sid() -> io::Result<String> {
    let user = crate::harness::run_command::current_user().map_err(io::Error::other)?;
    // SAFETY: the buffer holds a TOKEN_USER written by GetTokenInformation;
    // its SID points into the same buffer, which outlives the call.
    sid_text(unsafe { (*user.as_ptr().cast::<TOKEN_USER>()).User.Sid })
}

/// The SID of the account that owns the pipe behind `handle`.
fn owner_sid(handle: HANDLE) -> io::Result<String> {
    let mut owner = PSID::default();
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    // SAFETY: the handle is open for the call; `owner` points into
    // `descriptor`, which is freed below after its last use.
    let status = unsafe {
        GetSecurityInfo(
            handle,
            SE_KERNEL_OBJECT,
            OWNER_SECURITY_INFORMATION,
            Some(&mut owner),
            None,
            None,
            None,
            Some(&mut descriptor),
        )
    };
    if status != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(status.0 as i32));
    }
    let text = sid_text(owner);
    // SAFETY: GetSecurityInfo allocated the descriptor with LocalAlloc.
    unsafe { LocalFree(HLOCAL(descriptor.0)) };
    text
}

/// A security descriptor Windows allocated, freed when dropped.
struct Descriptor(PSECURITY_DESCRIPTOR);

// SAFETY: the descriptor is process memory that is only read after it was
// built, from any thread.
unsafe impl Send for Descriptor {}
// SAFETY: as above.
unsafe impl Sync for Descriptor {}

impl Drop for Descriptor {
    fn drop(&mut self) {
        // SAFETY: allocated with LocalAlloc by the conversion in `private_to`.
        unsafe { LocalFree(HLOCAL(self.0 .0)) };
    }
}

impl Descriptor {
    /// Owner `user`; a protected access list (nothing inherited) granting
    /// `user` and no one else.
    fn private_to(user: &str) -> io::Result<Self> {
        let sddl = HSTRING::from(format!("O:{user}D:P(A;;FA;;;{user})"));
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        // SAFETY: the text is NUL-terminated and outlives the call.
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                &sddl,
                SDDL_REVISION_1,
                &mut descriptor,
                None,
            )
        }?;
        Ok(Self(descriptor))
    }
}

fn instance(name: &str, security: &Descriptor, first: bool) -> io::Result<NamedPipeServer> {
    let mut attributes = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: security.0 .0,
        bInheritHandle: false.into(),
    };
    // SAFETY: `attributes` and the descriptor it points at are valid for the
    // call, which copies them into the pipe.
    unsafe {
        ServerOptions::new()
            .first_pipe_instance(first)
            .reject_remote_clients(true)
            .create_with_security_attributes_raw(
                name,
                (&mut attributes as *mut SECURITY_ATTRIBUTES).cast::<c_void>(),
            )
    }
}

/// The app's end: the pipe instance waiting for the next bridge.
pub struct Listener {
    name: String,
    security: Descriptor,
    next: NamedPipeServer,
}

impl Listener {
    /// Start listening. Fails when the pipe exists already: another Shodh of
    /// this profile has it, or another program took the name.
    pub fn bind(endpoint: &Endpoint) -> io::Result<Self> {
        let security = Descriptor::private_to(&endpoint.user)?;
        let next = instance(&endpoint.name, &security, true)?;
        Ok(Self {
            name: endpoint.name.clone(),
            security,
            next,
        })
    }

    /// The next bridge that connects. Cancel-safe: an instance a bridge has
    /// connected to stays `next` until it is handed out.
    pub async fn accept(&mut self) -> io::Result<ServerStream> {
        if let Err(e) = self.next.connect().await {
            // The bridge left between connecting and this call.
            self.next.disconnect()?;
            return Err(e);
        }
        let next = instance(&self.name, &self.security, false)?;
        Ok(std::mem::replace(&mut self.next, next))
    }
}

/// The bridge's end: open the pipe, and use it only when this user owns it.
pub async fn connect(endpoint: &Endpoint) -> Result<ClientStream, ConnectError> {
    let mut tries = 0;
    let client = loop {
        match ClientOptions::new().open(&endpoint.name) {
            Ok(client) => break client,
            Err(e) if e.raw_os_error() == Some(ERROR_FILE_NOT_FOUND.0 as i32) => {
                return Err(ConnectError::NotListening)
            }
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY.0 as i32) && tries < BUSY_TRIES => {
                tries += 1;
                tokio::time::sleep(BUSY_WAIT).await;
            }
            Err(e) => return Err(ConnectError::Refused(e.to_string())),
        }
    };
    let owner = owner_sid(HANDLE(client.as_raw_handle()))
        .map_err(|e| ConnectError::Refused(e.to_string()))?;
    if owner != endpoint.user {
        return Err(ConnectError::Refused(
            "another account on this computer owns the channel".to_string(),
        ));
    }
    Ok(client)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Security::Authorization::ConvertSecurityDescriptorToStringSecurityDescriptorW;
    use windows::Win32::Security::DACL_SECURITY_INFORMATION;

    const OWNER_AND_ACCESS: windows::Win32::Security::OBJECT_SECURITY_INFORMATION =
        windows::Win32::Security::OBJECT_SECURITY_INFORMATION(
            OWNER_SECURITY_INFORMATION.0 | DACL_SECURITY_INFORMATION.0,
        );

    fn sddl(descriptor: &Descriptor) -> String {
        let mut text = PWSTR::null();
        // SAFETY: the descriptor is valid; Windows allocates the text.
        unsafe {
            ConvertSecurityDescriptorToStringSecurityDescriptorW(
                descriptor.0,
                SDDL_REVISION_1,
                OWNER_AND_ACCESS,
                &mut text,
                None,
            )
        }
        .unwrap();
        take_local_text(text).unwrap()
    }

    /// The owner and access list of the pipe behind `handle`, as Windows has them.
    fn security_of(handle: HANDLE) -> Descriptor {
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        // SAFETY: the handle is open; the descriptor is freed when dropped.
        let status = unsafe {
            GetSecurityInfo(
                handle,
                SE_KERNEL_OBJECT,
                OWNER_AND_ACCESS,
                None,
                None,
                None,
                None,
                Some(&mut descriptor),
            )
        };
        assert_eq!(status, ERROR_SUCCESS);
        Descriptor(descriptor)
    }

    #[tokio::test]
    async fn the_pipe_grants_this_user_and_no_one_else() {
        let dir = tempfile::tempdir().unwrap();
        let endpoint = Endpoint::for_test(dir.path()).unwrap();
        let mut listener = Listener::bind(&endpoint).unwrap();
        // The first instance, and the ones made after a bridge connected.
        for _ in 0..2 {
            let (served, client) = tokio::join!(listener.accept(), connect(&endpoint));
            let (_served, client) = (served.unwrap(), client.unwrap());
            let handle = HANDLE(client.as_raw_handle());
            let user = current_user_sid().unwrap();
            assert_eq!(owner_sid(handle).unwrap(), user);
            let actual = sddl(&security_of(handle));
            // Windows writes some accounts by an alias, so the expected text
            // goes through the same conversion.
            let expected = sddl(&Descriptor::private_to(&user).unwrap());
            assert_eq!(actual, expected);
            // One entry, for full access; protected, so nothing is inherited.
            assert!(actual.contains("D:P(A;;FA;;;"), "{actual}");
            assert_eq!(actual.matches('(').count(), 1, "{actual}");
        }
    }

    #[tokio::test]
    async fn a_pipe_that_exists_already_is_never_joined() {
        let dir = tempfile::tempdir().unwrap();
        let endpoint = Endpoint::for_test(dir.path()).unwrap();
        let squatter = ServerOptions::new().create(endpoint.name()).unwrap();
        assert!(Listener::bind(&endpoint).is_err());
        drop(squatter);
        assert!(Listener::bind(&endpoint).is_ok());
    }

    #[tokio::test]
    async fn a_pipe_of_another_account_is_not_used() {
        let dir = tempfile::tempdir().unwrap();
        let endpoint = Endpoint::for_test(dir.path()).unwrap();
        let mut listener = Listener::bind(&endpoint).unwrap();
        // The bridge of a user whose SID is not the pipe owner's.
        let other = Endpoint {
            user: "S-1-5-21-1-2-3-1001".to_string(),
            ..endpoint
        };
        let (_served, client) = tokio::join!(listener.accept(), connect(&other));
        assert!(
            matches!(client, Err(ConnectError::Refused(ref why)) if why.contains("another account")),
            "{client:?}"
        );
    }
}
