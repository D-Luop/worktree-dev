//! The daemon's local endpoint: a named pipe on Windows, a Unix socket elsewhere. Only the current
//! user can connect. `WTD_PIPE` picks another endpoint (see [`crate::paths::pipe_name`]).

use std::io;

use crate::paths::pipe_name;

pub use imp::*;

#[cfg(windows)]
mod imp {
    use super::*;
    use std::fs::{File, OpenOptions};
    use std::time::{Duration, Instant};
    use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions};

    const ERROR_FILE_NOT_FOUND: i32 = 2;
    const ERROR_PIPE_BUSY: i32 = 231;

    pub type Blocking = File;
    pub type ClientStream = NamedPipeClient;
    pub type ServerStream = NamedPipeServer;

    /// `Ok(None)` when no daemon is listening.
    pub fn connect_blocking() -> io::Result<Option<Blocking>> {
        let name = pipe_name();
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            match OpenOptions::new().read(true).write(true).open(&name) {
                Ok(f) => return Ok(Some(f)),
                Err(e) if e.raw_os_error() == Some(ERROR_FILE_NOT_FOUND) => return Ok(None),
                // All instances busy: the daemon re-arms a new instance right after each accept.
                Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) && Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
                Err(e) => return Err(e),
            }
        }
    }

    pub async fn connect() -> io::Result<ClientStream> {
        let name = pipe_name();
        loop {
            match ClientOptions::new().open(&name) {
                Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) => tokio::time::sleep(Duration::from_millis(20)).await,
                r => return r,
            }
        }
    }

    pub struct Listener {
        next: NamedPipeServer,
        security: usize,
    }

    fn instance(first: bool, security: usize) -> io::Result<NamedPipeServer> {
        let mut o = ServerOptions::new();
        o.first_pipe_instance(first).reject_remote_clients(true);
        unsafe { o.create_with_security_attributes_raw(pipe_name(), security as *mut std::ffi::c_void) }
    }

    impl Listener {
        /// Fails if another daemon already listens.
        pub fn bind() -> io::Result<Listener> {
            let security = crate::sys::owner_only_security_attributes() as usize;
            Ok(Listener { next: instance(true, security)?, security })
        }

        pub async fn accept(&mut self) -> io::Result<ServerStream> {
            self.next.connect().await?;
            Ok(std::mem::replace(&mut self.next, instance(false, self.security)?))
        }
    }
}

#[cfg(unix)]
mod imp {
    use super::*;
    use std::fs::{DirBuilder, File, OpenOptions};
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
    use std::os::unix::net::UnixStream as StdStream;
    use std::path::Path;
    use tokio::net::{UnixListener, UnixStream};

    pub type Blocking = StdStream;
    pub type ClientStream = UnixStream;
    pub type ServerStream = UnixStream;

    /// `Ok(None)` when no daemon is listening (no socket, or one a dead daemon left behind).
    pub fn connect_blocking() -> io::Result<Option<Blocking>> {
        match StdStream::connect(pipe_name()) {
            Ok(s) => Ok(Some(s)),
            Err(e) if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused) => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub async fn connect() -> io::Result<ClientStream> {
        UnixStream::connect(pipe_name()).await
    }

    pub struct Listener {
        inner: UnixListener,
        _lock: File,
    }

    impl Listener {
        /// Fails if another daemon already listens. The lock, not the socket file, decides that: it
        /// goes away with its process, so a crash never blocks the next start.
        pub fn bind() -> io::Result<Listener> {
            let path = pipe_name();
            let dir = Path::new(&path).parent().unwrap_or(Path::new("/"));
            DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
            let lock = OpenOptions::new().create(true).truncate(false).write(true).mode(0o600).open(format!("{path}.lock"))?;
            if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
                return Err(io::Error::last_os_error());
            }
            match std::fs::remove_file(&path) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                _ => {}
            }
            let inner = UnixListener::bind(&path)?;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
            Ok(Listener { inner, _lock: lock })
        }

        pub async fn accept(&mut self) -> io::Result<ServerStream> {
            Ok(self.inner.accept().await?.0)
        }
    }
}
