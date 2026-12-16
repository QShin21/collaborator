//! The byte stream under the local protocol: a named pipe on Windows, a Unix socket elsewhere.

use std::io;
use tokio::io::{AsyncRead, AsyncWrite};

/// A connected stream in either direction.
pub trait Stream: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Stream for T {}

pub type BoxStream = Box<dyn Stream>;

#[cfg(unix)]
mod imp {
    use super::*;
    use std::path::PathBuf;
    use tokio::net::{UnixListener, UnixStream};

    pub struct Listener {
        inner: UnixListener,
        path: PathBuf,
    }

    impl Listener {
        /// Take ownership of the endpoint. Fails with `AddrInUse` when a live worker holds it.
        pub fn bind(endpoint: &str) -> io::Result<Listener> {
            let path = PathBuf::from(endpoint);
            if path.exists() {
                if std::os::unix::net::UnixStream::connect(&path).is_ok() {
                    return Err(io::Error::new(io::ErrorKind::AddrInUse, "another worker is already listening"));
                }
                // A socket file nobody answers on is left over from a worker that was killed.
                std::fs::remove_file(&path)?;
            }
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let inner = UnixListener::bind(&path)?;
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
            Ok(Listener { inner, path })
        }

        pub async fn accept(&mut self) -> io::Result<BoxStream> {
            let (stream, _) = self.inner.accept().await?;
            Ok(Box::new(stream))
        }
    }

    impl Drop for Listener {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.path);
        }
    }

    pub async fn connect(endpoint: &str) -> io::Result<BoxStream> {
        match UnixStream::connect(endpoint).await {
            Ok(stream) => Ok(Box::new(stream)),
            Err(e) if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused) => {
                Err(io::Error::new(io::ErrorKind::NotFound, e))
            }
            Err(e) => Err(e),
        }
    }
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::time::Duration;
    use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeServer, ServerOptions};

    const ERROR_ACCESS_DENIED: i32 = 5;
    const ERROR_PIPE_BUSY: i32 = 231;

    pub struct Listener {
        endpoint: String,
        next: Option<NamedPipeServer>,
    }

    fn create(endpoint: &str, first: bool) -> io::Result<NamedPipeServer> {
        // Only the current Windows user and the system account may open the pipe.
        let security = collab_platform::win::security::OwnerOnlySecurity::new().map_err(io::Error::other)?;
        let mut options = ServerOptions::new();
        options.first_pipe_instance(first).reject_remote_clients(true);
        // SAFETY: `security` owns a valid SECURITY_ATTRIBUTES for the duration of the call.
        unsafe { options.create_with_security_attributes_raw(endpoint, security.as_ptr()) }
    }

    impl Listener {
        /// Take ownership of the endpoint. Fails with `AddrInUse` when a live worker holds it.
        pub fn bind(endpoint: &str) -> io::Result<Listener> {
            match create(endpoint, true) {
                Ok(server) => Ok(Listener { endpoint: endpoint.to_string(), next: Some(server) }),
                Err(e) if e.raw_os_error() == Some(ERROR_ACCESS_DENIED) => {
                    Err(io::Error::new(io::ErrorKind::AddrInUse, "another worker is already listening"))
                }
                Err(e) => Err(e),
            }
        }

        pub async fn accept(&mut self) -> io::Result<BoxStream> {
            let server = match self.next.take() {
                Some(server) => server,
                None => create(&self.endpoint, false)?,
            };
            server.connect().await?;
            // Have the next instance ready before handing this one out, so a second client that
            // connects right away finds a listening instance.
            self.next = create(&self.endpoint, false).ok();
            Ok(Box::new(server))
        }
    }

    pub async fn connect(endpoint: &str) -> io::Result<BoxStream> {
        let mut waited = Duration::ZERO;
        loop {
            match ClientOptions::new().open(endpoint) {
                Ok(client) => {
                    use std::os::windows::io::AsRawHandle;
                    // A pipe created by another account under our name must not receive anything.
                    if !collab_platform::win::security::pipe_owner_is_trusted(client.as_raw_handle()) {
                        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "pipe owner is not the current user"));
                    }
                    return Ok(Box::new(client));
                }
                Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) && waited < Duration::from_secs(2) => {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                    waited += Duration::from_millis(20);
                }
                Err(e) => return Err(e),
            }
        }
    }
}

pub use imp::{Listener, connect};
