//! `ferry-ssh-worker proxy`: what the SSH connection runs on the remote host. It starts the
//! daemon if needed and relays the SSH channel to the daemon's socket.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt as _;
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};

use crate::daemon::{ensure_run_dir, run_dir, socket_path};
use crate::protocol::{
    is_older_version, write_frame, ClientMessage, DaemonInfo, Hello, Request, ServerMessage,
    PROTOCOL_VERSION,
};

/// How long to wait for a newly started daemon's socket.
const DAEMON_START_TIMEOUT: Duration = Duration::from_secs(5);

pub fn run() -> Result<()> {
    let stream = connect_or_start_daemon()?;
    relay(stream)
}

/// Connects to the daemon's socket without starting it. Used to list sessions.
pub fn connect_existing() -> Result<Option<UnixStream>> {
    let socket = socket_path(&run_dir()?);
    Ok(UnixStream::connect(socket).ok())
}

pub fn connect_or_start_daemon() -> Result<UnixStream> {
    let run_dir = run_dir()?;
    ensure_run_dir(&run_dir)?;
    let socket = socket_path(&run_dir);
    if let Ok(stream) = UnixStream::connect(&socket) {
        if !replace_outdated_daemon(&socket) {
            return Ok(stream);
        }
    }

    // Only one proxy starts the daemon; the others wait for the lock and then connect.
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(run_dir.join("daemon.lock"))?;
    // SAFETY: flock on a descriptor we own; released when `lock` is dropped.
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) } != 0 {
        return Err(io::Error::last_os_error()).context("could not lock the daemon");
    }
    if let Ok(stream) = UnixStream::connect(&socket) {
        return Ok(stream);
    }
    start_daemon(&run_dir)?;
    let deadline = Instant::now() + DAEMON_START_TIMEOUT;
    loop {
        match UnixStream::connect(&socket) {
            Ok(stream) => return Ok(stream),
            Err(error) if Instant::now() >= deadline => {
                return Err(error).context("the daemon did not start; see daemon.log")
            }
            Err(_) => thread::sleep(Duration::from_millis(50)),
        }
    }
}

/// Stops the daemon behind `socket` if it runs an older version than this program and has no
/// running sessions, so that a current one is started in its place. Returns whether it was
/// stopped. A daemon with running sessions is left alone: they would end with it.
fn replace_outdated_daemon(socket: &Path) -> bool {
    let ours = env!("CARGO_PKG_VERSION");
    let (running, pid) = match daemon_info(socket) {
        Some(info) if !is_older_version(&info.version, ours) => return false,
        Some(info) => (info.running_sessions, Some(info.pid)),
        // Daemons from before the Info request close the connection instead.
        None => match running_sessions(socket) {
            Some(running) => (running, peer_pid(socket)),
            None => return false,
        },
    };
    let Some(pid) = pid.filter(|_| running == 0) else {
        return false;
    };
    // SAFETY: kill only sends a signal.
    unsafe {
        libc::kill(pid as libc::pid_t, libc::SIGTERM);
    }
    let deadline = Instant::now() + DAEMON_START_TIMEOUT;
    while Instant::now() < deadline && UnixStream::connect(socket).is_ok() {
        thread::sleep(Duration::from_millis(50));
    }
    let _ = std::fs::remove_file(socket);
    true
}

fn ask(socket: &Path, request: Request) -> Option<ServerMessage> {
    let mut stream = UnixStream::connect(socket).ok()?;
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    let hello = ClientMessage::Hello(Hello {
        version: PROTOCOL_VERSION,
        request,
    });
    write_frame(&mut stream, &hello.encode()).ok()?;
    ServerMessage::read_from(&mut stream).ok()
}

fn daemon_info(socket: &Path) -> Option<DaemonInfo> {
    match ask(socket, Request::Info)? {
        ServerMessage::Info(info) => Some(info),
        _ => None,
    }
}

fn running_sessions(socket: &Path) -> Option<usize> {
    match ask(socket, Request::List)? {
        ServerMessage::Sessions(sessions) => {
            Some(sessions.iter().filter(|session| !session.exited).count())
        }
        _ => None,
    }
}

/// The process id of the daemon listening on `socket`, from the connection's peer.
fn peer_pid(socket: &Path) -> Option<u32> {
    let stream = UnixStream::connect(socket).ok()?;
    let fd = stream.as_raw_fd();
    #[cfg(target_os = "linux")]
    {
        let mut credentials: libc::ucred = unsafe { std::mem::zeroed() };
        let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
        // SAFETY: getsockopt writes at most `len` bytes into `credentials`.
        let result = unsafe {
            libc::getsockopt(
                fd,
                libc::SOL_SOCKET,
                libc::SO_PEERCRED,
                std::ptr::addr_of_mut!(credentials).cast(),
                &mut len,
            )
        };
        (result == 0 && credentials.pid > 0).then_some(credentials.pid as u32)
    }
    #[cfg(target_os = "macos")]
    {
        let mut pid: libc::pid_t = 0;
        let mut len = std::mem::size_of::<libc::pid_t>() as libc::socklen_t;
        // SAFETY: getsockopt writes at most `len` bytes into `pid`.
        let result = unsafe {
            libc::getsockopt(
                fd,
                libc::SOL_LOCAL,
                libc::LOCAL_PEERPID,
                std::ptr::addr_of_mut!(pid).cast(),
                &mut len,
            )
        };
        (result == 0 && pid > 0).then_some(pid as u32)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = fd;
        None
    }
}

fn start_daemon(run_dir: &Path) -> Result<()> {
    let exe = std::env::current_exe().context("could not find this program")?;
    let log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(run_dir.join("daemon.log"))?;
    let mut command = Command::new(exe);
    command
        .arg("daemon")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::from(log));
    // SAFETY: setsid is async-signal-safe. A session of its own keeps the daemon running when
    // the SSH connection that started it ends.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    command.spawn().context("could not start the daemon")?;
    Ok(())
}

/// Copies stdin to the socket and the socket to stdout until either side ends.
fn relay(stream: UnixStream) -> Result<()> {
    let mut to_daemon = stream.try_clone()?;
    let shutdown = stream.try_clone()?;
    thread::spawn(move || {
        let mut stdin = io::stdin().lock();
        let _ = io::copy(&mut stdin, &mut to_daemon);
        let _ = shutdown.shutdown(std::net::Shutdown::Both);
    });
    let mut from_daemon = stream;
    let mut stdout = File::from(io::stdout().as_fd_owned()?);
    let mut buffer = vec![0u8; 64 << 10];
    loop {
        let n = match from_daemon.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => n,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        if stdout.write_all(&buffer[..n]).is_err() {
            break;
        }
    }
    Ok(())
}

trait StdoutFd {
    fn as_fd_owned(&self) -> io::Result<std::os::fd::OwnedFd>;
}

impl StdoutFd for io::Stdout {
    /// An unbuffered handle to stdout, so relayed bytes go out at once.
    fn as_fd_owned(&self) -> io::Result<std::os::fd::OwnedFd> {
        use std::os::fd::AsFd as _;
        self.as_fd().try_clone_to_owned()
    }
}
