//! `ferry-remote proxy`: what the SSH connection runs on the remote host. It starts the
//! daemon if needed and relays the SSH channel to the daemon's socket.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};

use crate::daemon::{ensure_run_dir, run_dir};
use crate::ipc::{self, Stream};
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

/// Connects to the daemon without starting it. Used to list sessions.
pub fn connect_existing() -> Result<Option<Stream>> {
    Ok(ipc::connect(&run_dir()?).ok())
}

pub fn connect_or_start_daemon() -> Result<Stream> {
    let run_dir = run_dir()?;
    ensure_run_dir(&run_dir)?;
    if let Ok(stream) = ipc::connect(&run_dir) {
        if !replace_outdated_daemon(&run_dir) {
            return Ok(stream);
        }
    }

    // Only one proxy starts the daemon; the others wait for the lock and then connect.
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(run_dir.join("daemon.lock"))?;
    // Released when `lock` is dropped.
    lock.lock().context("could not lock the daemon")?;
    if let Ok(stream) = ipc::connect(&run_dir) {
        return Ok(stream);
    }
    start_daemon(&run_dir)?;
    let deadline = Instant::now() + DAEMON_START_TIMEOUT;
    loop {
        match ipc::connect(&run_dir) {
            Ok(stream) => return Ok(stream),
            Err(error) if Instant::now() >= deadline => {
                return Err(error).context("the daemon did not start; see daemon.log")
            }
            Err(_) => thread::sleep(Duration::from_millis(50)),
        }
    }
}

/// Stops the daemon in `run_dir` if it runs an older version than this program and has no
/// running sessions, so that a current one is started in its place. Returns whether it was
/// stopped. A daemon with running sessions is left alone: they would end with it.
fn replace_outdated_daemon(run_dir: &Path) -> bool {
    let ours = env!("CARGO_PKG_VERSION");
    let (running, pid) = match daemon_info(run_dir) {
        Some(info) if !is_older_version(&info.version, ours) => return false,
        Some(info) => (info.running_sessions, Some(info.pid)),
        // Daemons from before the Info request close the connection instead.
        None => match running_sessions(run_dir) {
            Some(running) => (running, peer_pid(run_dir)),
            None => return false,
        },
    };
    let Some(pid) = pid.filter(|_| running == 0) else {
        return false;
    };
    stop_process(pid);
    let deadline = Instant::now() + DAEMON_START_TIMEOUT;
    while Instant::now() < deadline && ipc::is_listening(run_dir) {
        thread::sleep(Duration::from_millis(50));
    }
    ipc::remove(run_dir);
    true
}

#[cfg(unix)]
fn stop_process(pid: u32) {
    // SAFETY: kill only sends a signal.
    unsafe {
        libc::kill(pid as libc::pid_t, libc::SIGTERM);
    }
}

#[cfg(windows)]
fn stop_process(pid: u32) {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE};
    // SAFETY: opens, ends and closes the process; the handle is closed once.
    unsafe {
        if let Ok(process) = OpenProcess(PROCESS_TERMINATE, false, pid) {
            let _ = TerminateProcess(process, 0);
            let _ = CloseHandle(process);
        }
    }
}

/// Asks this host's daemon, if one runs, and returns its answer.
pub(crate) fn ask_daemon(request: Request) -> Option<ServerMessage> {
    ask(&crate::daemon::run_dir().ok()?, request)
}

fn ask(run_dir: &Path, request: Request) -> Option<ServerMessage> {
    let mut stream = ipc::connect(run_dir).ok()?;
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    let hello = ClientMessage::Hello(Hello {
        version: PROTOCOL_VERSION,
        request,
    });
    write_frame(&mut stream, &hello.encode()).ok()?;
    ServerMessage::read_from(&mut stream).ok()
}

fn daemon_info(run_dir: &Path) -> Option<DaemonInfo> {
    match ask(run_dir, Request::Info)? {
        ServerMessage::Info(info) => Some(info),
        _ => None,
    }
}

/// What the daemon running on this host says about itself, if one runs.
pub fn running_daemon_info() -> Option<DaemonInfo> {
    daemon_info(&crate::daemon::run_dir().ok()?)
}

/// Stops this host's daemon, so that the next client starts a new one that reads the current
/// settings. Refused while it runs sessions: they would end with it.
pub fn restart_daemon() -> Result<bool> {
    let run_dir = crate::daemon::run_dir()?;
    let Some(info) = daemon_info(&run_dir) else {
        return Ok(false);
    };
    anyhow::ensure!(
        running_sessions(&run_dir).unwrap_or(info.running_sessions) == 0,
        "the daemon runs sessions; end them first"
    );
    stop_process(info.pid);
    ipc::remove(&run_dir);
    Ok(true)
}

fn running_sessions(run_dir: &Path) -> Option<usize> {
    match ask(run_dir, Request::List)? {
        ServerMessage::Sessions(sessions) => {
            Some(sessions.iter().filter(|session| !session.exited).count())
        }
        _ => None,
    }
}

/// The process id of the daemon listening in `run_dir`, from the connection's peer. Only old
/// Unix daemons need it: newer ones report their process id.
#[cfg(unix)]
fn peer_pid(run_dir: &Path) -> Option<u32> {
    use std::os::fd::AsRawFd as _;
    let stream = ipc::connect(run_dir).ok()?;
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

#[cfg(windows)]
fn peer_pid(_run_dir: &Path) -> Option<u32> {
    None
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
    detach(&mut command)
}

/// Starts the daemon apart from the SSH connection, so that it keeps running when that ends.
#[cfg(unix)]
fn detach(command: &mut Command) -> Result<()> {
    use std::os::unix::process::CommandExt as _;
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

/// Starts the daemon apart from the SSH connection, so that it keeps running when that ends.
/// The Windows OpenSSH server ends the processes of a connection, which it keeps in a job
/// object, when the connection ends; the daemon leaves that job. Where the job does not allow
/// that, the daemon still starts but ends with the connection.
#[cfg(windows)]
fn detach(command: &mut Command) -> Result<()> {
    use std::os::windows::process::CommandExt as _;

    use windows::Win32::System::Threading::{CREATE_BREAKAWAY_FROM_JOB, DETACHED_PROCESS};
    // Not a new process group: that would turn off Ctrl-C for the daemon and, inherited, for
    // the sessions' programs.
    let flags = DETACHED_PROCESS.0;
    command.creation_flags(flags | CREATE_BREAKAWAY_FROM_JOB.0);
    if command.spawn().is_ok() {
        return Ok(());
    }
    command.creation_flags(flags);
    command.spawn().context("could not start the daemon")?;
    Ok(())
}

/// Copies stdin to the daemon and the daemon to stdout until either side ends.
fn relay(stream: Stream) -> Result<()> {
    let mut to_daemon = stream.try_clone()?;
    let shutdown = stream.try_clone()?;
    let mut stdin = raw_stdio(StdioHandle::Input)?;
    thread::spawn(move || {
        let _ = io::copy(&mut stdin, &mut to_daemon);
        let _ = shutdown.shutdown(std::net::Shutdown::Both);
    });
    let mut from_daemon = stream;
    let mut stdout = raw_stdio(StdioHandle::Output)?;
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

enum StdioHandle {
    Input,
    Output,
}

/// Stdin or stdout as a plain file: unbuffered, so relayed bytes go out at once, and passing
/// bytes through unchanged (Rust's own stdio would translate text on a Windows console).
fn raw_stdio(which: StdioHandle) -> io::Result<File> {
    #[cfg(unix)]
    {
        use std::os::fd::AsFd as _;
        let owned = match which {
            StdioHandle::Input => io::stdin().as_fd().try_clone_to_owned()?,
            StdioHandle::Output => io::stdout().as_fd().try_clone_to_owned()?,
        };
        Ok(File::from(owned))
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsHandle as _;
        let owned = match which {
            StdioHandle::Input => io::stdin().as_handle().try_clone_to_owned()?,
            StdioHandle::Output => io::stdout().as_handle().try_clone_to_owned()?,
        };
        Ok(File::from(owned))
    }
}
