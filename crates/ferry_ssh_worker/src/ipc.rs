//! How the daemon and the other worker commands on the same host reach each other.
//!
//! On Unix it is a socket in the run directory that only the user can open. Windows has no
//! Unix sockets in Rust's standard library, so there the daemon listens on a loopback TCP
//! port and writes the port and a random key to `daemon.port` in the run directory, which
//! only the user can read. A connection has to start with that key, which the daemon
//! confirms with one byte, so that a stale port taken by another program is not mistaken for
//! the daemon.

use std::path::{Path, PathBuf};

#[cfg(unix)]
pub use unix::*;
#[cfg(windows)]
pub use windows::*;

/// The file in the run directory that tells where the daemon listens.
fn address_file(run_dir: &Path) -> PathBuf {
    if cfg!(windows) {
        run_dir.join("daemon.port")
    } else {
        run_dir.join("daemon.sock")
    }
}

/// Forgets the daemon's address, as when it exits.
pub fn remove(run_dir: &Path) {
    let _ = std::fs::remove_file(address_file(run_dir));
}

#[cfg(unix)]
mod unix {
    use std::os::unix::fs::PermissionsExt as _;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::Path;
    use std::{fs, io};

    use super::address_file;

    pub type Stream = UnixStream;

    pub struct Listener(UnixListener);

    impl Listener {
        pub fn bind(run_dir: &Path) -> io::Result<Self> {
            let socket = address_file(run_dir);
            let _ = fs::remove_file(&socket);
            let listener = UnixListener::bind(&socket)?;
            fs::set_permissions(&socket, fs::Permissions::from_mode(0o600))?;
            Ok(Self(listener))
        }

        pub fn accept(&self) -> io::Result<Stream> {
            self.0.accept().map(|(stream, _)| stream)
        }
    }

    /// Checks that a new connection may talk to the daemon. The socket's permissions already
    /// did.
    pub fn authenticate(_stream: &mut Stream) -> io::Result<()> {
        Ok(())
    }

    pub fn connect(run_dir: &Path) -> io::Result<Stream> {
        UnixStream::connect(address_file(run_dir))
    }
}

#[cfg(windows)]
mod windows {
    use std::fs;
    use std::io::{self, Read as _, Write as _};
    use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
    use std::path::Path;
    use std::time::Duration;

    use super::address_file;

    pub type Stream = TcpStream;

    /// The key's length in hex digits.
    const KEY_LEN: usize = 64;

    /// What the daemon answers a correct key with.
    const ACCEPTED: u8 = b'+';

    pub struct Listener {
        listener: TcpListener,
    }

    /// The key each connection must start with, kept for [`authenticate`].
    static KEY: std::sync::OnceLock<String> = std::sync::OnceLock::new();

    impl Listener {
        pub fn bind(run_dir: &Path) -> io::Result<Self> {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
            let port = listener.local_addr()?.port();
            let key: String = (0..KEY_LEN / 32)
                .map(|_| format!("{:032x}", rand::random::<u128>()))
                .collect();
            // Written whole under another name first, so a reader never sees half of it.
            let file = address_file(run_dir);
            let partial = file.with_extension("port.new");
            fs::write(&partial, format!("{port} {key}\n"))?;
            fs::rename(&partial, &file)?;
            let _ = KEY.set(key);
            Ok(Self { listener })
        }

        pub fn accept(&self) -> io::Result<Stream> {
            let (stream, _) = self.listener.accept()?;
            stream.set_nodelay(true)?;
            Ok(stream)
        }
    }

    /// Reads the key a new connection starts with and checks it.
    pub fn authenticate(stream: &mut Stream) -> io::Result<()> {
        let expected = KEY.get().ok_or_else(|| io::Error::other("no key"))?;
        stream.set_read_timeout(Some(Duration::from_secs(5)))?;
        let mut key = [0u8; KEY_LEN];
        stream.read_exact(&mut key)?;
        stream.set_read_timeout(None)?;
        if key != expected.as_bytes() {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "wrong key"));
        }
        stream.write_all(&[ACCEPTED])
    }

    pub fn connect(run_dir: &Path) -> io::Result<Stream> {
        let contents = fs::read_to_string(address_file(run_dir))?;
        let mut words = contents.split_whitespace();
        let port: u16 = words
            .next()
            .and_then(|port| port.parse().ok())
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "no port"))?;
        let key = words
            .next()
            .filter(|key| key.len() == KEY_LEN)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "no key"))?;
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        let mut stream = TcpStream::connect_timeout(&address, Duration::from_secs(2))?;
        stream.set_nodelay(true)?;
        stream.write_all(key.as_bytes())?;
        stream.set_read_timeout(Some(Duration::from_secs(5)))?;
        let mut answer = [0u8; 1];
        stream.read_exact(&mut answer)?;
        if answer[0] != ACCEPTED {
            return Err(io::Error::new(
                io::ErrorKind::ConnectionRefused,
                "not the daemon",
            ));
        }
        stream.set_read_timeout(None)?;
        Ok(stream)
    }
}

/// Whether a daemon answers in `run_dir`.
pub fn is_listening(run_dir: &Path) -> bool {
    connect(run_dir).is_ok()
}
